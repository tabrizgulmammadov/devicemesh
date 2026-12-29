//! Installation files of the bot: the secret file, `config.toml` and the commands that
//! change them before or beside a run (`init`, `rebind-owner`, `rotate-controller-key`,
//! `set-mail-password`).

use crate::{Bot, Record, START_TOKEN_TTL_MS, live};
use devicemesh_protocol::{
    OwnerId, SigningKey, VerifyingKey, bytes_to_text, fingerprint, generate_signing_key,
    key_to_text, random_bytes, secret_key_from_text, secret_key_to_text,
};
use devicemesh_store::{Journal, Loaded, StoreError, load_json, save_secret_json, write_atomic};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Secret file content (ADR 0008). Never logged, never sent.
#[derive(Serialize, Deserialize)]
pub struct Secret {
    controller_key: String,
    /// The new controller key while a controller key change is open (ADR 0019).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_controller_key: Option<String>,
    pub bot_token: String,
    pub mail_password: String,
}

/// The keys, the token and the password are zeroed in memory when the value goes away (audit N2).
impl Drop for Secret {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.controller_key.zeroize();
        self.new_controller_key.zeroize();
        self.bot_token.zeroize();
        self.mail_password.zeroize();
    }
}

impl Secret {
    pub fn controller_key(&self) -> Result<SigningKey, BotError> {
        Ok(secret_key_from_text(&self.controller_key)?)
    }

    /// Every controller key this bot holds: one, or two during a key change (ADR 0019).
    /// Mail from an agent is sealed to one of them (ADR 0023).
    pub fn controller_keys(&self) -> Result<Vec<SigningKey>, BotError> {
        std::iter::once(&self.controller_key)
            .chain(&self.new_controller_key)
            .map(|t| Ok(secret_key_from_text(t)?))
            .collect()
    }

    /// The controller key whose public key is `public`. The journal says which key has which
    /// role, so a crash between the journal and this file cannot swap them (ADR 0019).
    pub fn signing_key_for(&self, public: &VerifyingKey) -> Result<Option<SigningKey>, BotError> {
        for text in std::iter::once(&self.controller_key).chain(&self.new_controller_key) {
            let key = secret_key_from_text(text)?;
            if key.verifying_key() == *public {
                return Ok(Some(key));
            }
        }
        Ok(None)
    }
}

/// `config.toml`. No secrets in this file.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub owner_id: OwnerId,
    /// Telegram username of the bot, without `@`. Only used to print the start link.
    pub bot_username: String,
    /// Owner mailbox that the bot reads.
    pub mail_address: String,
    /// IMAP server with implicit TLS, `host:port`.
    #[serde(default = "gmail_imap")]
    pub imap_server: String,
    /// HTTPS address of the Mini App page (ADR 0011). None: no keyboard button.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub miniapp_url: Option<String>,
    /// Live Mini App (ADR 0021): the loopback address of the page endpoint, for example
    /// `127.0.0.1:8787`. None: the page acts with `sendData` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_listen: Option<std::net::SocketAddr>,
    /// Live Mini App: the public Tailscale Funnel address of `api_listen`,
    /// `https://NAME.TAILNET.ts.net`. Set it together with `api_listen`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_url: Option<String>,
    /// Opt-in relay, the same URL as in each agent config (ADR 0003 point 4). None: relay off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<iroh::RelayUrl>,
    /// The relay on this host asks this loopback address which endpoints it may serve
    /// (ADR 0032), for example `127.0.0.1:8789`. None: no check runs here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_access_listen: Option<std::net::SocketAddr>,
    /// The bot updates itself when a newer release is out (ADR 0024, bot self-update). On by
    /// default; `false` leaves only `/updatebot` and the menu button.
    #[serde(default = "yes")]
    pub auto_update: bool,
    /// How many other Telegram accounts may set up their own DeviceMesh on this bot, each with
    /// its own mailbox, devices and controller key. 0: only the owner uses the bot.
    #[serde(default = "max_users")]
    pub max_users: u32,
}

fn max_users() -> u32 {
    20
}

fn gmail_imap() -> String {
    "imap.gmail.com:993".into()
}

fn yes() -> bool {
    true
}

/// Set the TLS crypto provider once for reqwest and IMAP (aws-lc-rs, ADR 0020). Err means one is set already.
#[derive(Debug)]
pub enum BotError {
    Protocol(devicemesh_protocol::Error),
    Store(StoreError),
    Usage(String),
}

impl std::fmt::Display for BotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BotError::Protocol(e) => write!(f, "{e}"),
            BotError::Store(e) => write!(f, "{e}"),
            BotError::Usage(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for BotError {}

impl From<devicemesh_protocol::Error> for BotError {
    fn from(e: devicemesh_protocol::Error) -> Self {
        BotError::Protocol(e)
    }
}

impl From<StoreError> for BotError {
    fn from(e: StoreError) -> Self {
        BotError::Store(e)
    }
}

/// Files of one bot installation.
pub struct Paths {
    pub dir: PathBuf,
}

impl Paths {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
    pub fn secret(&self) -> PathBuf {
        self.dir.join("secret")
    }
    pub fn config(&self) -> PathBuf {
        self.dir.join("config.toml")
    }
    pub fn journal(&self) -> PathBuf {
        self.dir.join("journal.jsonl")
    }
    pub fn state(&self) -> PathBuf {
        self.dir.join("state.json")
    }
    /// The setups of other Telegram accounts, one folder each, named by the Telegram user ID.
    pub fn tenants(&self) -> PathBuf {
        self.dir.join("tenants")
    }
    pub fn tenant(&self, user: i64) -> Paths {
        Paths::new(self.tenants().join(user.to_string()))
    }
}

/// The setups of other Telegram accounts on this host, by Telegram user ID.
pub fn tenants(paths: &Paths) -> Result<Vec<i64>, BotError> {
    let entries = match std::fs::read_dir(paths.tenants()) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(StoreError::Io(e).into()),
    };
    let mut users = Vec::new();
    for entry in entries {
        let entry = entry.map_err(StoreError::Io)?;
        let Some(user) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i64>().ok())
            .filter(|u| *u > 0)
        else {
            continue;
        };
        if paths.tenant(user).journal().exists() {
            users.push(user);
        }
    }
    users.sort_unstable();
    Ok(users)
}

/// One Telegram account's own setup on this host (see [`tenant_init`]).
pub struct TenantInput<'a> {
    pub user: i64,
    pub bot_username: &'a str,
    pub mail_address: &'a str,
    pub imap_server: &'a str,
    pub mail_password: String,
    pub now_ms: u64,
}

/// Set up DeviceMesh for another Telegram account on this host: its own owner ID, controller
/// key, journal and mailbox, in its own folder. Its devices trust only its controller key, so
/// they never take a command from the owner's setup or another account's. The account is bound
/// at once: it proved itself with the page's signed `initData`.
pub fn tenant_init(host: &Paths, input: TenantInput<'_>) -> Result<Paths, BotError> {
    if input.user <= 0 {
        return Err(BotError::Usage("not a Telegram user ID".into()));
    }
    check_mail_password(&input.mail_password)?;
    let paths = host.tenant(input.user);
    std::fs::create_dir_all(&paths.dir).map_err(StoreError::Io)?;
    let (mut journal, records) = Journal::open::<Record>(&paths.journal())?;
    if !records.is_empty() || !matches!(load_json::<Secret>(&paths.secret())?, Loaded::Missing) {
        return Err(BotError::Usage(
            "this Telegram account already has a setup on this bot".into(),
        ));
    }
    let key = generate_signing_key()?;
    let owner_id = OwnerId::new();
    save_secret_json(
        &paths.secret(),
        &Secret {
            controller_key: secret_key_to_text(&key),
            new_controller_key: None,
            bot_token: String::new(),
            mail_password: input.mail_password,
        },
    )?;
    let config = Config {
        owner_id,
        bot_username: input.bot_username.to_owned(),
        mail_address: input.mail_address.to_owned(),
        imap_server: input.imap_server.to_owned(),
        miniapp_url: None,
        api_listen: None,
        api_url: None,
        relay_url: None,
        relay_access_listen: None,
        auto_update: false,
        max_users: 0,
    };
    let toml = toml::to_string(&config).map_err(|e| BotError::Usage(e.to_string()))?;
    write_atomic(&paths.config(), toml.as_bytes())?;
    journal.append(&Record::Init {
        owner_id,
        controller_public_key: key_to_text(&key.verifying_key()),
    })?;
    journal.append(&Record::OwnerBound {
        telegram_user_id: input.user,
        at: input.now_ms,
    })?;
    Ok(paths)
}

/// Delete one account's setup on this host: its mailbox password, its controller key and its
/// devices. Those devices no longer take commands from anyone.
pub fn tenant_remove(host: &Paths, user: i64) -> Result<(), BotError> {
    let paths = host.tenant(user);
    match std::fs::remove_dir_all(&paths.dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StoreError::Io(e).into()),
    }
}

pub struct InitInput<'a> {
    pub bot_username: &'a str,
    pub mail_address: &'a str,
    pub bot_token: String,
    pub mail_password: String,
    pub now_ms: u64,
}

pub struct InitOutput {
    pub owner_id: OwnerId,
    pub fingerprint: String,
    pub start_link: String,
}

pub(crate) fn hash_token(token: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Bot usernames are 5 to 32 characters of `A-Za-z0-9_` and end in "bot".
fn check_username(name: &str) -> Result<&str, BotError> {
    let name = name.trim().trim_start_matches('@');
    let ok = (5..=32).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.to_ascii_lowercase().ends_with("bot");
    if ok {
        Ok(name)
    } else {
        Err(BotError::Usage(format!(
            "{name:?} is not a bot username; use the name BotFather gave, for example devicemesh_home_bot"
        )))
    }
}

/// A BotFather token is `<bot id>:<secret>`. A paste that failed in a hidden prompt leaves
/// a character or two; Telegram then answers every call with "Not Found".
fn check_bot_token(token: &str) -> Result<(), BotError> {
    let ok = token.split_once(':').is_some_and(|(id, rest)| {
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty()
    });
    if ok {
        Ok(())
    } else {
        Err(BotError::Usage(format!(
            "the bot token has {} characters and is not in the form <number>:<text> that BotFather gives; paste it again",
            token.chars().count()
        )))
    }
}

/// A Gmail app password has 16 letters; anything under 8 characters is a failed paste.
fn check_mail_password(password: &str) -> Result<(), BotError> {
    let n = password.chars().filter(|c| !c.is_whitespace()).count();
    if n >= 8 {
        Ok(())
    } else {
        Err(BotError::Usage(format!(
            "the mail password has {n} characters; a Gmail app password has 16, paste it again"
        )))
    }
}

fn new_start_link(journal: &mut Journal, username: &str, now_ms: u64) -> Result<String, BotError> {
    let token = bytes_to_text(&random_bytes::<32>()?);
    journal.append(&Record::StartToken {
        hash: hash_token(&token),
        expires_at: now_ms + START_TOKEN_TTL_MS,
    })?;
    Ok(format!("https://t.me/{username}?start={token}"))
}

/// `devicemesh-bot init`: create the owner identity and the controller key,
/// and return a one-time link that binds the owner's Telegram account (ADR 0004).
pub fn init(paths: &Paths, input: InitInput<'_>) -> Result<InitOutput, BotError> {
    let username = check_username(input.bot_username)?;
    check_bot_token(&input.bot_token)?;
    check_mail_password(&input.mail_password)?;
    std::fs::create_dir_all(&paths.dir).map_err(StoreError::Io)?;
    let (mut journal, records) = Journal::open::<Record>(&paths.journal())?;
    if !records.is_empty() || !matches!(load_json::<Secret>(&paths.secret())?, Loaded::Missing) {
        return Err(BotError::Usage(format!(
            "{} already holds a bot installation. Use `rebind-owner` to bind another \
             Telegram account, or remove that directory to start again.",
            paths.dir.display()
        )));
    }

    let key = generate_signing_key()?;
    let owner_id = OwnerId::new();
    save_secret_json(
        &paths.secret(),
        &Secret {
            controller_key: secret_key_to_text(&key),
            new_controller_key: None,
            bot_token: input.bot_token,
            mail_password: input.mail_password,
        },
    )?;
    let config = Config {
        owner_id,
        bot_username: username.to_owned(),
        mail_address: input.mail_address.to_owned(),
        imap_server: gmail_imap(),
        miniapp_url: None,
        api_listen: None,
        api_url: None,
        relay_url: None,
        relay_access_listen: None,
        auto_update: true,
        max_users: max_users(),
    };
    let toml = toml::to_string(&config).map_err(|e| BotError::Usage(e.to_string()))?;
    write_atomic(&paths.config(), toml.as_bytes())?;
    journal.append(&Record::Init {
        owner_id,
        controller_public_key: key_to_text(&key.verifying_key()),
    })?;
    Ok(InitOutput {
        owner_id,
        fingerprint: fingerprint(&key.verifying_key()),
        start_link: new_start_link(&mut journal, username, input.now_ms)?,
    })
}

/// `devicemesh-bot rebind-owner`: a new one-time link. The account that opens it
/// replaces the bound owner (ADR 0004, "Owner loses Telegram account").
pub fn rebind_owner(paths: &Paths, now_ms: u64) -> Result<String, BotError> {
    let (_, config) = load(paths)?;
    let (mut journal, records) = Journal::open::<Record>(&paths.journal())?;
    if !records.iter().any(|r| matches!(r, Record::Init { .. })) {
        return Err(BotError::Usage(
            "no bot identity; run `devicemesh-bot init` first".into(),
        ));
    }
    new_start_link(&mut journal, &config.bot_username, now_ms)
}

/// What `rotate-controller-key` did or found (ADR 0019).
pub struct ControllerChange {
    /// Fingerprint of the new controller key.
    pub fingerprint: String,
    /// True: this call started the change. False: it was open already.
    pub started: bool,
    /// Devices, by name, that still pin the old key.
    pub waiting: Vec<String>,
}

/// Put each controller key of the secret file in the role the journal gives it, and drop a key
/// the journal no longer names. A crash between the journal and the secret file leaves both keys.
fn tidy_secret(secret: &mut Secret, bot: &Bot) -> Result<bool, BotError> {
    let (current, new) = bot.controller_keys();
    let Some(current_key) = secret.signing_key_for(&current)? else {
        return Err(BotError::Usage(
            "the secret file does not hold the controller key of the journal; restore it from a backup"
                .into(),
        ));
    };
    let new_key = match new {
        Some(n) => secret.signing_key_for(&n)?.map(|k| secret_key_to_text(&k)),
        None => None,
    };
    let tidy = Secret {
        controller_key: secret_key_to_text(&current_key),
        new_controller_key: new_key,
        bot_token: secret.bot_token.clone(),
        mail_password: secret.mail_password.clone(),
    };
    let changed = tidy.controller_key != secret.controller_key
        || tidy.new_controller_key != secret.new_controller_key;
    *secret = tidy;
    Ok(changed)
}

/// `devicemesh-bot rotate-controller-key`: create a new controller key, or show the open change.
/// The new key goes into the secret file first, then the journal (ADR 0019).
pub fn rotate_controller_key(paths: &Paths, now_ms: u64) -> Result<ControllerChange, BotError> {
    let (mut secret, _) = load(paths)?;
    let mut bot = Bot::open(paths)?;
    // A key from a cut earlier call is used again: the journal does not name it yet.
    let (current, _) = bot.controller_keys();
    let cut = match &secret.new_controller_key {
        Some(text) => Some(secret_key_from_text(text)?).filter(|k| k.verifying_key() != current),
        None => None,
    };
    tidy_secret(&mut secret, &bot)?;
    let started = if let (_, Some(_)) = bot.controller_keys() {
        false
    } else {
        let key = match cut {
            Some(key) => key,
            None => generate_signing_key()?,
        };
        zeroize::Zeroize::zeroize(&mut secret.new_controller_key);
        secret.new_controller_key = Some(secret_key_to_text(&key));
        save_secret_json(&paths.secret(), &secret)?;
        bot.start_controller_change(&key.verifying_key(), now_ms)?;
        true
    };
    let (_, Some(new)) = bot.controller_keys() else {
        return Err(BotError::Usage("no controller key change is open".into()));
    };
    Ok(ControllerChange {
        fingerprint: fingerprint(&new),
        started,
        waiting: bot
            .on_old_controller_key()
            .into_iter()
            .map(|id| bot.name(id))
            .collect(),
    })
}

/// `devicemesh-bot rotate-controller-key --finish`: the new key becomes the controller key and
/// the old key leaves the secret file. Returns the devices, by name, that must pair again.
pub fn finish_controller_key(paths: &Paths, now_ms: u64) -> Result<Vec<String>, BotError> {
    let (mut secret, _) = load(paths)?;
    let mut bot = Bot::open(paths)?;
    tidy_secret(&mut secret, &bot)?;
    let stranded = bot.finish_controller_change(now_ms)?;
    tidy_secret(&mut secret, &bot)?;
    save_secret_json(&paths.secret(), &secret)?;
    Ok(stranded.into_iter().map(|id| bot.name(id)).collect())
}

/// The running bot ends a change once every device has the new key (ADR 0019).
pub fn finish_controller_key_in_run(
    paths: &Paths,
    bot: &mut Bot,
    now_ms: u64,
) -> Result<(), BotError> {
    let (mut secret, _) = load(paths)?;
    bot.finish_controller_change(now_ms)?;
    tidy_secret(&mut secret, bot)?;
    Ok(save_secret_json(&paths.secret(), &secret)?)
}

/// `/mailoff`: delete the mailbox app password from the secret file. `set-mail-password` puts one
/// back.
pub fn clear_mail_password(paths: &Paths) -> Result<(), BotError> {
    let (mut secret, _) = load(paths)?;
    zeroize::Zeroize::zeroize(&mut secret.mail_password);
    Ok(save_secret_json(&paths.secret(), &secret)?)
}

/// `devicemesh-bot set-mail-password`: replace the mailbox app password, for
/// example after a Google account password change revoked all app passwords.
pub fn set_mail_password(paths: &Paths, password: String) -> Result<(), BotError> {
    check_mail_password(&password)?;
    let (mut secret, _) = load(paths)?;
    zeroize::Zeroize::zeroize(&mut secret.mail_password);
    secret.mail_password = password;
    Ok(save_secret_json(&paths.secret(), &secret)?)
}

/// Read the secret and the config. Used by every command after `init`.
pub fn load(paths: &Paths) -> Result<(Secret, Config), BotError> {
    let secret = match load_json::<Secret>(&paths.secret())? {
        Loaded::Primary(s) | Loaded::Backup(s) => s,
        Loaded::Missing => {
            return Err(BotError::Usage(
                "no bot identity; run `devicemesh-bot init` first".into(),
            ));
        }
        // Never create a new controller key silently: every paired agent pins the old one.
        Loaded::Corrupt => {
            return Err(BotError::Usage(format!(
                "{} is damaged; restore it from a backup",
                paths.secret().display()
            )));
        }
    };
    secret.controller_key()?;
    let text = std::fs::read_to_string(paths.config()).map_err(StoreError::Io)?;
    let config: Config = toml::from_str(&text).map_err(|e| BotError::Usage(e.to_string()))?;
    if let Some(url) = &config.miniapp_url
        && (!url.starts_with("https://") || url.contains('#') || url.len() > 512)
    {
        return Err(BotError::Usage(format!(
            "miniapp_url in {} must be an https:// address without '#'",
            paths.config().display()
        )));
    }
    check_live(&config)
        .map_err(|e| BotError::Usage(format!("{e} in {}", paths.config().display())))?;
    Ok((secret, config))
}

/// The live Mini App settings go together (ADR 0021). The relay check listens on loopback
/// only (ADR 0032).
fn check_live(config: &Config) -> Result<(), String> {
    if config
        .relay_access_listen
        .is_some_and(|a| !a.ip().is_loopback())
    {
        return Err("relay_access_listen must be a loopback address such as 127.0.0.1:8789".into());
    }
    match (&config.api_listen, &config.api_url) {
        (None, None) => Ok(()),
        (Some(_), None) | (None, Some(_)) => Err("set api_listen and api_url together".into()),
        (Some(addr), Some(url)) => {
            if !addr.ip().is_loopback() {
                return Err("api_listen must be a loopback address such as 127.0.0.1:8787".into());
            }
            if !live::valid_api_url(url) {
                return Err(
                    "api_url must be a Tailscale Funnel address https://NAME.TAILNET.ts.net".into(),
                );
            }
            if config
                .miniapp_url
                .as_deref()
                .and_then(live::origin_of)
                .is_none()
            {
                return Err("the live Mini App needs miniapp_url".into());
            }
            Ok(())
        }
    }
}
