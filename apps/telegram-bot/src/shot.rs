//! One picture of a device's screen in the chat: `/screenshot NAME`, the device page's
//! Screenshot button and the Mini App's. The agent takes one frame through its desktop helper,
//! with the consent of a view-only remote desktop session, and sends the helper's `Screen` and
//! `Frame` bodies on a stream ([`Op::Screenshot`]). The bot puts the tiles together, scales the
//! picture to at most [`MAX_WIDTH`] pixels across and sends it as a JPEG photo.
//!
//! A device with several screens (an agent from [`crate::FEATURES_1_10_AGENT`] lists each in its
//! `Hello`) gets a question first: one button per screen and All screens, or
//! `/screenshot NAME 2` and `/screenshot NAME all` directly ([`Op::ScreenshotOf`]). An older
//! agent takes only the primary screen of the console, and the bot says so.

use crate::registry::AuthState;
use crate::screen::Scaler;
use crate::{Bot, BotError};
use devicemesh_protocol::{
    DeviceId, MAX_DESKTOP_MESSAGE, Op, OpResult, OpState, ShotPick, ToViewer,
};
use devicemesh_viewer_session::{Limits, Screen};

/// The first agent that takes [`Op::Screenshot`]. An older one fails to parse it and closes the
/// connection, so the bot does not send it there.
pub const SCREENSHOT_AGENT_VERSION: &str = crate::FEATURES_1_9_AGENT;
/// The first agent that takes a picked screen ([`Op::ScreenshotOf`]).
pub const PICK_AGENT_VERSION: &str = crate::FEATURES_1_10_AGENT;
/// The photo is at most this wide; a smaller screen keeps its size.
pub const MAX_WIDTH: u16 = 1920;
/// The photo is at most this large. Telegram takes 10 MB; a phone loads 5 MB quickly enough.
pub const MAX_PHOTO_BYTES: usize = 5_000_000;
/// JPEG qualities to try, best first, until the photo fits [`MAX_PHOTO_BYTES`].
const QUALITIES: [u8; 4] = [85, 72, 60, 45];

/// The photo of one screenshot.
#[derive(Debug)]
pub struct Photo {
    pub jpeg: Vec<u8>,
    /// The scaled size.
    pub width: u16,
    pub height: u16,
}

/// The agent's bytes of a completed screenshot whose size and SHA-256 match its output
/// `shot <width> <height> <size> <sha256 hex>`. None: not a completed screenshot (the result says
/// what happened). Err: the bytes did not come whole.
pub fn received(result: &OpResult, bytes: Option<Vec<u8>>) -> Option<Result<Vec<u8>, String>> {
    if !result.op.is_screenshot() {
        return None;
    }
    let OpState::Completed { output: Some(out) } = &result.state else {
        return None;
    };
    let mut words = out.split(' ');
    let (Some("shot"), Some(_), Some(_), Some(size), Some(sha), None) = (
        words.next(),
        words.next(),
        words.next(),
        words.next(),
        words.next(),
        words.next(),
    ) else {
        return None;
    };
    let Some(bytes) = bytes else {
        return Some(Err("the picture did not come from the device".into()));
    };
    use sha2::Digest;
    let got: String = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if size.parse::<usize>().ok() != Some(bytes.len()) || got != sha {
        return Some(Err("the picture came damaged".into()));
    }
    Some(Ok(bytes))
}

/// The screen size in a completed screenshot's output, for the caption.
pub fn screen_size(out: &str) -> Option<(u16, u16)> {
    let mut words = out.split(' ');
    if words.next() != Some("shot") {
        return None;
    }
    Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
}

/// The bodies from the agent as one JPEG: a `Screen` first, then `Frame`s whose tiles cover it.
/// The device is paired but may be compromised: every size is checked before memory is taken.
pub fn photo(mut bytes: &[u8]) -> Result<Photo, String> {
    let mut screen: Option<Screen> = None;
    while !bytes.is_empty() {
        let (len, rest) = bytes
            .split_first_chunk::<4>()
            .ok_or("the picture ends inside a length")?;
        let len = u32::from_be_bytes(*len) as usize;
        if len > MAX_DESKTOP_MESSAGE || len > rest.len() {
            return Err("the picture has a bad length".into());
        }
        let (body, rest) = rest.split_at(len);
        bytes = rest;
        match ToViewer::decode(body).map_err(|e| format!("the picture does not read: {e}"))? {
            ToViewer::Screen { width, height } => {
                screen = Some(Screen::within(width, height, &Limits::WEB)?);
            }
            ToViewer::Frame { tiles, .. } => {
                let s = screen
                    .as_mut()
                    .ok_or("the picture has tiles before its size")?;
                for tile in &tiles {
                    s.blit(tile)?;
                }
            }
            _ => return Err("the picture holds something other than the screen".into()),
        }
    }
    let screen = screen.ok_or("the picture is empty")?;
    let mut scaler = Scaler::default();
    scaler.take(
        screen.width(),
        screen.height(),
        screen.rgba(),
        MAX_WIDTH,
        None,
    );
    let (width, height, rgb) = scaler.rgb();
    for quality in QUALITIES {
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, quality)
            .encode(rgb, width, height, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| format!("JPEG: {e}"))?;
        if jpeg.len() <= MAX_PHOTO_BYTES {
            return Ok(Photo {
                jpeg,
                width,
                height,
            });
        }
    }
    Err("the picture is too large for a photo".into())
}

impl Bot {
    /// Why this device cannot take a screenshot now, or Ok. The bot knows what the newest `Hello`
    /// said; the agent checks again.
    pub(crate) fn screenshot_gate(&self, id: DeviceId) -> Result<(), String> {
        let l = self.lang();
        let device = self.name(id);
        let Some(d) = self.state.registry.get(id) else {
            return Err(ts!(
                l,
                "This device is not in the list.",
                "Bu cihaz siyahıda yoxdur.",
                "Этого устройства нет в списке."
            )
            .into());
        };
        if d.auth != AuthState::Authorized {
            return Err(ts!(
                l,
                "Only an approved device takes a screenshot.",
                "Ekran şəklini yalnız təsdiqlənmiş cihaz çəkə bilər.",
                "Снимок экрана делает только одобренное устройство.",
            )
            .into());
        }
        if let Some(s) = &d.display {
            if !s.info.remote_desktop {
                return Err(t!(
                    l,
                    "Remote desktop is off on {device}. A screenshot goes through it, so turn it \
                     on at the device first.",
                    "{device} cihazında uzaq masaüstü söndürülüb. Ekran şəkli onun vasitəsilə \
                     çəkilir. Əvvəlcə onu cihazda yandırın.",
                    "На {device} выключен удалённый рабочий стол. Снимок экрана делается через \
                     него, поэтому сначала включите его на устройстве.",
                ));
            }
            if s.info.headless {
                return Err(t!(
                    l,
                    "{device} has no screen, so there is nothing to take a picture of.",
                    "{device} cihazının ekranı yoxdur. Şəkli çəkiləcək bir şey yoxdur.",
                    "У {device} нет экрана, поэтому снимать нечего.",
                ));
            }
        }
        if !self.agent_at_least(id, SCREENSHOT_AGENT_VERSION) {
            let first = SCREENSHOT_AGENT_VERSION;
            return Err(t!(
                l,
                "{device} needs DeviceMesh {first} or newer for a screenshot. Update the device \
                 first: tap its update button, or send /update {device} X.Y.Z.",
                "Ekran şəkli üçün {device} cihazında DeviceMesh {first} və ya daha yeni versiya \
                 olmalıdır. Əvvəlcə cihazı yeniləyin: onun yeniləmə düyməsinə basın və ya \
                 /update {device} X.Y.Z göndərin.",
                "Для снимка экрана на {device} нужен DeviceMesh {first} или новее. Сначала \
                 обновите устройство: нажмите его кнопку обновления или отправьте /update \
                 {device} X.Y.Z.",
            ));
        }
        Ok(())
    }

    /// The screens that the device's newest `Hello` listed one by one (an agent from 1.10.0),
    /// in the order of the buttons, and the "All screens" picks of sessions with more than one.
    pub(crate) fn shot_choices(&self, id: DeviceId) -> Vec<ShotChoice> {
        let Some(info) = self
            .state
            .registry
            .get(id)
            .and_then(|d| d.display.as_ref())
            .map(|s| &s.info)
        else {
            return Vec::new();
        };
        let sessions: Vec<(u32, &devicemesh_protocol::DisplaySession)> = info
            .sessions
            .iter()
            .filter_map(|s| Some((s.session?, s)))
            .filter(|(_, s)| !s.screens.is_empty())
            .collect();
        let several = sessions.len() > 1;
        let mut out = Vec::new();
        for (k, (session, s)) in sessions.iter().enumerate() {
            for screen in &s.screens {
                out.push(ShotChoice {
                    pick: ShotPick {
                        session: *session,
                        monitor: Some(screen.id),
                    },
                    size: Some((screen.width, screen.height)),
                    primary: screen.primary,
                    session_no: several.then_some(k + 1),
                });
            }
        }
        for (k, (session, s)) in sessions.iter().enumerate() {
            if s.screens.len() > 1 {
                out.push(ShotChoice {
                    pick: ShotPick {
                        session: *session,
                        monitor: None,
                    },
                    size: None,
                    primary: false,
                    session_no: several.then_some(k + 1),
                });
            }
        }
        out
    }

    /// Monitors with a size over all sessions, as any agent reports them (also before 1.10.0).
    fn monitor_count(&self, id: DeviceId) -> u32 {
        self.state
            .registry
            .get(id)
            .and_then(|d| d.display.as_ref())
            .map_or(0, |s| s.info.sessions.iter().map(|x| x.monitors).sum())
    }

    /// The label of one choice: "Screen 2 (1920x1080)", "All screens".
    fn shot_label(&self, n: usize, c: &ShotChoice) -> String {
        let l = self.lang();
        let session = c.session_no;
        match (c.size, session) {
            (Some((w, h)), None) => {
                if c.primary {
                    t!(
                        l,
                        "Screen {n} ({w}x{h}, primary)",
                        "Ekran {n} ({w}x{h}, əsas)",
                        "Экран {n} ({w}x{h}, основной)"
                    )
                } else {
                    t!(
                        l,
                        "Screen {n} ({w}x{h})",
                        "Ekran {n} ({w}x{h})",
                        "Экран {n} ({w}x{h})"
                    )
                }
            }
            (Some((w, h)), Some(k)) => {
                if c.primary {
                    t!(
                        l,
                        "Screen {n} ({w}x{h}, primary, session {k})",
                        "Ekran {n} ({w}x{h}, əsas, sessiya {k})",
                        "Экран {n} ({w}x{h}, основной, сеанс {k})"
                    )
                } else {
                    t!(
                        l,
                        "Screen {n} ({w}x{h}, session {k})",
                        "Ekran {n} ({w}x{h}, sessiya {k})",
                        "Экран {n} ({w}x{h}, сеанс {k})"
                    )
                }
            }
            (None, None) => ts!(l, "All screens", "Bütün ekranlar", "Все экраны").into(),
            (None, Some(k)) => t!(
                l,
                "All screens of session {k}",
                "Sessiya {k}: bütün ekranlar",
                "Все экраны сеанса {k}"
            ),
        }
    }

    /// The question for a device with several screens, with its buttons in [`Bot::take_keys`].
    fn shot_question(&mut self, id: DeviceId, choices: &[ShotChoice]) -> String {
        let rows = choices
            .iter()
            .enumerate()
            .map(|(i, c)| {
                vec![(
                    self.shot_label(i + 1, c),
                    crate::menu::Tap::Shot(id, c.pick).data(),
                )]
            })
            .collect();
        self.keys = crate::Keys::Inline(rows);
        let (device, n) = (
            self.name(id),
            choices.iter().filter(|c| c.size.is_some()).count(),
        );
        t!(
            self.lang(),
            "{device} has {n} screens. Which one goes to the chat? All screens sends one picture of all of them, as they are arranged.",
            "{device} cihazında {n} ekran var. Hansı ekranın şəkli söhbətə göndərilsin? \
                \"Bütün ekranlar\" düyməsi hamısını yerləşdikləri kimi bir şəkildə göndərir.",
            "У {device} {n} экранов. Снимок какого экрана прислать в чат? «Все экраны» пришлёт один снимок всех экранов так, как они расположены.",
        )
    }

    /// Queue a screenshot after [`Bot::screenshot_gate`]. None: it went out, and the photo or
    /// the reason comes from [`Bot::finish_dial`]. Some: the reply, which is why not, the
    /// question which screen (its buttons in [`Bot::take_keys`]), or a note beside the picture
    /// that comes. `pick`: a screen that the owner picked.
    pub(crate) fn screenshot(
        &mut self,
        update_id: i64,
        chat_id: i64,
        id: DeviceId,
        pick: Option<ShotPick>,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if let Err(why) = self.screenshot_gate(id) {
            return Ok(Some(why));
        }
        let l = self.lang();
        let device = self.name(id);
        let first = PICK_AGENT_VERSION;
        let new = self.agent_at_least(id, PICK_AGENT_VERSION);
        if let Some(pick) = pick {
            if !new {
                return Ok(Some(t!(
                    l,
                    "{device} takes only its primary screen. To pick a screen, it needs DeviceMesh {first} or newer: tap its update button, or send /update {device} X.Y.Z.",
                    "{device} cihazı yalnız əsas ekranın şəklini çəkir. Ekran seçmək üçün cihazda \
                        DeviceMesh {first} və ya daha yeni versiya olmalıdır. Onun yeniləmə \
                        düyməsinə basın və ya /update {device} X.Y.Z göndərin.",
                    "{device} снимает только основной экран. Чтобы выбрать экран, нужен DeviceMesh {first} или новее: нажмите кнопку обновления устройства или отправьте /update {device} X.Y.Z.",
                )));
            }
            // `screenshot_of` is a journal line that a bot before 1.10.0 cannot read.
            if self.rollback_possible() {
                return Ok(Some(self.just_started()));
            }
            self.queue_dial(
                update_id,
                chat_id,
                Op::ScreenshotOf(pick),
                id,
                now_ms,
                false,
            )?;
            return Ok(None);
        }
        if new {
            let choices = self.shot_choices(id);
            if choices.len() > 1 {
                return Ok(Some(self.shot_question(id, &choices)));
            }
            self.queue_dial(update_id, chat_id, Op::Screenshot, id, now_ms, false)?;
            return Ok(None);
        }
        self.queue_dial(update_id, chat_id, Op::Screenshot, id, now_ms, false)?;
        if self.monitor_count(id) > 1 {
            return Ok(Some(t!(
                l,
                "Asking {device} for a picture of its primary screen. It has more screens: to pick one, it needs DeviceMesh {first} or newer (/update {device} X.Y.Z).",
                "{device} cihazından əsas ekranın şəkli istənilir. Cihazın başqa ekranları da \
                    var: onlardan birini seçmək üçün DeviceMesh {first} və ya daha yeni versiya \
                    lazımdır (/update {device} X.Y.Z).",
                "Запрос снимка основного экрана у {device}. У него есть и другие экраны: чтобы выбрать один, нужен DeviceMesh {first} или новее (/update {device} X.Y.Z).",
            )));
        }
        Ok(None)
    }

    /// `/screenshot NAME [N | all]`.
    pub(crate) fn screenshot_command(
        &mut self,
        update_id: i64,
        chat_id: i64,
        arg: &str,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        let l = self.lang();
        if arg.is_empty() {
            return Ok(Some(
                ts!(
                    l,
                    "Send /screenshot NAME: the device sends one picture of its screen here. With several screens, add a number or all: /screenshot NAME 2.",
                    "/screenshot AD göndərin: cihaz ekranının bir şəklini bura göndərəcək. \
                        Cihazın bir neçə ekranı varsa, nömrə və ya all əlavə edin: \
                        /screenshot AD 2.",
                    "Отправьте /screenshot ИМЯ: устройство пришлёт сюда один снимок экрана. Если экранов несколько, добавьте номер или all: /screenshot ИМЯ 2.",
                )
                .into(),
            ));
        }
        // A whole name that is a device wins, so a device named "PC 2" still works.
        let (name, which) = match self.resolve("/screenshot", arg) {
            Ok(_) => (arg, None),
            Err(_) => match arg.rsplit_once(char::is_whitespace) {
                Some((name, last))
                    if !name.trim().is_empty()
                        && (last.eq_ignore_ascii_case("all")
                            || last.chars().all(|c| c.is_ascii_digit())) =>
                {
                    (name.trim_end(), Some(last))
                }
                _ => (arg, None),
            },
        };
        let id = match self.resolve("/screenshot", name) {
            Ok(id) => id,
            Err(text) => return Ok(Some(text)),
        };
        let Some(which) = which else {
            return self.screenshot(update_id, chat_id, id, None, now_ms);
        };
        if let Err(why) = self.screenshot_gate(id) {
            return Ok(Some(why));
        }
        let device = self.name(id);
        let first = PICK_AGENT_VERSION;
        if !self.agent_at_least(id, PICK_AGENT_VERSION) {
            return Ok(Some(t!(
                l,
                "{device} takes only its primary screen. To pick a screen, it needs DeviceMesh {first} or newer: tap its update button, or send /update {device} X.Y.Z.",
                "{device} cihazı yalnız əsas ekranın şəklini çəkir. Ekran seçmək üçün cihazda \
                    DeviceMesh {first} və ya daha yeni versiya olmalıdır. Onun yeniləmə \
                    düyməsinə basın və ya /update {device} X.Y.Z göndərin.",
                "{device} снимает только основной экран. Чтобы выбрать экран, нужен DeviceMesh {first} или новее: нажмите кнопку обновления устройства или отправьте /update {device} X.Y.Z.",
            )));
        }
        let choices = self.shot_choices(id);
        let screens: Vec<&ShotChoice> = choices.iter().filter(|c| c.size.is_some()).collect();
        let pick = if which.eq_ignore_ascii_case("all") {
            match choices
                .iter()
                .filter(|c| c.size.is_none())
                .collect::<Vec<_>>()
                .as_slice()
            {
                [one] => Some(one.pick),
                // One screen: the plain screenshot is all of it.
                [] if screens.len() <= 1 => None,
                _ => {
                    return Ok(Some(self.shot_question(id, &choices)));
                }
            }
        } else {
            let n: usize = which.parse().unwrap_or(0);
            match n.checked_sub(1).and_then(|i| screens.get(i)) {
                Some(c) => Some(c.pick),
                None => {
                    let count = screens.len().max(1);
                    return Ok(Some(t!(
                        l,
                        "{device} has screens 1 to {count}. Send /screenshot {device} and pick one with the buttons.",
                        "{device} cihazının ekranları 1-dən {count}-ə qədərdir. /screenshot \
                            {device} göndərin və düymələrlə birini seçin.",
                        "У {device} экраны с 1 по {count}. Отправьте /screenshot {device} и выберите экран кнопкой.",
                    )));
                }
            }
        };
        self.screenshot(update_id, chat_id, id, pick, now_ms)
    }
}

/// A pick as the buttons and the Mini App write it: `SESSION.MONITOR`, or `SESSION.a` for all
/// screens of the session. Only that exact form.
pub(crate) fn parse_pick(text: &str) -> Option<ShotPick> {
    let (session, monitor) = text.split_once('.')?;
    let number = |t: &str| {
        let n: u32 = t.parse().ok()?;
        (n.to_string() == t).then_some(n)
    };
    let session = number(session)?;
    let monitor = match monitor {
        "a" => None,
        m => Some(number(m)?),
    };
    Some(ShotPick { session, monitor })
}

/// [`parse_pick`]'s form of a pick.
pub(crate) fn pick_text(pick: ShotPick) -> String {
    match pick.monitor {
        Some(m) => format!("{}.{m}", pick.session),
        None => format!("{}.a", pick.session),
    }
}

/// One button of the screen question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShotChoice {
    pub pick: ShotPick,
    /// None: all screens of the session.
    pub size: Option<(u16, u16)>,
    pub primary: bool,
    /// The session's number for people, when more than one session lists screens.
    pub session_no: Option<usize>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::Keys;
    use crate::chatfile::tests::{NOW, bot_with, press, text};
    use crate::menu::Tap;
    use devicemesh_protocol::{CommandId, DisplayInfo, TILE_SIZE, Tile};

    /// The bytes an agent sends for a `w` × `h` screen of one colour (BGRA), with tiles in
    /// `frames` frames.
    fn agent_bytes(w: u16, h: u16, bgra: [u8; 4], frames: usize) -> Vec<u8> {
        let mut tiles = Vec::new();
        for y in (0..h).step_by(usize::from(TILE_SIZE)) {
            for x in (0..w).step_by(usize::from(TILE_SIZE)) {
                let (tw, th) = (TILE_SIZE.min(w - x), TILE_SIZE.min(h - y));
                let raw = bgra.repeat(usize::from(tw) * usize::from(th));
                tiles.push(Tile {
                    x,
                    y,
                    w: tw,
                    h: th,
                    zstd: zstd::bulk::compress(&raw, 1).unwrap(),
                });
            }
        }
        let mut bodies = vec![
            ToViewer::Screen {
                width: w,
                height: h,
            }
            .encode()
            .unwrap(),
        ];
        let per = tiles.len().div_ceil(frames);
        for chunk in tiles.chunks(per) {
            let f = ToViewer::Frame {
                number: 1,
                tiles: chunk.to_vec(),
            };
            bodies.push(f.encode().unwrap());
        }
        framed(&bodies)
    }

    fn framed(bodies: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for b in bodies {
            out.extend(u32::try_from(b.len()).unwrap().to_be_bytes());
            out.extend(b);
        }
        out
    }

    fn result(output: &str) -> OpResult {
        OpResult {
            command_id: CommandId::new(),
            device_id: DeviceId::new(),
            op: Op::Screenshot,
            seq: 1,
            state: OpState::Completed {
                output: Some(output.into()),
            },
            at: NOW,
            run_id: None,
            output_cut: None,
        }
    }

    fn hex(bytes: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn a_small_screen_keeps_its_size_and_becomes_a_jpeg_of_its_colour() {
        // BGRA blue-ish: red 10, green 120, blue 200.
        let p = photo(&agent_bytes(130, 70, [200, 120, 10, 0], 2)).unwrap();
        assert_eq!((p.width, p.height), (130, 70));
        assert_eq!(&p.jpeg[..2], &[0xFF, 0xD8]);
        assert_eq!(&p.jpeg[p.jpeg.len() - 2..], &[0xFF, 0xD9]);
        assert!(p.jpeg.len() < MAX_PHOTO_BYTES);
    }

    #[test]
    fn a_4k_screen_is_scaled_to_1920_wide_and_stays_under_5_mb() {
        let p = photo(&agent_bytes(3840, 2160, [30, 30, 30, 255], 7)).unwrap();
        assert_eq!((p.width, p.height), (MAX_WIDTH, 1080));
        assert!(p.jpeg.len() <= MAX_PHOTO_BYTES);
    }

    #[test]
    fn damaged_or_odd_bytes_from_a_device_are_refused() {
        let good = agent_bytes(64, 64, [0, 0, 0, 0], 1);
        assert!(photo(&good[..good.len() - 1]).is_err(), "cut short");
        assert!(photo(&good[..2]).is_err(), "inside a length");
        assert!(photo(&[]).is_err(), "empty");
        let tile_first = framed(&[ToViewer::Frame {
            number: 1,
            tiles: Vec::new(),
        }
        .encode()
        .unwrap()]);
        assert!(photo(&tile_first).is_err(), "tiles before the size");
        let huge = framed(&[ToViewer::Screen {
            width: 8000,
            height: 8000,
        }
        .encode()
        .unwrap()]);
        assert!(photo(&huge).is_err(), "over the bot's screen limit");
        let other = framed(&[ToViewer::End(devicemesh_protocol::EndReason::Idle)
            .encode()
            .unwrap()]);
        assert!(photo(&other).is_err());
        let mut long = 5_000_000u32.to_be_bytes().to_vec();
        long.extend([0; 16]);
        assert!(photo(&long).is_err(), "a length past the end");
    }

    #[test]
    fn only_bytes_that_match_the_output_are_the_picture() {
        let bytes = agent_bytes(64, 64, [1, 2, 3, 0], 1);
        let r = result(&format!("shot 64 64 {} {}", bytes.len(), hex(&bytes)));
        assert_eq!(received(&r, Some(bytes.clone())), Some(Ok(bytes.clone())));
        assert!(matches!(received(&r, None), Some(Err(_))));
        let mut bad = bytes.clone();
        bad[10] ^= 1;
        assert!(matches!(received(&r, Some(bad)), Some(Err(_))));
        assert!(matches!(
            received(&r, Some(bytes[1..].to_vec())),
            Some(Err(_))
        ));
        // A failed screenshot or another operation has no picture: its result says why.
        let mut failed = r.clone();
        failed.state = OpState::Failed {
            reason: "the person at the device said no".into(),
        };
        assert_eq!(received(&failed, Some(bytes.clone())), None);
        let mut other = r.clone();
        other.op = Op::Status;
        assert_eq!(received(&other, Some(bytes)), None);
        assert_eq!(screen_size("shot 2560 1440 9 ab"), Some((2560, 1440)));
        assert_eq!(screen_size("sent 9 ab"), None);
    }

    /// A Windows device that reports [`crate::MIN_AGENT`] and remote desktop on.
    fn old_agent() -> (Bot, DeviceId) {
        let (mut bot, id) = bot_with("windows", true);
        bot.take_dials();
        (bot, id)
    }

    fn new_agent(bot: &mut Bot, id: DeviceId) {
        bot.state
            .registry
            .accept_hello(id, u64::MAX - 900, SCREENSHOT_AGENT_VERSION);
    }

    fn reply(bot: &mut Bot, n: i64, msg: &str) -> Option<String> {
        bot.handle(&text(n, msg), NOW + 10).unwrap().map(|r| r.1)
    }

    #[test]
    fn an_older_agent_is_told_to_update_and_gets_no_command() {
        let (mut bot, id) = old_agent();
        let r = reply(&mut bot, 20, "/screenshot Mac").unwrap();
        assert!(
            r.contains("1.9.0") && r.contains("Update the device first"),
            "{r}"
        );
        assert!(
            bot.take_dials().is_empty(),
            "an old agent would drop the connection"
        );
        // The device page's button says the same, in a message, not in a short notice.
        bot.handle(&press(21, &format!("sc:{id}")), NOW + 11)
            .unwrap();
        assert!(bot.take_dials().is_empty());
        assert!(bot.take_taps()[0].notice.is_none());
        // In Azerbaijani and Russian too.
        bot.set_lang(crate::i18n::Lang::Az, true).unwrap();
        let r = reply(&mut bot, 22, "/screenshot Mac").unwrap();
        assert!(r.contains("Əvvəlcə cihazı yeniləyin"), "{r}");
        bot.set_lang(crate::i18n::Lang::Ru, true).unwrap();
        let r = reply(&mut bot, 23, "/screenshot Mac").unwrap();
        assert!(r.contains("Сначала обновите устройство"), "{r}");
    }

    #[test]
    fn a_new_agent_gets_the_command_from_text_button_and_page() {
        let (mut bot, id) = old_agent();
        new_agent(&mut bot, id);
        assert_eq!(reply(&mut bot, 20, "/screenshot Mac"), None);
        let dials = bot.take_dials();
        assert_eq!(dials.len(), 1);
        assert_eq!(
            (dials[0].op, dials[0].target.device_id),
            (Op::Screenshot, id)
        );
        // With the bot's name, as Telegram may send it.
        assert_eq!(
            reply(&mut bot, 21, "/screenshot@devicemesh_test_bot Mac"),
            None
        );
        assert_eq!(bot.take_dials()[0].op, Op::Screenshot);
        // The device page has the button; its press queues the same command.
        let (_, Keys::Inline(rows)) = bot.menu_device(id, None, NOW) else {
            panic!("no buttons");
        };
        let data = format!("sc:{id}");
        assert!(
            rows.iter()
                .flatten()
                .any(|(label, d)| label == "Screenshot" && *d == data)
        );
        assert_eq!(Tap::parse(&data), Some(Tap::Screenshot(id)));
        assert_eq!(Tap::Screenshot(id).data(), data);
        bot.handle(&press(22, &data), NOW + 11).unwrap();
        assert_eq!(bot.take_dials()[0].op, Op::Screenshot);
        assert!(
            bot.take_taps()[0]
                .notice
                .as_deref()
                .unwrap()
                .contains("Asking Mac")
        );
        // The Mini App's action.
        let action = format!(r#"{{"v":2,"op":"screenshot","dev":"{id}"}}"#);
        assert_eq!(
            crate::AppAction::parse(&action),
            Some(crate::AppAction::Screenshot(id, None))
        );
        assert_eq!(
            crate::AppAction::parse(&format!(
                r#"{{"v":2,"op":"screenshot","dev":"{id}","n":1}}"#
            )),
            None
        );
        assert_eq!(bot.app_action(30, 111, &action, NOW + 12).unwrap(), None);
        assert_eq!(bot.take_dials()[0].op, Op::Screenshot);
        // Its button shows where remote desktop is on.
        let snap = bot.app_snapshot(NOW);
        assert_eq!(snap["d"][0]["sc"], 1);
    }

    #[test]
    fn the_screen_offers_paste_and_copy_only_for_an_agent_that_reads_them() {
        let (mut bot, id) = old_agent();
        let snap = bot.app_snapshot(NOW);
        assert_eq!(snap["d"][0]["sc"], 1);
        assert!(
            snap["d"][0].get("tx").is_none(),
            "an older agent ends on them"
        );
        new_agent(&mut bot, id);
        assert_eq!(bot.app_snapshot(NOW)["d"][0]["tx"], 1);
    }

    #[test]
    fn no_command_without_remote_desktop_or_a_screen_or_a_name() {
        let (mut bot, id) = old_agent();
        new_agent(&mut bot, id);
        let r = reply(&mut bot, 20, "/screenshot").unwrap();
        assert!(r.contains("/screenshot NAME"), "{r}");
        let r = reply(&mut bot, 21, "/screenshot Nobody").unwrap();
        assert!(r.contains("No approved device"), "{r}");
        let off = DisplayInfo::default();
        bot.state
            .registry
            .accept_display(id, u64::MAX - 1 + 1, off, NOW);
        let r = reply(&mut bot, 22, "/screenshot Mac").unwrap();
        assert!(r.contains("Remote desktop is off on Mac"), "{r}");
        assert!(bot.app_snapshot(NOW)["d"][0].get("sc").is_none());
        assert!(bot.take_dials().is_empty());
    }

    fn monitor(id: u32, width: u16, height: u16, primary: bool) -> devicemesh_protocol::Monitor {
        devicemesh_protocol::Monitor {
            id,
            name: format!("M{id}"),
            x: 0,
            y: 0,
            width,
            height,
            primary,
        }
    }

    /// The device reports `sessions` (the agent's number and its monitors), from agent `version`.
    fn screens(
        bot: &mut Bot,
        id: DeviceId,
        version: &str,
        sessions: &[(u32, Vec<devicemesh_protocol::Monitor>)],
        seq: u64,
    ) {
        use devicemesh_protocol::{DisplayKind, DisplaySession};
        bot.state.registry.accept_hello(id, seq, version);
        let old = !crate::updates::version_at_least(version, PICK_AGENT_VERSION);
        let list = sessions
            .iter()
            .map(|(n, m)| {
                let mut s = DisplaySession::new(DisplayKind::Windows, m).in_session(*n);
                // An agent before 1.10.0 lists no screens and no session number.
                if old {
                    s.screens.clear();
                    s.session = None;
                }
                s
            })
            .collect();
        let info = DisplayInfo::new(true, list, None, None);
        // A newer report than the fixture's, each time.
        bot.state.registry.get_mut(id).unwrap().display = None;
        assert!(bot.state.registry.accept_display(id, seq, info, NOW));
    }

    fn datas(keys: &Keys) -> Vec<(String, String)> {
        let Keys::Inline(rows) = keys else {
            panic!("{keys:?}");
        };
        rows.iter().flatten().cloned().collect()
    }

    #[test]
    fn several_screens_get_a_question_and_a_pick_takes_that_screen() {
        let (mut bot, id) = old_agent();
        let two = vec![monitor(7, 1920, 1080, false), monitor(9, 2560, 1440, true)];
        screens(
            &mut bot,
            id,
            crate::FEATURES_1_10_AGENT,
            &[(3, two)],
            u64::MAX - 800,
        );
        let r = reply(&mut bot, 20, "/screenshot Mac").unwrap();
        assert!(r.contains("Mac has 2 screens"), "{r}");
        assert!(bot.take_dials().is_empty(), "not before the pick");
        let buttons = datas(&bot.take_keys());
        assert_eq!(
            buttons,
            vec![
                (
                    "Screen 1 (2560x1440, primary)".into(),
                    format!("sc:{id}:3.9")
                ),
                ("Screen 2 (1920x1080)".into(), format!("sc:{id}:3.7")),
                ("All screens".into(), format!("sc:{id}:3.a")),
            ]
        );
        let one = ShotPick {
            session: 3,
            monitor: Some(7),
        };
        let all = ShotPick {
            session: 3,
            monitor: None,
        };
        assert_eq!(Tap::parse(&buttons[1].1), Some(Tap::Shot(id, one)));
        assert_eq!(Tap::parse(&buttons[2].1), Some(Tap::Shot(id, all)));
        for bad in ["3.", ".7", "3.07", "3.b", "3.7.1", "-3.7", "3"] {
            assert_eq!(Tap::parse(&format!("sc:{id}:{bad}")), None, "{bad}");
        }
        // A press: that screen.
        bot.handle(&press(21, &buttons[1].1), NOW + 11).unwrap();
        assert_eq!(bot.take_dials()[0].op, Op::ScreenshotOf(one));
        assert!(
            bot.take_taps()[0]
                .notice
                .as_deref()
                .unwrap()
                .contains("Asking Mac")
        );
        // Typed: a number, all, and a number that is not there.
        assert_eq!(reply(&mut bot, 22, "/screenshot Mac 1"), None);
        let first = ShotPick {
            session: 3,
            monitor: Some(9),
        };
        assert_eq!(bot.take_dials()[0].op, Op::ScreenshotOf(first));
        assert_eq!(reply(&mut bot, 23, "/screenshot Mac ALL"), None);
        assert_eq!(bot.take_dials()[0].op, Op::ScreenshotOf(all));
        let r = reply(&mut bot, 24, "/screenshot Mac 3").unwrap();
        assert!(r.contains("screens 1 to 2"), "{r}");
        assert!(bot.take_dials().is_empty());
        // In Azerbaijani.
        bot.set_lang(crate::i18n::Lang::Az, true).unwrap();
        let r = reply(&mut bot, 25, "/screenshot Mac").unwrap();
        assert!(r.contains("2 ekran var"), "{r}");
        assert_eq!(datas(&bot.take_keys())[0].0, "Ekran 1 (2560x1440, əsas)");
    }

    /// Before its first good poll the bot may still be rolled back to 1.9.0, which stops at a
    /// `screenshot_of` line in its journal: the pick waits, the primary screen does not.
    #[test]
    fn a_picked_screen_waits_for_the_first_poll() {
        let (mut bot, id) = old_agent();
        let two = vec![monitor(7, 1920, 1080, false), monitor(9, 2560, 1440, true)];
        screens(
            &mut bot,
            id,
            crate::FEATURES_1_10_AGENT,
            &[(3, two)],
            u64::MAX - 800,
        );
        bot.hold_settings();
        let r = reply(&mut bot, 20, "/screenshot Mac 2").unwrap();
        assert!(r.contains("just started"), "{r}");
        assert!(bot.take_dials().is_empty());
        let journal = std::fs::read_to_string(bot.paths.journal()).unwrap();
        assert!(!journal.contains("screenshot_of"), "{journal}");
        bot.release_settings().unwrap();
        assert_eq!(reply(&mut bot, 21, "/screenshot Mac 2"), None);
        assert!(matches!(bot.take_dials()[0].op, Op::ScreenshotOf(_)));
    }

    #[test]
    fn one_screen_asks_nothing_and_two_sessions_name_the_session() {
        let (mut bot, id) = old_agent();
        screens(
            &mut bot,
            id,
            crate::FEATURES_1_10_AGENT,
            &[(1, vec![monitor(1, 1920, 1080, true)])],
            u64::MAX - 800,
        );
        assert_eq!(reply(&mut bot, 20, "/screenshot Mac"), None);
        assert_eq!(bot.take_dials()[0].op, Op::Screenshot);
        // `all` with one screen is that screen.
        assert_eq!(reply(&mut bot, 21, "/screenshot Mac all"), None);
        assert_eq!(bot.take_dials()[0].op, Op::Screenshot);
        screens(
            &mut bot,
            id,
            crate::FEATURES_1_10_AGENT,
            &[
                (1, vec![monitor(1, 1920, 1080, true)]),
                (
                    4,
                    vec![monitor(2, 1280, 720, true), monitor(3, 800, 600, false)],
                ),
            ],
            u64::MAX - 700,
        );
        reply(&mut bot, 22, "/screenshot Mac").unwrap();
        let labels: Vec<String> = datas(&bot.take_keys()).into_iter().map(|b| b.0).collect();
        assert_eq!(
            labels,
            vec![
                "Screen 1 (1920x1080, primary, session 1)",
                "Screen 2 (1280x720, primary, session 2)",
                "Screen 3 (800x600, session 2)",
                "All screens of session 2",
            ]
        );
        assert_eq!(reply(&mut bot, 23, "/screenshot Mac all"), None);
        assert_eq!(
            bot.take_dials()[0].op,
            Op::ScreenshotOf(ShotPick {
                session: 4,
                monitor: None
            })
        );
    }

    #[test]
    fn an_agent_before_1_10_takes_the_primary_screen_and_the_bot_says_so() {
        let (mut bot, id) = old_agent();
        let two = vec![monitor(7, 1920, 1080, false), monitor(9, 2560, 1440, true)];
        screens(
            &mut bot,
            id,
            SCREENSHOT_AGENT_VERSION,
            &[(3, two)],
            u64::MAX - 800,
        );
        let r = reply(&mut bot, 20, "/screenshot Mac").unwrap();
        assert!(
            r.contains("primary screen") && r.contains("1.10.0") && r.contains("/update Mac"),
            "{r}"
        );
        assert_eq!(
            bot.take_dials()[0].op,
            Op::Screenshot,
            "the picture still comes"
        );
        for (n, cmd) in ["/screenshot Mac 2", "/screenshot Mac all"]
            .into_iter()
            .enumerate()
        {
            let r = reply(&mut bot, 21 + i64::try_from(n).unwrap(), cmd).unwrap();
            assert!(
                r.contains("only its primary screen") && r.contains("1.10.0"),
                "{r}"
            );
            assert!(bot.take_dials().is_empty(), "{cmd}");
        }
        // A button of a pick (from an older list) is refused the same way.
        bot.handle(&press(30, &format!("sc:{id}:3.7")), NOW + 11)
            .unwrap();
        assert!(bot.take_dials().is_empty());
        // No selector in the page either.
        assert!(bot.app_snapshot(NOW)["d"][0].get("sp").is_none());
        // One monitor on an older agent: no note.
        screens(
            &mut bot,
            id,
            SCREENSHOT_AGENT_VERSION,
            &[(3, vec![monitor(9, 2560, 1440, true)])],
            u64::MAX - 700,
        );
        assert_eq!(reply(&mut bot, 40, "/screenshot Mac"), None);
        assert_eq!(bot.take_dials()[0].op, Op::Screenshot);
    }

    #[test]
    fn the_page_gets_the_screens_and_sends_its_pick() {
        let (mut bot, id) = old_agent();
        let two = vec![monitor(7, 1920, 1080, false), monitor(9, 2560, 1440, true)];
        screens(
            &mut bot,
            id,
            crate::FEATURES_1_10_AGENT,
            &[(3, two)],
            u64::MAX - 800,
        );
        let snap = bot.app_snapshot(NOW);
        assert_eq!(
            snap["d"][0]["sp"],
            serde_json::json!([
                [3, 9, 2560, 1440, 1],
                [3, 7, 1920, 1080, 0],
                [3, null, 0, 0, 0]
            ])
        );
        let p = crate::AppAction::parse;
        let action = format!(r#"{{"v":2,"op":"screenshot","dev":"{id}","scr":"3.7"}}"#);
        let one = ShotPick {
            session: 3,
            monitor: Some(7),
        };
        assert_eq!(
            p(&action),
            Some(crate::AppAction::Screenshot(id, Some(one)))
        );
        assert_eq!(
            p(&format!(
                r#"{{"v":2,"op":"screenshot","dev":"{id}","scr":"3.a"}}"#
            )),
            Some(crate::AppAction::Screenshot(
                id,
                Some(ShotPick {
                    session: 3,
                    monitor: None
                })
            ))
        );
        for bad in [
            format!(r#"{{"v":2,"op":"screenshot","dev":"{id}","scr":"x"}}"#),
            format!(r#"{{"v":2,"op":"status","dev":"{id}","scr":"3.7"}}"#),
        ] {
            assert_eq!(p(&bad), None, "{bad}");
        }
        assert_eq!(bot.app_action(30, 111, &action, NOW + 12).unwrap(), None);
        assert_eq!(bot.take_dials()[0].op, Op::ScreenshotOf(one));
    }

    #[test]
    fn a_device_named_with_a_number_is_still_a_name() {
        let (mut bot, id) = old_agent();
        new_agent(&mut bot, id);
        bot.rename(id, "PC 2").unwrap();
        assert_eq!(reply(&mut bot, 20, "/screenshot PC 2"), None);
        assert_eq!(bot.take_dials()[0].op, Op::Screenshot);
    }
}
