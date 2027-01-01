//! QR pairing ("join") on the bot side: the store of open joins that the live API and the main
//! loop share, the API answers, and the texts of the chat.
//!
//! The device posts a signed hello and gets a token; its QR opens `/start j{token}` in Telegram.
//! The main loop claims the join for the Telegram account that opened the link and shows that
//! account a 6-digit code. The device gets its settings only when the right code comes from the
//! hello's key, so a person who only saw the QR can never pair the device, and the device never
//! pairs with a stranger.

use crate::i18n::Lang;
use crate::registry::AuthState;
use crate::text::shown;
use crate::{Bot, BotError, mac_screen_note};
use devicemesh_protocol::{
    Addresses, DEFAULT_BOT_URL, DeviceId, JOIN_CLAIMED_MS, JOIN_DONE_KEEP_MS, JOIN_MAX_WRONG,
    JOIN_UNCLAIMED_MS, JoinConfig, JoinHello, JoinState, JoinTicket, JoinWait, PairRequest,
    PairingId, VerifyingKey, key_to_text, new_join_code, new_join_token,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Body limit of a join call: a hello is a few hundred bytes.
pub const MAX_JOIN_BODY: usize = 4096;
/// New joins per minute from all devices together.
pub const HELLOS_PER_MINUTE: u32 = 30;
/// Joins kept at the same time.
pub const MAX_OPEN_JOINS: usize = 200;
/// Unclaimed joins kept at the same time: the rest of [`MAX_OPEN_JOINS`] stays for joins that
/// an account opened or that a known device rejoins, so hellos alone never fill the store.
pub const MAX_UNCLAIMED_JOINS: usize = 150;
/// Unclaimed joins of one client ([`Client`]) at the same time, so one address cannot take the
/// room of the others. A person pairs a few computers of one office at once; a join leaves this
/// count as soon as an account opens its link.
pub const CLIENT_UNCLAIMED_JOINS: usize = 5;
/// Hello calls per minute from one client, refused ones too. An agent that gets 429 tries again
/// after 10 s or more, and an unscanned QR lives 2 minutes, so a real device sends a few.
pub const CLIENT_HELLOS_PER_MINUTE: u32 = 20;
/// Clients whose minute window the store keeps. Past this, a new client gets 429 until the
/// windows of the last minute end: many addresses at once are an attack, and the global limits
/// above hold anyway.
pub const MAX_CLIENT_WINDOWS: usize = 4096;
/// How long the API waits for the main loop to pair the device after the right code.
pub const APPROVE_WAIT: Duration = Duration::from_secs(10);
/// The API paths of join. The live endpoint serves them without `Origin` and `initData`.
pub const HELLO_PATH: &str = "/v1/join";
pub const WAIT_PATH: &str = "/v1/join/wait";

/// The refusal for an agent before 1.4.0: it needs mail settings, and the bot has no mail since
/// 1.5.0.
pub const UPDATE_AGENT: &str =
    "this bot no longer uses mail: update the agent on this device to 1.4.0 or newer";
/// The refusal when the bot has no relay: a device reports to the bot only through it.
pub const NEEDS_RELAY: &str = "this bot has no relay, so a device cannot reach it";
/// The refusal after too many wrong codes.
pub const TOO_MANY_WRONG: &str = "too many wrong codes; run devicemesh-pair again";
/// The refusal when the setup that claimed the join is gone.
pub const SETUP_REMOVED: &str = "setup removed";

/// The work that only the main loop can do, because it owns the setups.
#[derive(Debug)]
pub enum JoinCall {
    /// The right code came from the device (live.rs checked the signature and the code), or a
    /// device asks again for the settings of an earlier join. The join is `approving`.
    Code {
        token: String,
        reply: oneshot::Sender<JoinState>,
    },
}

/// Who opened the link of a join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Claim {
    /// A Telegram account without a setup: it sets one up first.
    Stranger(i64),
    /// The setup with this index; `user` is its Telegram account, `code` the code on its card.
    Tenant {
        tenant: usize,
        user: i64,
        code: String,
    },
    /// No link: the device was paired through join before and lost the answer (`tenant`).
    Rejoin { tenant: usize },
}

#[derive(Clone, Debug)]
enum Phase {
    Open,
    /// The main loop pairs the device now.
    Approving,
    /// Answered to every wait until `at` + [`JOIN_DONE_KEEP_MS`].
    Over {
        state: JoinState,
        at: u64,
    },
}

struct Join {
    hello: JoinHello,
    key: VerifyingKey,
    /// Who sent the hello; None for a caller that counts no client.
    client: Option<Client>,
    /// The bot's clock at the hello.
    at: u64,
    claim: Option<Claim>,
    /// Who opened the link, as the device shows it.
    by: Option<String>,
    wrong: u8,
    phase: Phase,
}

impl Join {
    fn expires_at(&self) -> u64 {
        match (&self.phase, &self.claim) {
            (Phase::Over { at, .. }, _) => at + JOIN_DONE_KEEP_MS,
            (_, Some(_)) => self.at + JOIN_CLAIMED_MS,
            (_, None) => self.at + JOIN_UNCLAIMED_MS,
        }
    }

    fn pending(&self) -> JoinState {
        JoinState::Pending {
            claimed: self.claim.is_some(),
            by: self.by.clone(),
        }
    }
}

/// Who sent a join call, as the live endpoint tells clients apart: an IPv4 address, or the /56
/// network of an IPv6 address (one home or office gets a /56 or a /64, so a single address would
/// be too cheap to change). See [`crate::live`] for where the address comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Client {
    V4([u8; 4]),
    V6([u8; 7]),
}

impl Client {
    pub fn of(ip: std::net::IpAddr) -> Self {
        match ip {
            std::net::IpAddr::V4(v4) => Self::V4(v4.octets()),
            std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => Self::V4(v4.octets()),
                None => {
                    let o = v6.octets();
                    Self::V6([o[0], o[1], o[2], o[3], o[4], o[5], o[6]])
                }
            },
        }
    }
}

/// A device key that a setup knows, for the hello check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownKey {
    pub tenant: usize,
    pub device_id: DeviceId,
    /// Approved through join: a hello with the same Device ID gets its settings again.
    pub rejoin: bool,
}

/// Why a hello got no ticket.
#[derive(Debug, PartialEq, Eq)]
pub enum HelloRefused {
    /// 400: the hello does not check out.
    Bad(String),
    /// 400: a setup knows this key, not from a join.
    Known,
    /// 429: too many joins.
    Busy,
    /// 429: too many joins or hellos from this client.
    ClientBusy,
}

/// What the API answers to a wait.
#[derive(Debug, PartialEq, Eq)]
pub enum WaitStep {
    Answer(JoinState),
    /// 404: no such join, or it expired.
    Unknown,
    /// 400: the wait does not check out.
    Bad(String),
    /// The right code (or a rejoin): the join is `approving`; ask the main loop.
    Approve,
}

/// What the main loop does with a `/start j…` link.
#[derive(Debug, PartialEq, Eq)]
pub enum Claimed {
    /// Show the code card (again, with the same code, for the same account).
    Card {
        code: String,
        alias: String,
        os: String,
    },
    /// The account has no setup: it sets one up, then gets the card.
    Setup,
    /// Another account opened the link first.
    Taken,
    /// No such join, it expired, or it is over.
    Gone,
}

/// A join as the Mini App shows it (no code: [`Claimed::Card`] has it).
#[derive(Debug, PartialEq, Eq)]
pub enum PageJoin {
    /// Paired.
    Done { alias: String },
    /// Refused for good; the reason is English.
    Refused(String),
    /// Another account opened it first.
    Taken,
    /// No such join, or it expired.
    Gone,
}

/// What the Mini App gets for the join of its `start_param`.
#[derive(Debug, PartialEq, Eq)]
pub enum PageStep {
    /// The code to type on the computer; `wrong` codes typed so far; the join ends at `ends`.
    Code {
        code: String,
        alias: String,
        os: String,
        wrong: u8,
        ends: u64,
    },
    /// The account has no setup: the page shows the setup form first.
    Setup,
    Shown(PageJoin),
}

impl PageStep {
    /// The page's `join` object. Never the settings of a done join: they are the device's.
    pub fn json(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Self::Code {
                code,
                alias,
                os,
                wrong,
                ends,
            } => json!({
                "st": "code", "code": code, "a": alias, "o": os,
                "wrong": wrong, "left": JOIN_MAX_WRONG.saturating_sub(*wrong), "end": ends,
            }),
            Self::Setup => json!({ "st": "setup" }),
            Self::Shown(PageJoin::Done { alias }) => json!({ "st": "done", "a": alias }),
            Self::Shown(PageJoin::Refused(why)) => json!({ "st": "refused", "why": shown(why) }),
            Self::Shown(PageJoin::Taken) => json!({ "st": "taken" }),
            Self::Shown(PageJoin::Gone) => json!({ "st": "gone" }),
        }
    }
}

/// The join of a Mini App opened from a QR (`start_param` `j{token}`), for Telegram account
/// `user` named `by`. `tenant`: its setup and, when that setup cannot take this device, why
/// ([`Bot::join_allowed`]). The page
/// claims the join as `/start j{token}` does, but the code goes to the page, not to the chat:
/// the API takes a code only in a wait signed by the hello's key, so the code alone pairs no
/// other device.
pub fn page_step(
    store: &mut JoinStore,
    token: &str,
    user: i64,
    tenant: Option<(usize, Option<&'static str>)>,
    by: &str,
    now_ms: u64,
) -> Result<PageStep, BotError> {
    if let Some(shown) = store.page(token, user, now_ms) {
        return Ok(PageStep::Shown(shown));
    }
    Ok(
        match store.claim(token, user, tenant.map(|t| t.0), by, now_ms)? {
            // A claim of a setup that is gone: as `/start` does.
            Claimed::Card { .. } if tenant.is_none() => PageStep::Shown(PageJoin::Gone),
            Claimed::Card { code, alias, os } => {
                if let Some((_, Some(why))) = tenant {
                    store.refuse(token, why, now_ms);
                    return Ok(PageStep::Shown(PageJoin::Refused(why.into())));
                }
                let (wrong, ends) = store.progress(token).unwrap_or((0, now_ms));
                PageStep::Code {
                    code,
                    alias,
                    os,
                    wrong,
                    ends,
                }
            }
            Claimed::Setup => PageStep::Setup,
            Claimed::Taken => PageStep::Shown(PageJoin::Taken),
            Claimed::Gone => PageStep::Shown(PageJoin::Gone),
        },
    )
}

/// What the main loop needs of one join.
#[derive(Clone, Debug)]
pub struct JoinView {
    pub hello: JoinHello,
    pub claim: Option<Claim>,
    pub by: Option<String>,
}

/// A fixed one-minute window on the bot's clock.
struct Window {
    start: u64,
    count: u32,
}

/// The joins of this bot run, in memory only: a restart forgets them, and the device starts
/// a new one when its wait gets 404.
pub struct JoinStore {
    bot_username: String,
    /// The bot's Main Mini App is its own page: tickets for new agents say so.
    app: bool,
    /// The bot has a relay ([`JoinStore::set_relay`], at start). True until then: the setup's
    /// own check ([`Bot::join_allowed`]) still refuses a join without one.
    relay: bool,
    joins: HashMap<String, Join>,
    known: HashMap<String, KnownKey>,
    window: Window,
    /// The hello window of each client that called in the last minute.
    clients: HashMap<Client, Window>,
}

pub type Joins = Arc<Mutex<JoinStore>>;

impl JoinStore {
    pub fn new(bot_username: &str) -> Self {
        Self {
            bot_username: bot_username.to_owned(),
            app: false,
            relay: true,
            joins: HashMap::new(),
            known: HashMap::new(),
            window: Window { start: 0, count: 0 },
            clients: HashMap::new(),
        }
    }

    pub fn shared(bot_username: &str) -> Joins {
        Arc::new(Mutex::new(Self::new(bot_username)))
    }

    /// Whether the bot's Main Mini App opens its own page (Telegram `getMe`, at start).
    pub fn set_app(&mut self, app: bool) {
        self.app = app;
    }

    /// Whether the bot has a relay (at start). Without one, every hello is refused with
    /// [`NEEDS_RELAY`], before a QR shows.
    pub fn set_relay(&mut self, relay: bool) {
        self.relay = relay;
    }

    /// The device keys of every setup, by key text. The main loop sets them each turn.
    pub fn set_known(&mut self, known: HashMap<String, KnownKey>) {
        self.known = known;
    }

    /// Joins kept now.
    pub fn len(&self) -> usize {
        self.joins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.joins.is_empty()
    }

    /// Drop the joins that expired.
    pub fn prune(&mut self, now_ms: u64) {
        self.joins.retain(|_, j| now_ms <= j.expires_at());
    }

    fn ticket(&self, token: &str, j: &Join) -> JoinTicket {
        JoinTicket {
            token: token.to_owned(),
            bot_username: self.bot_username.clone(),
            expires_at: j.expires_at(),
            // Agents before 1.1.11 refuse a field they do not know; a join needs MIN_AGENT.
            app: self.app
                && crate::updates::version_at_least(&j.hello.agent_version, crate::MIN_AGENT),
        }
    }

    /// A hello without a client: only the global limits apply. The live endpoint calls
    /// [`JoinStore::hello_from`].
    pub fn hello(&mut self, hello: JoinHello, now_ms: u64) -> Result<JoinTicket, HelloRefused> {
        self.hello_from(None, hello, now_ms)
    }

    /// Count one hello call of `client` in its minute window: false when the client is over
    /// [`CLIENT_HELLOS_PER_MINUTE`], or when [`MAX_CLIENT_WINDOWS`] other clients called.
    fn count_client(&mut self, client: Client, now_ms: u64) -> bool {
        self.clients
            .retain(|_, w| now_ms.saturating_sub(w.start) < 60_000);
        if !self.clients.contains_key(&client) && self.clients.len() >= MAX_CLIENT_WINDOWS {
            return false;
        }
        let w = self.clients.entry(client).or_insert(Window {
            start: now_ms,
            count: 0,
        });
        if w.count >= CLIENT_HELLOS_PER_MINUTE {
            return false;
        }
        w.count += 1;
        true
    }

    /// POST /v1/join from `client`. A key with a join gets that join again; a key that a setup
    /// knows gets a rejoin only if it was paired through join with the same Device ID. Each
    /// client may send [`CLIENT_HELLOS_PER_MINUTE`] hellos and keep [`CLIENT_UNCLAIMED_JOINS`]
    /// unclaimed joins; the global limits hold for all clients together.
    pub fn hello_from(
        &mut self,
        client: Option<Client>,
        hello: JoinHello,
        now_ms: u64,
    ) -> Result<JoinTicket, HelloRefused> {
        self.prune(now_ms);
        // Every call counts, a bad one too: checking a signature costs more than this.
        if let Some(c) = client
            && !self.count_client(c, now_ms)
        {
            return Err(HelloRefused::ClientBusy);
        }
        if !self.relay {
            return Err(HelloRefused::Bad(NEEDS_RELAY.into()));
        }
        let key = hello
            .verify(now_ms)
            .map_err(|e| HelloRefused::Bad(e.to_string()))?;
        // A refused join is over: running devicemesh-pair again starts a new one.
        self.joins.retain(|_, j| {
            j.hello.device_public_key != hello.device_public_key
                || !matches!(
                    j.phase,
                    Phase::Over {
                        state: JoinState::Refused { .. },
                        ..
                    }
                )
        });
        if let Some((token, j)) = self
            .joins
            .iter()
            .find(|(_, j)| j.hello.device_public_key == hello.device_public_key)
        {
            if j.hello.device_id != hello.device_id {
                return Err(HelloRefused::Known);
            }
            return Ok(self.ticket(token, j));
        }
        let claim = match self.known.get(&hello.device_public_key) {
            Some(k) if k.rejoin && k.device_id == hello.device_id => {
                Some(Claim::Rejoin { tenant: k.tenant })
            }
            Some(_) => return Err(HelloRefused::Known),
            None => None,
        };
        if now_ms.saturating_sub(self.window.start) >= 60_000 {
            self.window = Window {
                start: now_ms,
                count: 0,
            };
        }
        // Before the global window: joins that one client may not open use none of its room.
        if claim.is_none()
            && let Some(c) = client
            && self
                .joins
                .values()
                .filter(|j| j.claim.is_none() && j.client == Some(c))
                .count()
                >= CLIENT_UNCLAIMED_JOINS
        {
            return Err(HelloRefused::ClientBusy);
        }
        let unclaimed = self.joins.values().filter(|j| j.claim.is_none()).count();
        if self.window.count >= HELLOS_PER_MINUTE
            || self.joins.len() >= MAX_OPEN_JOINS
            || (claim.is_none() && unclaimed >= MAX_UNCLAIMED_JOINS)
        {
            return Err(HelloRefused::Busy);
        }
        self.window.count += 1;
        let token = new_join_token().map_err(|e| HelloRefused::Bad(e.to_string()))?;
        let j = Join {
            hello,
            key,
            client,
            at: now_ms,
            claim,
            by: None,
            wrong: 0,
            phase: Phase::Open,
        };
        let ticket = self.ticket(&token, &j);
        self.joins.insert(token, j);
        Ok(ticket)
    }

    /// POST /v1/join/wait.
    pub fn wait(&mut self, w: &JoinWait, now_ms: u64) -> WaitStep {
        self.prune(now_ms);
        let Some(j) = self.joins.get_mut(&w.token) else {
            return WaitStep::Unknown;
        };
        if let Err(e) = w.verify(&j.key, now_ms) {
            return WaitStep::Bad(e.to_string());
        }
        match &j.phase {
            Phase::Over { state, .. } => return WaitStep::Answer(state.clone()),
            Phase::Approving => return WaitStep::Answer(j.pending()),
            Phase::Open => {}
        }
        if matches!(j.claim, Some(Claim::Rejoin { .. })) {
            j.phase = Phase::Approving;
            return WaitStep::Approve;
        }
        let Some(typed) = &w.code else {
            return WaitStep::Answer(j.pending());
        };
        let right = matches!(&j.claim, Some(Claim::Tenant { code, .. })
            if crate::live::same_bytes(code.as_bytes(), typed.as_bytes()));
        if right {
            j.phase = Phase::Approving;
            return WaitStep::Approve;
        }
        j.wrong = j.wrong.saturating_add(1);
        if j.wrong >= JOIN_MAX_WRONG {
            let state = JoinState::Refused {
                reason: TOO_MANY_WRONG.into(),
            };
            j.phase = Phase::Over {
                state: state.clone(),
                at: now_ms,
            };
            return WaitStep::Answer(state);
        }
        WaitStep::Answer(JoinState::WrongCode {
            left: JOIN_MAX_WRONG - j.wrong,
        })
    }

    /// The main loop could not take the join: it waits for the next right code.
    pub fn reopen(&mut self, token: &str) {
        if let Some(j) = self.joins.get_mut(token)
            && matches!(j.phase, Phase::Approving)
        {
            j.phase = Phase::Open;
        }
    }

    /// What a wait answers now: `pending` while approving, else the end state.
    pub fn state(&self, token: &str) -> Option<JoinState> {
        let j = self.joins.get(token)?;
        Some(match &j.phase {
            Phase::Over { state, .. } => state.clone(),
            _ => j.pending(),
        })
    }

    pub fn view(&self, token: &str) -> Option<JoinView> {
        let j = self.joins.get(token)?;
        Some(JoinView {
            hello: j.hello.clone(),
            claim: j.claim.clone(),
            by: j.by.clone(),
        })
    }

    /// `/start j{token}` from Telegram account `user`, whose setup is `tenant` (None: no setup).
    /// The first account wins; the same account gets the same code again. A stranger's claim
    /// turns into a setup's claim once that account has a setup.
    pub fn claim(
        &mut self,
        token: &str,
        user: i64,
        tenant: Option<usize>,
        by: &str,
        now_ms: u64,
    ) -> Result<Claimed, BotError> {
        self.prune(now_ms);
        let Some(j) = self.joins.get_mut(token) else {
            return Ok(Claimed::Gone);
        };
        if !matches!(j.phase, Phase::Open | Phase::Approving) {
            return Ok(Claimed::Gone);
        }
        let card = |j: &Join, code: &str| Claimed::Card {
            code: code.to_owned(),
            alias: shown(&j.hello.alias),
            os: shown(&j.hello.os),
        };
        match (&j.claim, tenant) {
            (Some(Claim::Tenant { user: u, code, .. }), _) if *u == user => Ok(card(j, code)),
            (Some(Claim::Stranger(u)), None) if *u == user => Ok(Claimed::Setup),
            (None, None) => {
                j.claim = Some(Claim::Stranger(user));
                j.by = Some(by.to_owned());
                Ok(Claimed::Setup)
            }
            (None, Some(tenant)) => {
                let code = new_join_code()?;
                j.claim = Some(Claim::Tenant {
                    tenant,
                    user,
                    code: code.clone(),
                });
                j.by = Some(by.to_owned());
                Ok(card(j, &code))
            }
            (Some(Claim::Stranger(u)), Some(tenant)) if *u == user => {
                let code = new_join_code()?;
                j.claim = Some(Claim::Tenant {
                    tenant,
                    user,
                    code: code.clone(),
                });
                Ok(card(j, &code))
            }
            _ => Ok(Claimed::Taken),
        }
    }

    /// The join as the Mini App shows it to Telegram account `user`, without claiming it.
    /// None: the page claims it with [`JoinStore::claim`]. A join that another account
    /// claimed, or that ended, shows only to the account that claimed it.
    pub fn page(&mut self, token: &str, user: i64, now_ms: u64) -> Option<PageJoin> {
        self.prune(now_ms);
        let Some(j) = self.joins.get(token) else {
            return Some(PageJoin::Gone);
        };
        let mine = match &j.claim {
            Some(Claim::Tenant { user: u, .. } | Claim::Stranger(u)) => *u == user,
            Some(Claim::Rejoin { .. }) => false,
            None => return None,
        };
        if !mine {
            return Some(PageJoin::Taken);
        }
        Some(match &j.phase {
            Phase::Over {
                state: JoinState::Done { .. },
                ..
            } => PageJoin::Done {
                alias: shown(&j.hello.alias),
            },
            Phase::Over {
                state: JoinState::Refused { reason },
                ..
            } => PageJoin::Refused(reason.clone()),
            Phase::Over { .. } => PageJoin::Gone,
            Phase::Open | Phase::Approving => return None,
        })
    }

    /// Wrong codes typed so far, and when the join expires.
    pub fn progress(&self, token: &str) -> Option<(u8, u64)> {
        self.joins.get(token).map(|j| (j.wrong, j.expires_at()))
    }

    /// End a join: every later wait gets this state for [`JOIN_DONE_KEEP_MS`].
    pub fn finish(&mut self, token: &str, state: JoinState, now_ms: u64) {
        if let Some(j) = self.joins.get_mut(token) {
            j.phase = Phase::Over { state, at: now_ms };
        }
    }

    /// Refuse a join for good.
    pub fn refuse(&mut self, token: &str, reason: &str, now_ms: u64) {
        self.finish(
            token,
            JoinState::Refused {
                reason: reason.to_owned(),
            },
            now_ms,
        );
    }

    /// Is this join still kept?
    pub fn has(&self, token: &str) -> bool {
        self.joins.contains_key(token)
    }

    /// The setup `tenant` was deleted (`/leave`): its joins that are not over are refused.
    pub fn refuse_tenant(&mut self, tenant: usize, now_ms: u64) {
        for j in self.joins.values_mut() {
            let mine = matches!(j.claim, Some(Claim::Tenant { tenant: t, .. } | Claim::Rejoin { tenant: t }) if t == tenant);
            if mine && !matches!(j.phase, Phase::Over { .. }) {
                j.phase = Phase::Over {
                    state: JoinState::Refused {
                        reason: SETUP_REMOVED.into(),
                    },
                    at: now_ms,
                };
            }
        }
    }
}

fn error(text: &str) -> String {
    serde_json::json!({ "ok": false, "error": text }).to_string()
}

/// The store, also after a panic in another holder: every change it makes is whole.
pub fn lock(joins: &Joins) -> std::sync::MutexGuard<'_, JoinStore> {
    joins
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The refusal when one client has too many joins or hellos. The agent shows its own text for
/// any 429 and tries again later.
pub const CLIENT_BUSY: &str = "busy: too many pairings from this network";

/// Answer one join call of the live API from `client`: the HTTP status and a JSON body.
/// Nothing waits for the person; only a right code waits for the main loop, up to
/// [`APPROVE_WAIT`].
pub async fn answer(
    joins: &Joins,
    calls: &mpsc::Sender<JoinCall>,
    client: Client,
    path: &str,
    body: &[u8],
    now_ms: u64,
) -> (u16, String) {
    if path == HELLO_PATH {
        let Ok(hello) = serde_json::from_slice::<JoinHello>(body) else {
            return (400, error("bad request"));
        };
        return match lock(joins).hello_from(Some(client), hello, now_ms) {
            Ok(t) => (200, serde_json::to_string(&t).unwrap_or_default()),
            Err(HelloRefused::Bad(why)) => (400, error(&why)),
            Err(HelloRefused::Known) => (400, error("known device key")),
            Err(HelloRefused::Busy) => (429, error("busy")),
            Err(HelloRefused::ClientBusy) => (429, error(CLIENT_BUSY)),
        };
    }
    let Ok(w) = serde_json::from_slice::<JoinWait>(body) else {
        return (400, error("bad request"));
    };
    let state = |s: &JoinState| (200, serde_json::to_string(s).unwrap_or_default());
    let step = lock(joins).wait(&w, now_ms);
    match step {
        WaitStep::Answer(s) => state(&s),
        WaitStep::Unknown => (404, error("unknown token")),
        WaitStep::Bad(why) => (400, error(&why)),
        WaitStep::Approve => {
            let (reply, rx) = oneshot::channel();
            let call = JoinCall::Code {
                token: w.token.clone(),
                reply,
            };
            if calls.try_send(call).is_err() {
                lock(joins).reopen(&w.token);
            } else if let Ok(Ok(s)) = tokio::time::timeout(APPROVE_WAIT, rx).await {
                return state(&s);
            }
            // The main loop is busy: the next wait finds the join done, or approving.
            match lock(joins).state(&w.token) {
                Some(s) => state(&s),
                None => (404, error("unknown token")),
            }
        }
    }
}

/// A device paired through join: its settings, and the chat note.
pub struct Joined {
    pub device_id: DeviceId,
    pub config: JoinConfig,
    pub note: String,
}

/// The pair command for each OS, with `--bot` when this bot is not the default one.
#[derive(Debug, PartialEq, Eq)]
pub struct PairCommands {
    pub windows: String,
    pub unix: String,
}

pub fn pair_commands(api_url: &str) -> PairCommands {
    let own = DEFAULT_BOT_URL == Some(api_url);
    let windows = r#"powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1""#;
    PairCommands {
        windows: if own {
            windows.into()
        } else {
            format!("{windows} -Bot {api_url}")
        },
        unix: if own {
            "sudo devicemesh-pair".into()
        } else {
            format!("sudo devicemesh-pair --bot {api_url}")
        },
    }
}

/// The `jp` field of the Mini App snapshot: the pair command per OS.
pub fn snapshot_commands(api_url: &str) -> serde_json::Value {
    let c = pair_commands(api_url);
    serde_json::json!({ "windows": c.windows, "macos": c.unix, "linux": c.unix })
}

impl Bot {
    /// The controller key that a newly paired device gets: the new one while a change is open
    /// (ADR 0019).
    pub(crate) fn pairing_controller(&self) -> VerifyingKey {
        self.new_controller.unwrap_or(self.controller_key)
    }

    /// Whether this setup can take a joining agent of `agent_version`: the bot needs a relay,
    /// and the agent needs no mail settings (1.4.0 or newer).
    pub fn join_allowed(&self, agent_version: &str) -> Result<(), &'static str> {
        if self.relay_text().is_none() {
            return Err(NEEDS_RELAY);
        }
        if !crate::updates::version_at_least(agent_version, crate::MIN_AGENT) {
            return Err(UPDATE_AGENT);
        }
        Ok(())
    }

    /// The device's settings; the device has `controller`. The mail fields stay empty: agent
    /// 1.4.0 needs them in the answer.
    fn join_config(&self, device_id: DeviceId, controller: String) -> JoinConfig {
        JoinConfig {
            device_id,
            owner_id: self.owner_id,
            controller_key: controller,
            relay_url: self.relay_text().map(|r| r.as_str().to_owned()),
            mail_address: String::new(),
            smtp_server: String::new(),
            mail_password: String::new(),
        }
    }

    /// The right code of a join arrived: pair the device and approve it in one step, with the
    /// same steps as a pairing request (ADR 0004), and mark it as paired through join.
    /// `Ok(Err(why))`: refused, nothing changed.
    pub fn join_device(
        &mut self,
        hello: &JoinHello,
        now_ms: u64,
    ) -> Result<Result<Joined, String>, BotError> {
        // The device could not report: refuse before it is paired.
        if let Err(why) = self.join_allowed(&hello.agent_version) {
            return Ok(Err(why.into()));
        }
        let req = PairRequest {
            pairing_id: PairingId::new(),
            owner_id: self.owner_id,
            device_id: hello.device_id,
            device_public_key: hello.device_public_key.clone(),
            alias: hello.alias.clone(),
            os: hello.os.clone(),
            os_version: hello.os_version.clone(),
            agent_version: hello.agent_version.clone(),
            addresses: Addresses::default(),
            created_at: hello.created_at,
            mac: String::new(),
        };
        let controller = self.pairing_controller();
        if let Err(why) = self.take_device(&req, &controller, now_ms)? {
            return Ok(Err(why));
        }
        let id = req.device_id;
        self.state
            .registry
            .set_via_join(id)
            .map_err(BotError::Usage)?;
        if self.approve(id, now_ms)?.is_none() {
            return Ok(Err("the device is not pending".into()));
        }
        let config = self.join_config(id, key_to_text(&controller));
        let l = self.lang();
        let (alias, os) = (shown(&req.alias), shown(&req.os));
        let mac = if self.on_mac(id) {
            mac_screen_note(l)
        } else {
            ""
        };
        let note = t!(
            l,
            "Paired {alias} ({os}).{mac}",
            "{alias} ({os}) qoşuldu.{mac}",
            "{alias} ({os}) подключено.{mac}",
        );
        Ok(Ok(Joined {
            device_id: id,
            config,
            note,
        }))
    }

    /// The settings again for a device that was paired through join and lost the answer.
    pub fn rejoin_config(&self, hello: &JoinHello) -> Result<JoinConfig, String> {
        self.join_allowed(&hello.agent_version)?;
        let rec = self
            .state
            .registry
            .get(hello.device_id)
            .filter(|d| {
                d.auth == AuthState::Authorized
                    && d.via_join
                    && d.public_key == hello.device_public_key
            })
            .ok_or("known device key")?;
        let controller = rec
            .controller_key
            .clone()
            .unwrap_or_else(|| key_to_text(&self.controller_key));
        Ok(self.join_config(hello.device_id, controller))
    }

    /// Every device key of this setup, for the hello check of the live API: current keys,
    /// and replaced keys as known only.
    pub fn join_keys(&self, tenant: usize) -> Vec<(String, KnownKey)> {
        let mut out = Vec::new();
        for d in self.state.registry.devices() {
            out.push((
                d.public_key.clone(),
                KnownKey {
                    tenant,
                    device_id: d.device_id,
                    rejoin: d.via_join && d.auth == AuthState::Authorized,
                },
            ));
            if let Some(r) = &d.retired_key {
                out.push((
                    r.value.clone(),
                    KnownKey {
                        tenant,
                        device_id: d.device_id,
                        rejoin: false,
                    },
                ));
            }
        }
        out
    }
}

/// The card that a join link shows to the account that opened it. No buttons: the code is
/// typed on the computer.
pub fn card(alias: &str, os: &str, code: &str, l: Lang) -> String {
    let code = format!(
        "{} {}",
        &code[..3.min(code.len())],
        &code[3.min(code.len())..]
    );
    t!(
        l,
        "Pair this device?\n{alias} ({os})\nCode: {code}\n\nType this code on the computer that \
         is showing the QR right now. Never send it to anyone.",
        "Bu cihaz qoşulsun?\n{alias} ({os})\nKod: {code}\n\nBu kodu yalnız hazırda QR kodu \
         göstərən kompüterdə daxil edin. Onu heç kimə göndərməyin.",
        "Подключить это устройство?\n{alias} ({os})\nКод: {code}\n\nВведите этот код на \
         компьютере, который сейчас показывает QR. Никому его не отправляйте.",
    )
}

pub fn taken(l: Lang) -> &'static str {
    ts!(
        l,
        "This link was already opened in another chat.",
        "Bu keçid artıq başqa söhbətdə açılıb.",
        "Эта ссылка уже открыта в другом чате.",
    )
}

pub fn gone(l: Lang) -> &'static str {
    ts!(
        l,
        "This pairing link no longer works. Scan the new QR code that the device shows; if it shows none, run devicemesh-pair on it again.",
        "Bu qoşma keçidi artıq işləmir. Cihazın göstərdiyi yeni QR kodu skan edin; yeni kod \
            görünmürsə, cihazda devicemesh-pair əmrini yenidən işlədin.",
        "Эта ссылка подключения больше не работает. Отсканируйте новый QR-код, который показывает \
         устройство; если его нет, снова запустите на нём devicemesh-pair.",
    )
}

pub fn not_set_up(l: Lang) -> &'static str {
    ts!(
        l,
        "This bot is not set up yet.",
        "Bu bot hələ quraşdırılmayıb.",
        "Этот бот ещё не настроен.",
    )
}

/// The chat line for a join refused by [`Bot::join_allowed`]. `guest`: another account's setup,
/// which cannot change the host's config.
pub fn not_joinable(why: &str, guest: bool, l: Lang) -> &'static str {
    if why == NEEDS_RELAY {
        return if guest {
            crate::cannot_pair_here(l)
        } else {
            crate::pairing_gap_text(crate::PairingGap::NoRelay, l)
        };
    }
    ts!(
        l,
        "This bot no longer uses mail, so this device needs agent 1.4.0 or newer to pair. \
         Install the newest DeviceMesh on it, then scan the QR code again.",
        "Bu bot artıq poçtdan istifadə etmir, ona görə bu cihazı qoşmaq üçün agent 1.4.0 və ya \
         daha yeni versiya lazımdır. Cihaza DeviceMesh-in ən yeni versiyasını quraşdırın, sonra QR \
         kodu yenidən skan edin.",
        "Этот бот больше не использует почту, поэтому устройству нужен агент 1.4.0 или новее. \
         Установите на него новейший DeviceMesh и снова отсканируйте QR-код.",
    )
}

/// A note before the setup welcome: the card comes once the setup is done.
pub fn set_up_first(l: Lang) -> &'static str {
    ts!(
        l,
        "To pair this device, first set up your own DeviceMesh. The code for the device comes \
         here right after.",
        "Bu cihazı qoşmaq üçün əvvəlcə öz DeviceMesh-inizi quraşdırın. Bundan dərhal sonra cihaz \
         üçün kod bura gələcək.",
        "Чтобы подключить это устройство, сначала настройте свой DeviceMesh. Код для \
         устройства придёт сюда сразу после этого.",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use devicemesh_protocol::{SigningKey, generate_signing_key};

    const T0: u64 = 1_800_000_000_000;

    fn hello_of(key: &SigningKey, id: DeviceId, at: u64) -> JoinHello {
        JoinHello::sign(key, id, "OFFICE-PC", "windows", "11", "1.2.0", at).unwrap()
    }

    fn new_hello(at: u64) -> (SigningKey, JoinHello) {
        let key = generate_signing_key().unwrap();
        let h = hello_of(&key, DeviceId::new(), at);
        (key, h)
    }

    fn wait(key: &SigningKey, token: &str, code: Option<&str>, at: u64) -> JoinWait {
        JoinWait::sign(key, token, code, at).unwrap()
    }

    fn code_of(c: &Claimed) -> String {
        match c {
            Claimed::Card { code, .. } => code.clone(),
            other => panic!("no card: {other:?}"),
        }
    }

    #[test]
    fn the_first_account_claims_and_the_same_one_gets_the_same_code() {
        let mut s = JoinStore::new("dm_bot");
        let (_, h) = new_hello(T0);
        let t = s.hello(h, T0).unwrap();
        assert_eq!(t.bot_username, "dm_bot");
        assert_eq!(t.expires_at, T0 + JOIN_UNCLAIMED_MS);
        let first = s.claim(&t.token, 111, Some(0), "Tabriz", T0).unwrap();
        let code = code_of(&first);
        assert_eq!(code.len(), 6);
        assert_eq!(
            first,
            Claimed::Card {
                code: code.clone(),
                alias: "OFFICE-PC".into(),
                os: "windows".into()
            }
        );
        assert_eq!(
            code_of(&s.claim(&t.token, 111, Some(0), "Tabriz", T0 + 1).unwrap()),
            code
        );
        assert_eq!(
            s.claim(&t.token, 222, Some(1), "Other", T0 + 2).unwrap(),
            Claimed::Taken
        );
        assert_eq!(
            s.claim(&t.token, 333, None, "Stranger", T0 + 2).unwrap(),
            Claimed::Taken
        );
        assert_eq!(
            s.claim("x".repeat(22).as_str(), 111, Some(0), "T", T0)
                .unwrap(),
            Claimed::Gone
        );
    }

    #[test]
    fn a_stranger_claim_waits_for_the_setup_and_survives_it() {
        let mut s = JoinStore::new("dm_bot");
        let (key, h) = new_hello(T0);
        let t = s.hello(h, T0).unwrap();
        assert_eq!(
            s.claim(&t.token, 444, None, "New", T0).unwrap(),
            Claimed::Setup
        );
        assert_eq!(
            s.claim(&t.token, 444, None, "New", T0 + 1).unwrap(),
            Claimed::Setup
        );
        // The device shows who opened it while the setup runs.
        assert_eq!(
            s.wait(&wait(&key, &t.token, None, T0), T0 + 2),
            WaitStep::Answer(JoinState::Pending {
                claimed: true,
                by: Some("New".into())
            })
        );
        assert_eq!(
            s.claim(&t.token, 555, Some(1), "Other", T0 + 3).unwrap(),
            Claimed::Taken
        );
        // The setup takes 20 minutes: a claimed join lives 30.
        let later = T0 + 20 * 60 * 1000;
        let code = code_of(&s.claim(&t.token, 444, Some(3), "New", later).unwrap());
        assert_eq!(
            s.view(&t.token).unwrap().claim,
            Some(Claim::Tenant {
                tenant: 3,
                user: 444,
                code: code.clone()
            })
        );
        assert_eq!(
            s.wait(&wait(&key, &t.token, Some(&code), later), later),
            WaitStep::Approve
        );
    }

    #[test]
    fn joins_expire_by_their_phase() {
        let mut s = JoinStore::new("dm_bot");
        let (_, h1) = new_hello(T0);
        let unclaimed = s.hello(h1, T0).unwrap().token;
        let (_, h2) = new_hello(T0);
        let claimed = s.hello(h2, T0).unwrap().token;
        s.claim(&claimed, 111, Some(0), "T", T0).unwrap();
        let (_, h3) = new_hello(T0);
        let done = s.hello(h3, T0).unwrap().token;
        s.claim(&done, 112, Some(0), "T", T0).unwrap();
        let end = T0 + 25 * 60 * 1000;
        s.refuse(&done, "x", end);

        s.prune(T0 + JOIN_UNCLAIMED_MS);
        assert_eq!(s.len(), 3);
        s.prune(T0 + JOIN_UNCLAIMED_MS + 1);
        assert!(s.view(&unclaimed).is_none());
        assert!(s.view(&claimed).is_some());
        s.prune(T0 + JOIN_CLAIMED_MS + 1);
        assert!(s.view(&claimed).is_none());
        // Over: kept 10 minutes after its end, past the 30 minutes.
        assert!(s.view(&done).is_some());
        s.prune(end + JOIN_DONE_KEEP_MS + 1);
        assert!(s.is_empty());
    }

    #[test]
    fn wrong_codes_count_and_the_fifth_refuses() {
        let mut s = JoinStore::new("dm_bot");
        let (key, h) = new_hello(T0);
        let t = s.hello(h, T0).unwrap().token;
        let code = code_of(&s.claim(&t, 111, Some(0), "T", T0).unwrap());
        let wrong = if code == "000000" { "111111" } else { "000000" };
        for left in (1..JOIN_MAX_WRONG).rev() {
            assert_eq!(
                s.wait(&wait(&key, &t, Some(wrong), T0), T0),
                WaitStep::Answer(JoinState::WrongCode { left })
            );
        }
        let refused = WaitStep::Answer(JoinState::Refused {
            reason: TOO_MANY_WRONG.into(),
        });
        assert_eq!(s.wait(&wait(&key, &t, Some(wrong), T0), T0), refused);
        // Refused for good, the right code too.
        assert_eq!(s.wait(&wait(&key, &t, Some(&code), T0), T0), refused);
        assert_eq!(s.claim(&t, 111, Some(0), "T", T0).unwrap(), Claimed::Gone);
        // Running devicemesh-pair again with the same key starts a new join.
        let h = s.view(&t).unwrap().hello;
        let again = s.hello(h, T0 + 1).unwrap().token;
        assert_ne!(again, t);
        assert!(!s.has(&t));
    }

    #[test]
    fn the_ticket_names_the_app_only_for_new_agents_of_a_bot_with_its_page() {
        let mut s = JoinStore::new("dm_bot");
        let new_agent = |at| {
            let key = generate_signing_key().unwrap();
            JoinHello::sign(
                &key,
                DeviceId::new(),
                "MAC",
                "macos",
                "15",
                crate::MIN_AGENT,
                at,
            )
            .unwrap()
        };
        assert!(!s.hello(new_agent(T0), T0).unwrap().app, "no Main Mini App");
        s.set_app(true);
        let h = new_agent(T0);
        let t = s.hello(h.clone(), T0).unwrap();
        assert!(t.app);
        // The same hello again gets the same ticket, flag included.
        assert!(s.hello(h, T0 + 1).unwrap().app);
        let key = generate_signing_key().unwrap();
        let h110 =
            JoinHello::sign(&key, DeviceId::new(), "PC", "windows", "11", "1.3.9", T0).unwrap();
        assert!(!s.hello(h110, T0).unwrap().app);
    }

    #[test]
    fn the_page_claims_shows_the_code_then_done_and_only_to_its_account() {
        let mut s = JoinStore::new("dm_bot");
        let (key, h) = new_hello(T0);
        let id = h.device_id;
        let t = s.hello(h, T0).unwrap().token;
        let step = page_step(&mut s, &t, 111, Some((0, None)), "Tabriz", T0).unwrap();
        let PageStep::Code {
            code, wrong, ends, ..
        } = &step
        else {
            panic!("{step:?}")
        };
        assert_eq!((code.len(), *wrong, *ends), (6, 0, T0 + JOIN_CLAIMED_MS));
        let page = step.json();
        assert_eq!(page["st"], "code");
        assert_eq!(page["a"], "OFFICE-PC");
        assert_eq!(page["left"], JOIN_MAX_WRONG);
        // Asked again: the same code. Another account: taken, no code.
        let again = page_step(&mut s, &t, 111, Some((0, None)), "Tabriz", T0 + 1).unwrap();
        assert!(matches!(&again, PageStep::Code { code: c, .. } if c == code));
        assert_eq!(
            page_step(&mut s, &t, 222, Some((1, None)), "Other", T0 + 1).unwrap(),
            PageStep::Shown(PageJoin::Taken)
        );
        // A wrong code shows.
        s.wait(&wait(&key, &t, Some("000000"), T0 + 2), T0 + 2);
        let wrong = page_step(&mut s, &t, 111, Some((0, None)), "Tabriz", T0 + 3).unwrap();
        assert!(matches!(wrong, PageStep::Code { wrong: 1, .. }) || code == "000000");
        let done = JoinState::Done {
            config: JoinConfig {
                device_id: id,
                owner_id: devicemesh_protocol::OwnerId::new(),
                controller_key: "k".into(),
                relay_url: None,
                mail_address: "a@gmail.com".into(),
                smtp_server: "smtp.gmail.com:465".into(),
                mail_password: "secret-password".into(),
            },
            owner_name: "Tabriz".into(),
        };
        s.finish(&t, done, T0 + 5);
        let step = page_step(&mut s, &t, 111, None, "Tabriz", T0 + 6).unwrap();
        assert_eq!(
            step,
            PageStep::Shown(PageJoin::Done {
                alias: "OFFICE-PC".into()
            })
        );
        // The page never gets the settings of the device.
        assert!(!step.json().to_string().contains("secret-password"));
        assert_eq!(
            page_step(&mut s, &t, 222, None, "Other", T0 + 6).unwrap(),
            PageStep::Shown(PageJoin::Taken)
        );
        assert_eq!(
            page_step(&mut s, "x".repeat(22).as_str(), 111, None, "T", T0).unwrap(),
            PageStep::Shown(PageJoin::Gone)
        );
    }

    #[test]
    fn the_page_sets_up_a_stranger_first_and_refuses_a_join_the_setup_cannot_take() {
        let mut s = JoinStore::new("dm_bot");
        let t = s.hello(new_hello(T0).1, T0).unwrap().token;
        assert_eq!(
            page_step(&mut s, &t, 333, None, "New", T0).unwrap(),
            PageStep::Setup
        );
        assert_eq!(
            page_step(&mut s, &t, 333, None, "New", T0 + 1).unwrap(),
            PageStep::Setup
        );
        // After the setup: the code.
        assert!(matches!(
            page_step(&mut s, &t, 333, Some((2, None)), "New", T0 + 2).unwrap(),
            PageStep::Code { .. }
        ));
        let t2 = s.hello(new_hello(T0).1, T0).unwrap().token;
        assert_eq!(
            page_step(
                &mut s,
                &t2,
                111,
                Some((0, Some(UPDATE_AGENT))),
                "Tabriz",
                T0
            )
            .unwrap(),
            PageStep::Shown(PageJoin::Refused(UPDATE_AGENT.into()))
        );
        assert_eq!(
            page_step(
                &mut s,
                &t2,
                111,
                Some((0, Some(UPDATE_AGENT))),
                "Tabriz",
                T0 + 1
            )
            .unwrap(),
            PageStep::Shown(PageJoin::Refused(UPDATE_AGENT.into()))
        );
    }

    #[test]
    fn the_right_code_approves_once_and_a_lost_answer_gets_done_again() {
        let mut s = JoinStore::new("dm_bot");
        let (key, h) = new_hello(T0);
        let id = h.device_id;
        let t = s.hello(h, T0).unwrap().token;
        let code = code_of(&s.claim(&t, 111, Some(0), "Tabriz", T0).unwrap());
        let spaced = format!("{} {}", &code[..3], &code[3..]);
        assert_eq!(
            s.wait(&wait(&key, &t, Some(&spaced), T0), T0),
            WaitStep::Approve
        );
        // While the main loop works: pending, claimed.
        assert_eq!(
            s.wait(&wait(&key, &t, Some(&code), T0), T0),
            WaitStep::Answer(JoinState::Pending {
                claimed: true,
                by: Some("Tabriz".into())
            })
        );
        let done = JoinState::Done {
            config: JoinConfig {
                device_id: id,
                owner_id: devicemesh_protocol::OwnerId::new(),
                controller_key: "k".into(),
                relay_url: None,
                mail_address: "a@gmail.com".into(),
                smtp_server: "smtp.gmail.com:465".into(),
                mail_password: "p".into(),
            },
            owner_name: "Tabriz".into(),
        };
        s.finish(&t, done.clone(), T0 + 5);
        for at in [T0 + 6, T0 + JOIN_DONE_KEEP_MS] {
            assert_eq!(
                s.wait(&wait(&key, &t, None, at), at),
                WaitStep::Answer(done.clone())
            );
        }
        assert_eq!(
            s.wait(
                &wait(&key, &t, None, T0 + JOIN_DONE_KEEP_MS + 10),
                T0 + JOIN_DONE_KEEP_MS + 10
            ),
            WaitStep::Unknown
        );
    }

    #[test]
    fn only_the_hello_key_may_wait() {
        let mut s = JoinStore::new("dm_bot");
        let (_, h) = new_hello(T0);
        let t = s.hello(h, T0).unwrap().token;
        let other = generate_signing_key().unwrap();
        assert!(matches!(
            s.wait(&wait(&other, &t, None, T0), T0),
            WaitStep::Bad(_)
        ));
        let unknown = new_join_token().unwrap();
        assert_eq!(
            s.wait(&wait(&other, &unknown, None, T0), T0),
            WaitStep::Unknown
        );
    }

    #[test]
    fn a_key_with_a_join_gets_it_again_and_known_keys_are_sorted() {
        let mut s = JoinStore::new("dm_bot");
        let (key, h) = new_hello(T0);
        let id = h.device_id;
        let first = s.hello(h.clone(), T0).unwrap();
        // The same key and Device ID: the same join, nothing new.
        assert_eq!(s.hello(h.clone(), T0 + 1).unwrap().token, first.token);
        assert_eq!(s.len(), 1);
        // The same key with another Device ID: refused.
        let other_id = hello_of(&key, DeviceId::new(), T0);
        assert_eq!(s.hello(other_id, T0), Err(HelloRefused::Known));

        // Keys that setups know.
        let joined = generate_signing_key().unwrap();
        let joined_id = DeviceId::new();
        let coded = generate_signing_key().unwrap();
        let mut known = HashMap::new();
        known.insert(
            key_to_text(&joined.verifying_key()),
            KnownKey {
                tenant: 2,
                device_id: joined_id,
                rejoin: true,
            },
        );
        known.insert(
            key_to_text(&coded.verifying_key()),
            KnownKey {
                tenant: 0,
                device_id: DeviceId::new(),
                rejoin: false,
            },
        );
        s.set_known(known);
        assert_eq!(
            s.hello(hello_of(&coded, DeviceId::new(), T0), T0),
            Err(HelloRefused::Known)
        );
        // A joined key with another Device ID is not that device.
        assert_eq!(
            s.hello(hello_of(&joined, DeviceId::new(), T0), T0),
            Err(HelloRefused::Known)
        );
        let again = s.hello(hello_of(&joined, joined_id, T0), T0).unwrap();
        assert_eq!(
            s.view(&again.token).unwrap().claim,
            Some(Claim::Rejoin { tenant: 2 })
        );
        // Its wait goes to the main loop at once, without a code; no link claims it.
        assert_eq!(
            s.wait(&wait(&joined, &again.token, None, T0), T0),
            WaitStep::Approve
        );
        assert_eq!(
            s.claim(&again.token, 111, Some(0), "T", T0).unwrap(),
            Claimed::Taken
        );
        assert_eq!(s.view(&first.token).unwrap().hello.device_id, id);
    }

    #[test]
    fn hellos_are_limited_per_minute_and_in_number() {
        let mut s = JoinStore::new("dm_bot");
        for _ in 0..HELLOS_PER_MINUTE {
            s.hello(new_hello(T0).1, T0).unwrap();
        }
        assert_eq!(s.hello(new_hello(T0).1, T0), Err(HelloRefused::Busy));
        // Without the minute window (reset here by hand), unclaimed joins stop at their own
        // limit, below the number of open joins.
        let hello_now = |s: &mut JoinStore, h: JoinHello| {
            s.window.count = 0;
            s.hello(h, T0)
        };
        while s.len() < MAX_UNCLAIMED_JOINS {
            hello_now(&mut s, new_hello(T0).1).unwrap();
        }
        assert_eq!(hello_now(&mut s, new_hello(T0).1), Err(HelloRefused::Busy));
        // The last slots stay for claimed joins: a known device that rejoins gets one, and each
        // join that an account opens makes room for one more unclaimed join.
        let rejoin = |s: &mut JoinStore| {
            let (key, h) = new_hello(T0);
            s.set_known(HashMap::from([(
                key_to_text(&key.verifying_key()),
                KnownKey {
                    tenant: 0,
                    device_id: h.device_id,
                    rejoin: true,
                },
            )]));
            h
        };
        let h = rejoin(&mut s);
        hello_now(&mut s, h).unwrap();
        while s.len() < MAX_OPEN_JOINS {
            let open = s
                .joins
                .iter()
                .find(|(_, j)| j.claim.is_none())
                .map(|(t, _)| t.clone())
                .unwrap();
            s.claim(&open, 111, Some(0), "T", T0).unwrap();
            hello_now(&mut s, new_hello(T0).1).unwrap();
        }
        let unclaimed = s.joins.values().filter(|j| j.claim.is_none()).count();
        assert_eq!(unclaimed, MAX_UNCLAIMED_JOINS);
        // A full store takes no join at all.
        let h = rejoin(&mut s);
        assert_eq!(hello_now(&mut s, h), Err(HelloRefused::Busy));
    }

    #[test]
    fn a_bad_or_old_hello_is_refused() {
        let mut s = JoinStore::new("dm_bot");
        let (_, mut h) = new_hello(T0);
        h.alias = "changed".into();
        assert!(matches!(s.hello(h, T0), Err(HelloRefused::Bad(_))));
        let (_, h) = new_hello(T0);
        assert!(matches!(
            s.hello(h, T0 + 11 * 60 * 1000),
            Err(HelloRefused::Bad(_))
        ));
    }

    #[test]
    fn leaving_refuses_the_open_joins_of_that_setup() {
        let mut s = JoinStore::new("dm_bot");
        let (key, h) = new_hello(T0);
        let t = s.hello(h, T0).unwrap().token;
        s.claim(&t, 222, Some(4), "Guest", T0).unwrap();
        let (_, h2) = new_hello(T0);
        let other = s.hello(h2, T0).unwrap().token;
        s.claim(&other, 111, Some(0), "Owner", T0).unwrap();
        s.refuse_tenant(4, T0 + 1);
        assert_eq!(
            s.wait(&wait(&key, &t, None, T0 + 2), T0 + 2),
            WaitStep::Answer(JoinState::Refused {
                reason: SETUP_REMOVED.into()
            })
        );
        assert!(matches!(
            s.state(&other),
            Some(JoinState::Pending { claimed: true, .. })
        ));
    }

    #[test]
    fn pair_commands_name_the_bot_unless_it_is_the_default() {
        let c = pair_commands("https://home.tail1.ts.net");
        assert_eq!(
            c.unix,
            "sudo devicemesh-pair --bot https://home.tail1.ts.net"
        );
        assert_eq!(
            c.windows,
            r#"powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1" -Bot https://home.tail1.ts.net"#
        );
        if let Some(url) = DEFAULT_BOT_URL {
            assert_eq!(pair_commands(url).unix, "sudo devicemesh-pair");
        }
        let j = snapshot_commands("https://home.tail1.ts.net");
        assert_eq!(j["macos"], j["linux"]);
        assert_eq!(j["windows"], c.windows.as_str());
    }

    #[test]
    fn the_card_spaces_the_code() {
        let c = card("PC", "windows", "482913", Lang::En);
        assert!(c.contains("Code: 482 913"), "{c}");
        assert!(c.contains("Never send it to anyone."), "{c}");
        assert!(card("PC", "windows", "482913", Lang::Az).contains("482 913"));
    }

    const LAN: Client = Client::V4([203, 0, 113, 7]);

    #[test]
    fn a_client_is_an_ipv4_address_or_an_ipv6_slash_56() {
        let ip = |s: &str| Client::of(s.parse().unwrap());
        assert_eq!(ip("203.0.113.7"), LAN);
        assert_ne!(ip("203.0.113.8"), LAN);
        assert_eq!(ip("::ffff:203.0.113.7"), LAN);
        // One /56: the same client, whatever the last 72 bits.
        assert_eq!(ip("2001:db8:1:2300::1"), ip("2001:db8:1:23ff:ffff::9"));
        assert_ne!(ip("2001:db8:1:2300::1"), ip("2001:db8:1:2400::1"));
    }

    #[test]
    fn one_client_keeps_a_few_unclaimed_joins_and_leaves_room_for_others() {
        let mut s = JoinStore::new("dm_bot");
        let other = Client::V4([198, 51, 100, 1]);
        let mut tokens = Vec::new();
        for _ in 0..CLIENT_UNCLAIMED_JOINS {
            tokens.push(s.hello_from(Some(LAN), new_hello(T0).1, T0).unwrap().token);
        }
        assert_eq!(
            s.hello_from(Some(LAN), new_hello(T0).1, T0),
            Err(HelloRefused::ClientBusy)
        );
        // The refusal used none of the global window: another address still gets its QR.
        assert_eq!(s.window.count, CLIENT_UNCLAIMED_JOINS as u32);
        s.hello_from(Some(other), new_hello(T0).1, T0).unwrap();
        // The same device asking again gets its own join back, not a new one.
        let h = new_hello(T0).1;
        let mut s2 = JoinStore::new("dm_bot");
        let first = s2.hello_from(Some(LAN), h.clone(), T0).unwrap();
        assert_eq!(s2.hello_from(Some(LAN), h, T0).unwrap().token, first.token);
        assert_eq!(s2.len(), 1);
        // A join that an account opens leaves the count, so the next computer gets a QR.
        s.claim(&tokens[0], 111, Some(0), "T", T0).unwrap();
        s.hello_from(Some(LAN), new_hello(T0).1, T0).unwrap();
        assert_eq!(
            s.hello_from(Some(LAN), new_hello(T0).1, T0),
            Err(HelloRefused::ClientBusy)
        );
        // A rejoin of a known device is no unclaimed join.
        let (key, h) = new_hello(T0);
        s.set_known(HashMap::from([(
            key_to_text(&key.verifying_key()),
            KnownKey {
                tenant: 0,
                device_id: h.device_id,
                rejoin: true,
            },
        )]));
        s.hello_from(Some(LAN), h, T0).unwrap();
        // The unclaimed joins expire after 2 minutes, and the client may open new ones.
        let later = T0 + JOIN_UNCLAIMED_MS + 1;
        s.hello_from(Some(LAN), new_hello(later).1, later).unwrap();
    }

    #[test]
    fn one_client_sends_a_limited_number_of_hellos_a_minute() {
        let mut s = JoinStore::new("dm_bot");
        // Bad hellos count too: each costs a signature check.
        let (_, mut bad) = new_hello(T0);
        bad.alias = "changed".into();
        for _ in 0..CLIENT_HELLOS_PER_MINUTE {
            assert!(matches!(
                s.hello_from(Some(LAN), bad.clone(), T0),
                Err(HelloRefused::Bad(_))
            ));
        }
        assert_eq!(
            s.hello_from(Some(LAN), new_hello(T0).1, T0),
            Err(HelloRefused::ClientBusy)
        );
        s.hello_from(Some(Client::V4([198, 51, 100, 1])), new_hello(T0).1, T0)
            .unwrap();
        // The next minute the client may call again.
        let next = T0 + 60_000;
        s.hello_from(Some(LAN), new_hello(next).1, next).unwrap();
    }

    #[test]
    fn the_client_windows_are_bounded() {
        let mut s = JoinStore::new("dm_bot");
        for n in 0..MAX_CLIENT_WINDOWS {
            let c = Client::V6([
                0x20,
                0x01,
                0x0d,
                0xb8,
                (n >> 16) as u8,
                (n >> 8) as u8,
                n as u8,
            ]);
            assert!(s.count_client(c, T0));
        }
        assert!(!s.count_client(LAN, T0));
        // A client that called already still counts in its own window.
        assert!(s.count_client(Client::V6([0x20, 0x01, 0x0d, 0xb8, 0, 0, 0]), T0));
        // A minute later the old windows are gone.
        assert!(s.count_client(LAN, T0 + 60_000));
        assert_eq!(s.clients.len(), 1);
    }

    #[tokio::test]
    async fn the_api_sends_the_right_code_to_the_main_loop() {
        let joins = JoinStore::shared("dm_bot");
        let (tx, mut rx) = mpsc::channel(4);
        let key = generate_signing_key().unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let h = hello_of(&key, DeviceId::new(), now);
        let body = serde_json::to_vec(&h).unwrap();
        let (status, t) = answer(&joins, &tx, LAN, HELLO_PATH, &body, now).await;
        assert_eq!(status, 200, "{t}");
        let t: JoinTicket = serde_json::from_str(&t).unwrap();
        let code = code_of(
            &lock(&joins)
                .claim(&t.token, 111, Some(0), "Tabriz", now)
                .unwrap(),
        );
        // The main loop answers done.
        tokio::spawn(async move {
            if let Some(JoinCall::Code { reply, .. }) = rx.recv().await {
                let _ = reply.send(JoinState::Refused {
                    reason: "test".into(),
                });
            }
        });
        let w = serde_json::to_vec(&wait(&key, &t.token, Some(&code), now)).unwrap();
        let (status, body) = answer(&joins, &tx, LAN, WAIT_PATH, &w, now).await;
        assert_eq!(status, 200);
        assert_eq!(body, r#"{"state":"refused","reason":"test"}"#);
        let (status, body) = answer(&joins, &tx, LAN, WAIT_PATH, b"{}", now).await;
        assert_eq!((status, body.contains("bad request")), (400, true));
        let unknown = serde_json::to_vec(&wait(&key, &"A".repeat(22), None, now)).unwrap();
        let (status, body) = answer(&joins, &tx, LAN, WAIT_PATH, &unknown, now).await;
        assert_eq!(status, 404);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({ "ok": false, "error": "unknown token" })
        );
    }
}
