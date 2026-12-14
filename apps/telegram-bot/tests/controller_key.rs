//! Controller key change in the bot (ADR 0019): start, per-device switch, finish, replay.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use devicemesh_bot::telegram::Update;
use devicemesh_bot::*;
use devicemesh_protocol::*;
use std::sync::atomic::{AtomicU32, Ordering};

const NOW: u64 = 1_800_000_000_000;
const OWNER: i64 = 111;

struct T {
    paths: Paths,
    bot: Bot,
    n: i64,
}

impl T {
    /// An installed bot with a bound owner and no device.
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dm-ctlkey-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::new(dir);
        let out = init(
            &paths,
            InitInput {
                bot_username: "devicemesh_test_bot",
                mail_address: "owner@example.com",
                bot_token: "123:token".into(),
                mail_password: "app-password".into(),
                now_ms: NOW,
            },
        )
        .unwrap();
        let token = out.start_link.rsplit_once("?start=").unwrap().1.to_owned();
        let bot = Bot::open(&paths).unwrap();
        let mut t = Self { paths, bot, n: 0 };
        t.say(&format!("/start {token}"));
        t
    }

    fn reopen(&mut self) {
        self.bot = Bot::open(&self.paths).unwrap();
    }

    fn say(&mut self, text: &str) -> Option<String> {
        self.n += 1;
        let u: Update = serde_json::from_value(serde_json::json!({
            "update_id": self.n,
            "message": {
                "message_id": 1,
                "from": { "id": OWNER },
                "chat": { "id": OWNER, "type": "private" },
                "text": text,
            }
        }))
        .unwrap();
        self.bot.handle(&u, NOW).unwrap().map(|r| r.1)
    }

    /// Pair and approve one device. Returns its ID and the controller key its code carried.
    fn pair(&mut self, alias: &str) -> (DeviceId, VerifyingKey) {
        let reply = self.say("/pair").unwrap();
        let word = reply.split_whitespace().find(|w| w.starts_with("dm1-"));
        let code = PairingCode::decode(word.unwrap()).unwrap();
        let key = generate_signing_key().unwrap();
        let id = DeviceId::new();
        let req = PairRequest {
            pairing_id: code.pairing_id,
            owner_id: code.owner_id,
            device_id: id,
            device_public_key: key_to_text(&key.verifying_key()),
            alias: alias.into(),
            os: "linux".into(),
            os_version: String::new(),
            agent_version: "0.1.0".into(),
            addresses: Addresses {
                local: vec![std::net::Ipv4Addr::LOCALHOST.into()],
                port: Some(47100),
                ..Addresses::default()
            },
            created_at: NOW,
            mac: pair_mac(&code, id, &key.verifying_key()),
        };
        let env = Envelope::seal(Kind::Pair, &req, &key).unwrap();
        self.bot.accept_pair(&env, NOW + 1).unwrap().unwrap();
        self.say(&format!("/approve {id}"));
        (id, code.controller_key)
    }

    fn status(&mut self, alias: &str) -> Dial {
        assert!(self.say(&format!("/status {alias}")).is_none());
        let mut dials = self.bot.take_dials();
        assert_eq!(dials.len(), 1);
        dials.remove(0)
    }

    fn secret_holds(&self, key: &VerifyingKey) -> bool {
        load(&self.paths)
            .unwrap()
            .0
            .signing_key_for(key)
            .unwrap()
            .is_some()
    }

    /// No file in the bot folder holds the private key `text` (audit M1).
    fn no_file_holds(&self, text: &str) -> bool {
        std::fs::read_dir(&self.paths.dir).unwrap().all(|f| {
            let p = f.unwrap().path();
            !p.is_file() || !String::from_utf8_lossy(&std::fs::read(&p).unwrap()).contains(text)
        })
    }
}

#[test]
fn a_change_moves_each_device_at_its_dial_and_ends_itself_when_all_have_the_new_key() {
    let mut t = T::new();
    let (office, first) = t.pair("OFFICE-PC");
    let (old, none) = t.bot.controller_keys();
    assert_eq!((first, none), (old, None));
    let old_private = secret_key_to_text(&load(&t.paths).unwrap().0.controller_key().unwrap());
    // No change open: a dial uses the one key and switches nothing.
    let d = t.status("office-pc");
    assert_eq!((d.controller, d.switch_to), (old, None));

    let out = rotate_controller_key(&t.paths, NOW).unwrap();
    assert!(out.started);
    assert_eq!(out.waiting, vec!["OFFICE-PC".to_owned()]);
    t.reopen();
    let (current, Some(new)) = t.bot.controller_keys() else {
        panic!("no change open")
    };
    assert_eq!(current, old);
    assert_eq!(out.fingerprint, fingerprint(&new));
    assert!(t.secret_holds(&old) && t.secret_holds(&new));
    // A second call shows the open change and makes no third key.
    let again = rotate_controller_key(&t.paths, NOW).unwrap();
    assert!(!again.started);
    assert_eq!(again.fingerprint, out.fingerprint);

    // A device paired now gets the new key at once.
    let (laptop, carried) = t.pair("LAPTOP");
    assert_eq!(carried, new);
    let d = t.status("laptop");
    assert_eq!((d.controller, d.switch_to), (new, None));

    // OFFICE-PC dials with the old key and moves first.
    let d = t.status("office-pc");
    assert_eq!((d.controller, d.switch_to), (old, Some(new)));
    // A failed move is told once and changes nothing.
    let fail = || Err(dial::DialError::NoResult("connection lost".into()));
    let note = t.bot.controller_switched(office, fail(), NOW).unwrap();
    assert!(
        note.unwrap()
            .starts_with("OFFICE-PC did not take the new controller key")
    );
    assert_eq!(
        t.bot.controller_switched(office, fail(), NOW).unwrap(),
        None
    );
    assert!(!t.bot.controller_change_complete());
    assert_eq!(t.bot.on_old_controller_key(), vec![office]);

    assert_eq!(
        t.bot.controller_switched(office, Ok(()), NOW).unwrap(),
        None
    );
    assert!(t.bot.controller_change_complete());
    let d = t.status("office-pc");
    assert_eq!((d.controller, d.switch_to), (new, None));
    finish_controller_key_in_run(&t.paths, &mut t.bot, NOW).unwrap();
    assert_eq!(t.bot.controller_keys(), (new, None));
    assert!(t.secret_holds(&new) && !t.secret_holds(&old));
    assert!(
        t.no_file_holds(&old_private),
        "the old controller key stays on disk"
    );

    // After a restart: one key, both devices on it, new codes carry it.
    t.reopen();
    assert_eq!(t.bot.controller_keys(), (new, None));
    for alias in ["office-pc", "laptop"] {
        let d = t.status(alias);
        assert_eq!((d.controller, d.switch_to), (new, None));
    }
    let (_, carried) = t.pair("DESK");
    assert_eq!(carried, new);
    let _ = laptop;
}

#[test]
fn a_revoked_device_does_not_hold_the_change_open_and_the_journal_keeps_the_keys() {
    let mut t = T::new();
    let (office, _) = t.pair("OFFICE-PC");
    let (gone, _) = t.pair("OLD-PC");
    rotate_controller_key(&t.paths, NOW).unwrap();
    t.reopen();
    let (_, Some(new)) = t.bot.controller_keys() else {
        panic!("no change open")
    };
    t.bot.controller_switched(office, Ok(()), NOW).unwrap();
    assert!(!t.bot.controller_change_complete());
    let r = t.say(&format!("/revoke {gone}")).unwrap();
    assert!(r.starts_with("Revoked OLD-PC"), "{r}");
    assert!(t.bot.controller_change_complete());
    assert!(
        rotate_controller_key(&t.paths, NOW)
            .unwrap()
            .waiting
            .is_empty()
    );

    // `--finish` from the command line strands nobody.
    assert!(finish_controller_key(&t.paths, NOW).unwrap().is_empty());
    t.reopen();
    assert_eq!(t.bot.controller_keys(), (new, None));

    // Both state files lost: the journal rebuilds the controller key of each device.
    std::fs::remove_file(t.paths.state()).unwrap();
    let _ = std::fs::remove_file(t.paths.state().with_extension("json.bak"));
    t.reopen();
    let d = t.status("office-pc");
    assert_eq!((d.controller, d.switch_to), (new, None));
}

#[test]
fn a_device_that_never_moved_is_stranded_by_finish_and_keeps_the_old_key_in_the_registry() {
    let mut t = T::new();
    let (_, _) = t.pair("OFFICE-PC");
    let (old, _) = t.bot.controller_keys();
    rotate_controller_key(&t.paths, NOW).unwrap();
    t.reopen();
    let out = rotate_controller_key(&t.paths, NOW).unwrap();
    assert_eq!(out.waiting, vec!["OFFICE-PC".to_owned()]);
    let stranded = finish_controller_key(&t.paths, NOW).unwrap();
    assert_eq!(stranded, vec!["OFFICE-PC".to_owned()]);
    t.reopen();
    // The bot dials it with the old key, which it no longer holds: the caller reports it.
    let d = t.status("office-pc");
    assert_eq!((d.controller, d.switch_to), (old, None));
    assert!(!t.secret_holds(&old));
    assert!(
        rotate_controller_key(&t.paths, NOW).unwrap().started,
        "a new change can start after the last one finished"
    );
}

#[test]
fn a_new_key_cut_before_the_journal_is_used_again() {
    let mut t = T::new();
    t.pair("OFFICE-PC");
    // Simulate a crash after the secret file got the new key: put a key there by hand.
    let path = t.paths.secret();
    let mut v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let cut = generate_signing_key().unwrap();
    v["new_controller_key"] = secret_key_to_text(&cut).into();
    std::fs::write(&path, v.to_string()).unwrap();
    let out = rotate_controller_key(&t.paths, NOW).unwrap();
    assert!(out.started);
    assert_eq!(out.fingerprint, fingerprint(&cut.verifying_key()));
}
