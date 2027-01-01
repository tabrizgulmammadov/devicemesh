//! Wake-on-LAN through a neighbour (`/wake NAME`, the Wake button of an offline device). The bot
//! keeps the network cards of each device's newest `Hello`. To wake a device, it picks another
//! approved device of the owner that shares an IPv4 network with it and runs an agent from
//! [`WAKE_AGENT_VERSION`], the one heard from most recently first, and sends it
//! [`Op::Wake`] for the sleeping card's MAC and that network's broadcast address. A helper that
//! does not answer or cannot send gives the turn to the next one. After a sent signal the bot
//! asks the sleeping device for its uptime at each check for [`WAKE_WAIT_MS`], and says when it
//! answers.

use crate::registry::AuthState;
use crate::{Bot, BotError, Dial};
use devicemesh_protocol::{CommandId, DeviceId, Mac, Op, OpResult, OpState};
use std::net::Ipv4Addr;

/// The first agent that takes [`Op::Wake`]. An older one fails to parse it and closes the
/// connection, so the bot does not send it there.
pub const WAKE_AGENT_VERSION: &str = crate::FEATURES_1_9_AGENT;
/// After a sent signal, the bot checks this long whether the device comes online.
pub const WAKE_WAIT_MS: u64 = 5 * 60 * 1000;
/// A check of the woken device at most this often (the bot's check tick may be slower).
pub const WAKE_CHECK_MS: u64 = 60 * 1000;
/// Not heard from for this long: the device page and the Mini App card offer Wake. The same as
/// the page's "online".
pub const WAKE_OFFER_AFTER_MS: u64 = 2 * 60 * 1000;
/// Helpers tried at most for one wake: each that does not answer costs a dial's time.
const MAX_HELPERS: usize = 3;

/// One neighbour that can send the signal: the helper, the sleeping card's MAC and the broadcast
/// address of the helper's own subnet that the card is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Helper {
    pub device: DeviceId,
    pub mac: Mac,
    pub broadcast: Ipv4Addr,
}

/// One wake in progress, by the sleeping device (in memory; a bot restart forgets it).
#[derive(Debug)]
pub(crate) struct PendingWake {
    chat_id: i64,
    /// The helpers still to try, best first.
    next: Vec<Helper>,
    /// The wake command out now, and its helper.
    out: Option<(CommandId, DeviceId)>,
    /// Some once a helper sent the signal: when the bot stops checking.
    give_up: Option<u64>,
    next_check: u64,
    /// An uptime check of the sleeping device is out.
    checking: bool,
}

/// Why no helper can send the signal now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoHelper {
    /// The device is not an approved one.
    NotApproved,
    /// No `Hello` with network cards yet. `new`: its agent is from 1.9.0, so one answer while it
    /// is on is enough.
    NoCards { new: bool },
    /// No other device shares a network with it.
    Alone,
    /// These devices share a network with it, but their agents are older than 1.9.0.
    TooOld(Vec<DeviceId>),
}

impl Bot {
    /// The neighbours that can wake `id`, best first: approved devices with an agent from
    /// [`WAKE_AGENT_VERSION`] that share an IPv4 network with one of its cards, the one heard
    /// from most recently first. A wired card of the sleeping device comes before Wi-Fi, since
    /// Wake-on-LAN over Wi-Fi works on few computers.
    pub(crate) fn wake_helpers(&self, id: DeviceId) -> Result<Vec<Helper>, NoHelper> {
        let reg = &self.state.registry;
        let Some(sleeper) = reg.get(id).filter(|d| d.auth == AuthState::Authorized) else {
            return Err(NoHelper::NotApproved);
        };
        let mut cards: Vec<_> = sleeper
            .nics
            .as_ref()
            .map(|f| f.value.iter().filter(|n| !n.ipv4.is_empty()).collect())
            .unwrap_or_default();
        if cards.is_empty() {
            return Err(NoHelper::NoCards {
                new: self.agent_at_least(id, WAKE_AGENT_VERSION),
            });
        }
        cards.sort_by_key(|n| n.wireless);
        let mut found: Vec<(u64, Helper)> = Vec::new();
        let mut old = Vec::new();
        for d in reg.devices() {
            if d.device_id == id || d.auth != AuthState::Authorized {
                continue;
            }
            let own: Vec<_> = d
                .nics
                .iter()
                .flat_map(|f| &f.value)
                .flat_map(|n| &n.ipv4)
                .collect();
            let shared = cards.iter().find_map(|card| {
                card.ipv4.iter().find_map(|s| {
                    own.iter()
                        .find(|h| h.same_network(s))
                        .map(|h| (card.mac, h.broadcast()))
                })
            });
            let Some((mac, broadcast)) = shared else {
                continue;
            };
            if !self.agent_at_least(d.device_id, WAKE_AGENT_VERSION) {
                old.push(d.device_id);
                continue;
            }
            let helper = Helper {
                device: d.device_id,
                mac,
                broadcast,
            };
            found.push((d.last_seen_at, helper));
        }
        if found.is_empty() {
            return Err(if old.is_empty() {
                NoHelper::Alone
            } else {
                NoHelper::TooOld(old)
            });
        }
        found.sort_by_key(|(seen, _)| std::cmp::Reverse(*seen));
        Ok(found
            .into_iter()
            .take(MAX_HELPERS)
            .map(|(_, h)| h)
            .collect())
    }

    /// The Wake button shows for an approved device that reported a network card with an IPv4
    /// address and was not heard from for [`WAKE_OFFER_AFTER_MS`].
    pub(crate) fn wake_offered(&self, id: DeviceId, now_ms: u64) -> bool {
        self.state.registry.get(id).is_some_and(|d| {
            d.auth == AuthState::Authorized
                && d.nics
                    .as_ref()
                    .is_some_and(|f| f.value.iter().any(|n| !n.ipv4.is_empty()))
                && now_ms.saturating_sub(d.last_seen_at) >= WAKE_OFFER_AFTER_MS
        })
    }

    /// Ask the best neighbour to wake `id`. The reply says which device sends the signal, or why
    /// none can; the result comes from [`Bot::finish_dial`].
    pub(crate) fn wake(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<String, BotError> {
        let mut helpers = match self.wake_helpers(id) {
            Ok(h) => h,
            Err(why) => return Ok(self.no_helper_text(id, &why)),
        };
        let first = helpers.remove(0);
        let op = Op::Wake {
            mac: first.mac,
            broadcast: first.broadcast,
        };
        let command_id = self.queue_dial(update_id, chat_id, op, first.device, now_ms, false)?;
        self.wakes.insert(
            id,
            PendingWake {
                chat_id,
                next: helpers,
                out: Some((command_id, first.device)),
                give_up: None,
                next_check: 0,
                checking: false,
            },
        );
        let (name, helper) = (self.name(id), self.name(first.device));
        Ok(t!(
            self.lang(),
            "Asking {helper} to send the Wake-on-LAN signal to {name}. {helper} is in the same \
             network.",
            "{helper} cihazından {name} cihazına Wake-on-LAN siqnalını göndərməsini xahiş edirəm. \
             {helper} onunla eyni şəbəkədədir.",
            "Прошу {helper} отправить сигнал Wake-on-LAN на {name}. {helper} в той же сети.",
        ))
    }

    /// `/wake NAME`.
    pub(crate) fn wake_command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        arg: &str,
        now_ms: u64,
    ) -> Result<String, BotError> {
        if arg.is_empty() {
            return Ok(ts!(
                self.lang(),
                "Send /wake NAME: another device of yours in the same network sends the \
                 Wake-on-LAN signal that turns NAME on.",
                "/wake AD göndərin: eyni şəbəkədəki başqa cihazınız AD cihazını yandıran \
                 Wake-on-LAN siqnalını göndərəcək.",
                "Отправьте /wake ИМЯ: другое ваше устройство в той же сети отправит сигнал \
                 Wake-on-LAN, который включит ИМЯ.",
            )
            .into());
        }
        match self.resolve("/wake", arg) {
            Ok(id) => self.wake(update_id, chat_id, id, now_ms),
            Err(text) => Ok(text),
        }
    }

    /// The finished dial of a wake command: the note for the owner. A helper that could not send
    /// the signal gives the turn to the next one. None: not a wake that the bot started.
    pub(crate) fn wake_answer(
        &mut self,
        dial: &Dial,
        result: &Result<OpResult, String>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let Some((&id, _)) = self
            .wakes
            .iter()
            .find(|(_, w)| w.out.is_some_and(|(c, _)| c == dial.command_id))
        else {
            return Ok(None);
        };
        let l = self.lang();
        let (name, helper) = (self.name(id), self.name(dial.target.device_id));
        let reason = match result {
            Ok(r) => match &r.state {
                OpState::Completed { .. } => {
                    if let Some(w) = self.wakes.get_mut(&id) {
                        w.out = None;
                        w.next.clear();
                        w.give_up = Some(now_ms + WAKE_WAIT_MS);
                        w.next_check = now_ms + WAKE_CHECK_MS;
                    }
                    let minutes = WAKE_WAIT_MS / 60_000;
                    return Ok(Some(t!(
                        l,
                        "Wake-on-LAN signal sent: {helper} sent it to {name}. I tell you when \
                         {name} is online; I check for {minutes} minutes.",
                        "Wake-on-LAN siqnalı göndərildi: {helper} onu {name} cihazına göndərdi. \
                         {name} şəbəkəyə qoşulanda sizə xəbər verəcəyəm. {minutes} dəqiqə \
                         ərzində yoxlayacağam.",
                        "Сигнал Wake-on-LAN отправлен: {helper} отправило его на {name}. Я \
                         сообщу, когда {name} будет в сети; проверяю {minutes} минут.",
                    )));
                }
                OpState::Failed { reason } => reason.clone(),
                other => format!("{other:?}"),
            },
            Err(e) => e.clone(),
        };
        let Some(w) = self.wakes.get_mut(&id) else {
            return Ok(None);
        };
        if w.next.is_empty() {
            self.wakes.remove(&id);
            let bios = self.bios_text(id);
            return Ok(Some(t!(
                l,
                "No device in the network of {name} could send the Wake-on-LAN signal. The last \
                 answer, from {helper}: {reason}\n\n{bios}",
                "{name} cihazının şəbəkəsindəki heç bir cihaz Wake-on-LAN siqnalını göndərə \
                 bilmədi. Son cavab {helper} cihazından gəldi: {reason}\n\n{bios}",
                "Ни одно устройство в сети {name} не смогло отправить сигнал Wake-on-LAN. \
                 Последний ответ, от {helper}: {reason}\n\n{bios}",
            )));
        }
        let next = w.next.remove(0);
        let chat_id = w.chat_id;
        let op = Op::Wake {
            mac: next.mac,
            broadcast: next.broadcast,
        };
        let update_id = self.last_update_id.unwrap_or(0);
        let command_id = self.queue_dial(update_id, chat_id, op, next.device, now_ms, false)?;
        if let Some(w) = self.wakes.get_mut(&id) {
            w.out = Some((command_id, next.device));
        }
        let other = self.name(next.device);
        Ok(Some(t!(
            l,
            "{helper} could not send the Wake-on-LAN signal to {name}: {reason}\nAsking {other} \
             now.",
            "{helper} cihazı {name} cihazına Wake-on-LAN siqnalını göndərə bilmədi: \
             {reason}\nİndi bunu {other} cihazından xahiş edirəm.",
            "{helper} не смогло отправить сигнал Wake-on-LAN на {name}: {reason}\nТеперь прошу \
             {other}.",
        )))
    }

    /// The device answered (a dial or an event): after a sent signal, the note that it is
    /// online.
    pub(crate) fn wake_arrived(&mut self, id: DeviceId) -> Option<String> {
        self.wakes.get(&id)?.give_up?;
        self.wakes.remove(&id);
        let name = self.name(id);
        Some(t!(
            self.lang(),
            "{name} is online now.",
            "{name} indi şəbəkədədir.",
            "{name} теперь в сети.",
        ))
    }

    /// A quiet uptime check of a woken device ended without an answer: the next one later.
    pub(crate) fn wake_checked(&mut self, id: DeviceId, now_ms: u64) {
        if let Some(w) = self.wakes.get_mut(&id) {
            w.checking = false;
            w.next_check = now_ms + WAKE_CHECK_MS;
        }
    }

    /// Ask each woken device that is due for its uptime, and give up on those that did not answer
    /// in [`WAKE_WAIT_MS`]. Returns `(chat, note)`.
    pub fn wake_checks(&mut self, now_ms: u64) -> Result<Vec<(i64, String)>, BotError> {
        let mut notes = Vec::new();
        let due: Vec<DeviceId> = self
            .wakes
            .iter()
            .filter(|(_, w)| w.give_up.is_some() && !w.checking && w.next_check <= now_ms)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let Some(w) = self.wakes.get(&id) else {
                continue;
            };
            let chat_id = w.chat_id;
            if w.give_up.is_some_and(|g| g <= now_ms) || self.state.registry.get(id).is_none() {
                self.wakes.remove(&id);
                if !self.knows(id) {
                    continue;
                }
                let (name, minutes) = (self.name(id), WAKE_WAIT_MS / 60_000);
                let bios = self.bios_text(id);
                notes.push((
                    chat_id,
                    t!(
                        self.lang(),
                        "{name} did not come online in {minutes} minutes after the Wake-on-LAN \
                         signal. Check that it has power and its network cable is in.\n\n{bios}",
                        "Wake-on-LAN siqnalından sonra {name} {minutes} dəqiqə ərzində \
                         şəbəkəyə qoşulmadı. Cihazın elektrikə və şəbəkə kabelinə qoşulduğunu \
                         yoxlayın.\n\n{bios}",
                        "{name} не появилось в сети за {minutes} минут после сигнала \
                         Wake-on-LAN. Проверьте, что оно подключено к питанию и сетевому \
                         кабелю.\n\n{bios}",
                    ),
                ));
                continue;
            }
            self.queue_quiet_dial(chat_id, Op::Uptime, id, now_ms)?;
            if let Some(w) = self.wakes.get_mut(&id) {
                w.checking = true;
            }
        }
        Ok(notes)
    }

    /// The device is gone from the bot: no wake for it, and none through it.
    pub(crate) fn forget_wake(&mut self, id: DeviceId) {
        self.wakes.remove(&id);
        for w in self.wakes.values_mut() {
            w.next.retain(|h| h.device != id);
        }
    }

    fn bios_text(&self, id: DeviceId) -> String {
        let name = self.name(id);
        t!(
            self.lang(),
            "Wake-on-LAN must also be on at {name} itself: in its BIOS or UEFI settings (often \
             \"Wake on LAN\" or \"Power on by PCI-E\") and in its network card's settings. The \
             README shows the steps for Windows, macOS and Linux.",
            "Wake-on-LAN {name} cihazının özündə də yandırılmalıdır: BIOS və ya UEFI \
             ayarlarında (adətən \"Wake on LAN\" və ya \"Power on by PCI-E\") və şəbəkə kartının \
             ayarlarında. Windows, macOS və Linux üçün addımlar README faylındadır.",
            "Wake-on-LAN должен быть включён и на самом {name}: в настройках BIOS или UEFI \
             (часто \"Wake on LAN\" или \"Power on by PCI-E\") и в настройках сетевой карты. \
             Шаги для Windows, macOS и Linux есть в README.",
        )
    }

    fn no_helper_text(&self, id: DeviceId, why: &NoHelper) -> String {
        let l = self.lang();
        let name = self.name(id);
        match why {
            NoHelper::NotApproved => ts!(
                l,
                "Only an approved device can be woken.",
                "Yalnız təsdiqlənmiş cihazı oyatmaq olar.",
                "Разбудить можно только одобренное устройство.",
            )
            .into(),
            NoHelper::NoCards { new: true } => t!(
                l,
                "I do not know the network card of {name} yet. It reports the card when it \
                 answers. Turn it on once, tap Refresh on its page, and /wake works after it \
                 sleeps.",
                "{name} cihazının şəbəkə kartı hələ mənə məlum deyil. Cihaz kartı cavab verəndə \
                 bildirir. Onu bir dəfə yandırın, səhifəsində \"Yenilə\" düyməsinə basın. Bundan \
                 sonra cihaz yatanda /wake işləyəcək.",
                "Я ещё не знаю сетевую карту {name}. Устройство сообщает её, когда отвечает. \
                 Включите его один раз, нажмите Обновить на его странице, и /wake заработает, \
                 когда оно уснёт.",
            ),
            NoHelper::NoCards { new: false } => {
                let first = WAKE_AGENT_VERSION;
                t!(
                    l,
                    "I do not know the network card of {name}. DeviceMesh reports it from \
                     {first}. Turn {name} on, update it (tap its update button or send /update \
                     {name} X.Y.Z), and /wake works after it sleeps.",
                    "{name} cihazının şəbəkə kartı mənə məlum deyil. DeviceMesh onu {first} \
                     versiyasından bildirir. {name} cihazını yandırın və yeniləyin (onun \
                     yeniləmə düyməsinə basın və ya /update {name} X.Y.Z göndərin). Bundan sonra \
                     cihaz yatanda /wake işləyəcək.",
                    "Я не знаю сетевую карту {name}. DeviceMesh сообщает её начиная с {first}. \
                     Включите {name}, обновите его (кнопкой обновления или /update {name} \
                     X.Y.Z), и /wake заработает, когда оно уснёт.",
                )
            }
            NoHelper::Alone => {
                let bios = self.bios_text(id);
                t!(
                    l,
                    "None of your other devices is in the same network as {name}, so none can \
                     wake it. The Wake-on-LAN signal reaches only its own local network: a \
                     device there with DeviceMesh must be on.\n\n{bios}",
                    "Digər cihazlarınızın heç biri {name} ilə eyni şəbəkədə deyil, ona görə də \
                     onu heç biri oyada bilməz. Wake-on-LAN siqnalı yalnız öz yerli şəbəkəsinə \
                     çatır: həmin şəbəkədə DeviceMesh olan bir cihaz açıq olmalıdır.\n\n{bios}",
                    "Ни одно другое ваше устройство не находится в той же сети, что {name}, \
                     поэтому разбудить его некому. Сигнал Wake-on-LAN доходит только до своей \
                     локальной сети: там должно быть включено устройство с DeviceMesh.\n\n{bios}",
                )
            }
            NoHelper::TooOld(old) => {
                let first = WAKE_AGENT_VERSION;
                let list = old
                    .iter()
                    .map(|d| self.name(*d))
                    .collect::<Vec<_>>()
                    .join(", ");
                let one = old.first().map(|d| self.name(*d)).unwrap_or_default();
                t!(
                    l,
                    "In the network of {name}: {list}. A device there needs DeviceMesh {first} \
                     or newer to send the Wake-on-LAN signal. Update one first: tap its update \
                     button, or send /update {one} X.Y.Z.",
                    "{name} cihazının şəbəkəsində bu cihazlar var: {list}. Wake-on-LAN siqnalını \
                     göndərmək üçün oradakı cihazda DeviceMesh {first} və ya daha yeni versiya \
                     olmalıdır. Əvvəlcə birini yeniləyin: onun yeniləmə düyməsinə basın və ya \
                     /update {one} X.Y.Z göndərin.",
                    "В сети {name}: {list}. Чтобы отправить сигнал Wake-on-LAN, устройству там \
                     нужен DeviceMesh {first} или новее. Сначала обновите одно из них: нажмите \
                     его кнопку обновления или отправьте /update {one} X.Y.Z.",
                )
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::chatfile::tests::{NOW, add_device, bot_with, press, text};
    use crate::dial::{Answer, DialError, Path};
    use devicemesh_protocol::Nic;

    fn nic(mac: &str, v4: &[&str], wireless: bool) -> Nic {
        Nic {
            mac: Mac::parse(mac).unwrap(),
            ipv4: v4.iter().map(|s| s.parse().unwrap()).collect(),
            wireless,
        }
    }

    /// The device reports these cards and runs `version`, heard from at `seen`.
    fn report(bot: &mut Bot, id: DeviceId, version: &str, nics: Vec<Nic>, seen: u64) {
        let reg = &mut bot.state.registry;
        reg.accept_hello(id, u64::MAX - 500, version);
        let rec = reg.get_mut(id).unwrap();
        rec.nics = Some(crate::registry::Field {
            value: nics,
            seq: u64::MAX - 500,
        });
        rec.last_seen_at = seen;
    }

    /// A sleeping desktop (wired and Wi-Fi in 192.168.1.0/24) and three more devices: a laptop
    /// in the same network heard from at NOW, a Pi in the same network heard from earlier, and a
    /// server elsewhere.
    fn home() -> (Bot, [DeviceId; 4]) {
        let (mut bot, desk) = bot_with("windows", false);
        let laptop = add_device(&mut bot, "macos", false, 10);
        let pi = add_device(&mut bot, "linux", false, 20);
        let server = add_device(&mut bot, "linux", false, 30);
        bot.take_dials();
        report(
            &mut bot,
            desk,
            "1.9.0",
            vec![
                nic("10:00:00:00:00:01", &["192.168.1.31/24"], true),
                nic("00:1a:00:00:00:01", &["192.168.1.30/24"], false),
            ],
            NOW - 3_600_000,
        );
        report(
            &mut bot,
            laptop,
            "1.9.0",
            vec![nic("00:1b:00:00:00:02", &["192.168.1.40/24"], true)],
            NOW,
        );
        report(
            &mut bot,
            pi,
            "1.9.1",
            vec![nic(
                "00:1c:00:00:00:03",
                &["192.168.1.50/24", "10.0.0.5/8"],
                false,
            )],
            NOW - 60_000,
        );
        report(
            &mut bot,
            server,
            "1.9.0",
            vec![nic("00:1d:00:00:00:04", &["192.168.7.2/24"], false)],
            NOW,
        );
        (bot, [desk, laptop, pi, server])
    }

    fn answer(r: OpResult) -> Answer {
        Answer {
            seq: u64::MAX - 10,
            agent_version: "1.9.0".into(),
            result: r,
            unacked: Vec::new(),
            display: None,
            relay_url: None,
            nics: Vec::new(),
            path: Path::Unknown,
            rtt_ms: 3,
        }
    }

    fn result(d: &Dial, state: OpState) -> OpResult {
        OpResult {
            command_id: d.command_id,
            device_id: d.target.device_id,
            op: d.op,
            seq: u64::MAX - 10,
            state,
            at: NOW,
            run_id: None,
            output_cut: None,
        }
    }

    fn reply(bot: &mut Bot, n: i64, msg: &str) -> String {
        bot.handle(&text(n, msg), NOW + 10).unwrap().unwrap().1
    }

    #[test]
    fn the_neighbour_in_the_same_network_heard_from_last_goes_first_with_the_wired_card() {
        let (bot, [desk, laptop, pi, _]) = home();
        let wired = Mac::parse("00:1a:00:00:00:01").unwrap();
        let broadcast: Ipv4Addr = "192.168.1.255".parse().unwrap();
        assert_eq!(
            bot.wake_helpers(desk).unwrap(),
            vec![
                Helper {
                    device: laptop,
                    mac: wired,
                    broadcast
                },
                Helper {
                    device: pi,
                    mac: wired,
                    broadcast
                },
            ],
            "the server in 192.168.7.0/24 is not a neighbour"
        );
    }

    #[test]
    fn wake_sends_a_signed_wake_to_the_neighbour_and_reports_the_signal() {
        let (mut bot, [desk, laptop, _, _]) = home();
        let r = reply(&mut bot, 40, "/wake Mac");
        assert!(
            r.contains("Asking PC10 to send the Wake-on-LAN signal to Mac"),
            "{r}"
        );
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        let d = &dials[0];
        assert_eq!(d.target.device_id, laptop);
        assert_eq!(
            d.op,
            Op::Wake {
                mac: Mac::parse("00:1a:00:00:00:01").unwrap(),
                broadcast: "192.168.1.255".parse().unwrap(),
            }
        );
        let done = result(
            d,
            OpState::Completed {
                output: Some("woke 00:1a:00:00:00:01 192.168.1.255".into()),
            },
        );
        let text = bot.finish_dial(d, Ok(answer(done)), NOW + 20).unwrap();
        assert!(
            text.contains("Wake-on-LAN signal sent: PC10 sent it to Mac"),
            "{text}"
        );
        assert!(text.contains("5 minutes"), "{text}");
        assert!(bot.take_dials().is_empty());

        // The checks ask the sleeping device; the first answer says it is online.
        assert!(bot.wake_checks(NOW + 30).unwrap().is_empty());
        assert!(bot.take_dials().is_empty(), "not due yet");
        assert!(
            bot.wake_checks(NOW + 20 + WAKE_CHECK_MS)
                .unwrap()
                .is_empty()
        );
        let checks = bot.take_dials();
        assert_eq!(checks.len(), 1);
        assert_eq!(
            (checks[0].target.device_id, checks[0].op),
            (desk, Op::Uptime)
        );
        let up = result(
            &checks[0],
            OpState::Completed {
                output: Some("up 0 d 0 h 1 m".into()),
            },
        );
        let note = bot
            .finish_dial(&checks[0], Ok(answer(up)), NOW + 100_000)
            .unwrap();
        assert!(note.contains("Mac is online now."), "{note}");
        assert!(bot.wakes.is_empty());
    }

    #[test]
    fn a_helper_that_does_not_answer_gives_the_turn_to_the_next() {
        let (mut bot, [_, laptop, pi, _]) = home();
        reply(&mut bot, 40, "/wake Mac");
        let d = bot.take_dials().remove(0);
        assert_eq!(d.target.device_id, laptop);
        let text = bot
            .finish_dial(
                &d,
                Err(DialError::Unreachable("no answer in 30 s".into())),
                NOW + 40_000,
            )
            .unwrap();
        assert!(
            text.contains("PC10 could not send the Wake-on-LAN signal to Mac"),
            "{text}"
        );
        assert!(text.contains("Asking PC20 now."), "{text}");
        let d2 = bot.take_dials().remove(0);
        assert_eq!(d2.target.device_id, pi);
        assert!(matches!(d2.op, Op::Wake { .. }));
        // The agent refuses too: no one is left.
        let refused = result(
            &d2,
            OpState::Failed {
                reason: "more than 10 Wake-on-LAN signals in 60 seconds".into(),
            },
        );
        let text = bot
            .finish_dial(&d2, Ok(answer(refused)), NOW + 50_000)
            .unwrap();
        assert!(
            text.contains("No device in the network of Mac could send"),
            "{text}"
        );
        assert!(text.contains("BIOS or UEFI"), "{text}");
        assert!(bot.take_dials().is_empty());
        assert!(bot.wakes.is_empty());
    }

    #[test]
    fn without_a_neighbour_the_owner_hears_why_and_about_the_bios() {
        let (mut bot, [desk, laptop, pi, _]) = home();
        // Move both neighbours to another network.
        for (id, ip) in [(laptop, "10.1.1.2/24"), (pi, "10.1.1.3/24")] {
            report(
                &mut bot,
                id,
                "1.9.0",
                vec![nic("00:1e:00:00:00:09", &[ip], false)],
                NOW,
            );
        }
        let r = reply(&mut bot, 40, "/wake Mac");
        assert!(
            r.contains("None of your other devices is in the same network"),
            "{r}"
        );
        assert!(r.contains("BIOS or UEFI"), "{r}");
        assert!(r.contains("README"), "{r}");
        assert!(bot.take_dials().is_empty());
        bot.set_lang(crate::i18n::Lang::Az, true).unwrap();
        let r = reply(&mut bot, 41, "/wake Mac");
        assert!(r.contains("eyni şəbəkədə deyil"), "{r}");
        assert!(r.contains("BIOS və ya UEFI"), "{r}");
        bot.set_lang(crate::i18n::Lang::Ru, true).unwrap();
        let r = reply(&mut bot, 42, "/wake Mac");
        assert!(r.contains("в той же сети"), "{r}");
        assert_eq!(bot.wake_helpers(desk), Err(NoHelper::Alone));
    }

    #[test]
    fn an_older_neighbour_gets_no_wake_and_the_owner_is_told_to_update_it() {
        let (mut bot, [desk, laptop, pi, _]) = home();
        for id in [laptop, pi] {
            let nics = bot.state.registry.get(id).unwrap().nics.clone().unwrap();
            bot.state.registry.get_mut(id).unwrap().agent_version = None;
            report(&mut bot, id, "1.8.1", nics.value, NOW);
        }
        assert!(
            matches!(bot.wake_helpers(desk), Err(NoHelper::TooOld(v)) if v.len() == 2),
            "{:?}",
            bot.wake_helpers(desk)
        );
        let r = reply(&mut bot, 40, "/wake Mac");
        assert!(r.contains("needs DeviceMesh 1.9.0 or newer"), "{r}");
        assert!(r.contains("/update PC"), "{r}");
        assert!(
            bot.take_dials().is_empty(),
            "an old agent would drop the connection"
        );
    }

    #[test]
    fn a_device_without_a_known_card_needs_one_answer_or_an_update() {
        let (mut bot, desk) = bot_with("linux", false);
        bot.take_dials();
        let r = reply(&mut bot, 40, "/wake Mac");
        assert!(r.contains("DeviceMesh reports it from 1.9.0"), "{r}");
        bot.state.registry.accept_hello(desk, u64::MAX - 5, "1.9.0");
        let r = reply(&mut bot, 41, "/wake Mac");
        assert!(r.contains("tap Refresh on its page"), "{r}");
        let r = reply(&mut bot, 42, "/wake");
        assert!(r.contains("Send /wake NAME"), "{r}");
    }

    #[test]
    fn an_empty_hello_keeps_the_known_cards() {
        let (mut bot, [desk, ..]) = home();
        assert!(!bot.state.registry.accept_nics(desk, u64::MAX, Vec::new()));
        assert_eq!(
            bot.state
                .registry
                .get(desk)
                .unwrap()
                .nics
                .as_ref()
                .unwrap()
                .value
                .len(),
            2
        );
        // An older Hello does not replace newer cards.
        let older = vec![nic("00:1f:00:00:00:01", &["172.31.0.9/16"], false)];
        assert!(!bot.state.registry.accept_nics(desk, 1, older.clone()));
        // A newer one does.
        assert!(bot.state.registry.accept_nics(desk, u64::MAX - 1, older));
        assert!(bot.wake_helpers(desk).is_err(), "now in another network");
    }

    #[test]
    fn the_wake_watch_gives_up_after_five_minutes() {
        let (mut bot, [desk, ..]) = home();
        reply(&mut bot, 40, "/wake Mac");
        let d = bot.take_dials().remove(0);
        let done = result(&d, OpState::Completed { output: None });
        bot.finish_dial(&d, Ok(answer(done)), NOW).unwrap();
        bot.wake_checks(NOW + WAKE_CHECK_MS).unwrap();
        let check = bot.take_dials().remove(0);
        let text = bot
            .finish_dial(
                &check,
                Err(DialError::Unreachable("no answer in 30 s".into())),
                NOW + WAKE_CHECK_MS + 30_000,
            )
            .unwrap();
        assert!(text.is_empty(), "a quiet check: {text}");
        let notes = bot.wake_checks(NOW + WAKE_WAIT_MS).unwrap();
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].1.contains("Mac did not come online in 5 minutes"),
            "{}",
            notes[0].1
        );
        assert!(bot.take_dials().is_empty());
        assert!(!bot.wakes.contains_key(&desk));
    }

    #[test]
    fn the_device_page_offers_wake_only_when_it_is_offline_with_a_known_card() {
        let (mut bot, [desk, laptop, _, _]) = home();
        let keys = |bot: &mut Bot, id: DeviceId, now: u64| -> Vec<String> {
            let (_, keys) = bot.menu_device(id, None, now);
            match keys {
                crate::Keys::Inline(rows) => rows.into_iter().flatten().map(|(_, d)| d).collect(),
                _ => Vec::new(),
            }
        };
        assert!(keys(&mut bot, desk, NOW).contains(&format!("wk:{desk}")));
        // The laptop was heard from just now.
        assert!(!keys(&mut bot, laptop, NOW).contains(&format!("wk:{laptop}")));
        assert!(bot.wake_offered(laptop, NOW + WAKE_OFFER_AFTER_MS));
        // The button asks a neighbour, and the message says which.
        let r = bot
            .handle(&press(50, &format!("wk:{desk}")), NOW + 11)
            .unwrap()
            .map(|r| r.1);
        assert!(
            r.as_deref()
                .is_some_and(|r| r.contains("Asking PC10 to send the Wake-on-LAN signal")),
            "{r:?}"
        );
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert!(matches!(dials[0].op, Op::Wake { .. }));
    }

    #[test]
    fn an_event_from_the_woken_device_says_it_is_online() {
        let (mut bot, [desk, ..]) = home();
        reply(&mut bot, 40, "/wake Mac");
        // Before a helper sent the signal, an answer from the device says nothing.
        assert_eq!(bot.wake_arrived(desk), None);
        let d = bot.take_dials().remove(0);
        let done = result(&d, OpState::Completed { output: None });
        bot.finish_dial(&d, Ok(answer(done)), NOW).unwrap();
        assert_eq!(
            bot.wake_arrived(desk).as_deref(),
            Some("Mac is online now.")
        );
        assert_eq!(bot.wake_arrived(desk), None, "once");
    }
}
