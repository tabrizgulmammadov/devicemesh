//! Helpers that several of the bot's integration tests use. Each test binary uses only some.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use devicemesh_bot::Keys;
use devicemesh_bot::telegram::Update;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

/// The owner's Telegram user ID in these tests, which is also its private chat ID.
pub const OWNER: i64 = 111;

/// A folder under the temp dir that does not exist yet: `dm-NAME-PROCESS-N`.
pub fn temp_dir(name: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dm-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A text message from the owner in the private chat.
pub fn msg(id: i64, text: &str) -> Update {
    serde_json::from_value(serde_json::json!({
        "update_id": id,
        "message": {
            "message_id": 1,
            "from": { "id": OWNER },
            "chat": { "id": OWNER, "type": "private" },
            "text": text
        }
    }))
    .unwrap()
}

/// The inline buttons of a reply, as `(label, callback data)`.
pub fn buttons(keys: &Keys) -> Vec<(String, String)> {
    match keys {
        Keys::Inline(rows) => rows.iter().flatten().cloned().collect(),
        other => panic!("not inline: {other:?}"),
    }
}

/// The callback data of the button with this label.
pub fn data_of(keys: &Keys, label: &str) -> String {
    buttons(keys)
        .into_iter()
        .find(|(l, _)| l == label)
        .unwrap_or_else(|| panic!("no {label} in {keys:?}"))
        .1
}

/// What `/pair` gave before 1.5.0, for tests that build a pairing request: the bot's owner ID,
/// the key a new device pins now and the bot's relay. No code is open in the bot.
pub fn code_of(bot: &devicemesh_bot::Bot) -> devicemesh_protocol::PairingCode {
    devicemesh_protocol::PairingCode {
        pairing_id: devicemesh_protocol::PairingId::new(),
        secret: [7; 32],
        owner_id: bot.owner_id,
        controller_key: bot.pairing_key_for_tests(),
        expires_at: u64::MAX,
        relay_url: bot.relay_text(),
    }
}

/// Add the device of a signed pairing request as pending, as QR pairing does
/// (`Bot::pair_for_tests`). `Ok(Ok(""))`: added; no chat text since 1.5.0.
pub fn accept(
    bot: &mut devicemesh_bot::Bot,
    env: &devicemesh_protocol::Envelope,
    now_ms: u64,
) -> Result<Result<String, String>, devicemesh_bot::BotError> {
    let signer = env.claimed_signer().unwrap();
    let req: devicemesh_protocol::PairRequest =
        env.open(devicemesh_protocol::Kind::Pair, &signer).unwrap();
    Ok(bot.pair_for_tests(&req, now_ms)?.map(|_| String::new()))
}
