//! Encrypted backup of the bot installation, to keep the controller key safe or move
//! the bot to another host (ADR 0022).
//!
//! File: a 46-byte header, then AES-256-GCM over a JSON body with the installation
//! files. The key comes from the passphrase with Argon2id; the header is the AAD,
//! so a changed cost or salt fails the tag check.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

use crate::{BotError, Paths};
use devicemesh_store::{StoreError, write_atomic};

const MAGIC: &[u8; 6] = b"DMBK1\n";
const HEADER: usize = 6 + 4 + 4 + 4 + 16 + 12;
/// The shortest passphrase the bot accepts.
pub const MIN_PASSPHRASE: usize = 12;

/// Argon2id cost. The default is RFC 9106's second recommended option with one lane:
/// 64 MiB, 3 passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

impl Cost {
    pub const DEFAULT: Cost = Cost {
        m_kib: 64 * 1024,
        t: 3,
        p: 1,
    };

    /// A file asks for its own cost: refuse one that would take too much memory or time.
    fn sane(self) -> bool {
        (8..=1024 * 1024).contains(&self.m_kib)
            && (1..=10).contains(&self.t)
            && (1..=8).contains(&self.p)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum BackupError {
    ShortPassphrase,
    NotABackup,
    /// Wrong passphrase, or the file was changed.
    Decrypt,
    Random,
    Kdf,
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ShortPassphrase => write!(
                f,
                "the backup passphrase must have at least {MIN_PASSPHRASE} characters"
            ),
            Self::NotABackup => f.write_str("this file is not a DeviceMesh bot backup"),
            Self::Decrypt => f.write_str("wrong passphrase, or the backup file is damaged"),
            Self::Random => f.write_str("the OS random source failed"),
            Self::Kdf => f.write_str("the key derivation failed"),
        }
    }
}

/// The installation files by name. Each is UTF-8 text.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub v: u32,
    pub files: BTreeMap<String, String>,
}

/// The key is zeroed when the caller drops it (audit N2).
fn key(
    passphrase: &str,
    salt: &[u8],
    cost: Cost,
) -> Result<zeroize::Zeroizing<[u8; 32]>, BackupError> {
    let params =
        argon2::Params::new(cost.m_kib, cost.t, cost.p, Some(32)).map_err(|_| BackupError::Kdf)?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = zeroize::Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(passphrase.as_bytes(), salt, out.as_mut_slice())
        .map_err(|_| BackupError::Kdf)?;
    Ok(out)
}

/// Encrypt `bundle` with a key from `passphrase`.
pub fn seal(bundle: &Bundle, passphrase: &str, cost: Cost) -> Result<Vec<u8>, BackupError> {
    if passphrase.chars().count() < MIN_PASSPHRASE {
        return Err(BackupError::ShortPassphrase);
    }
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut salt).map_err(|_| BackupError::Random)?;
    getrandom::fill(&mut nonce).map_err(|_| BackupError::Random)?;
    let mut out = Vec::with_capacity(HEADER + 256);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&cost.m_kib.to_be_bytes());
    out.extend_from_slice(&cost.t.to_be_bytes());
    out.extend_from_slice(&cost.p.to_be_bytes());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    let k = key(passphrase, &salt, cost)?;
    let cipher = Aes256Gcm::new_from_slice(k.as_slice()).map_err(|_| BackupError::Kdf)?;
    // The bundle holds the secret file: its plain bytes are zeroed after encryption.
    let body =
        zeroize::Zeroizing::new(serde_json::to_vec(bundle).map_err(|_| BackupError::NotABackup)?);
    let sealed = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &body,
                aad: &out,
            },
        )
        .map_err(|_| BackupError::Decrypt)?;
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Decrypt a backup file.
pub fn open(file: &[u8], passphrase: &str) -> Result<Bundle, BackupError> {
    let (header, sealed) = file
        .split_at_checked(HEADER)
        .ok_or(BackupError::NotABackup)?;
    if !header.starts_with(MAGIC) {
        return Err(BackupError::NotABackup);
    }
    let word = |at: usize| {
        let mut b = [0u8; 4];
        b.copy_from_slice(&header[at..at + 4]);
        u32::from_be_bytes(b)
    };
    let cost = Cost {
        m_kib: word(6),
        t: word(10),
        p: word(14),
    };
    if !cost.sane() {
        return Err(BackupError::NotABackup);
    }
    let (salt, nonce) = (&header[18..34], &header[34..46]);
    let k = key(passphrase, salt, cost)?;
    let cipher = Aes256Gcm::new_from_slice(k.as_slice()).map_err(|_| BackupError::Kdf)?;
    let body = cipher
        .decrypt(
            &Nonce::try_from(nonce).map_err(|_| BackupError::NotABackup)?,
            Payload {
                msg: sealed,
                aad: header,
            },
        )
        .map_err(|_| BackupError::Decrypt)?;
    let body = zeroize::Zeroizing::new(body);
    let bundle: Bundle = serde_json::from_slice(&body).map_err(|_| BackupError::NotABackup)?;
    if bundle.v != 1 {
        return Err(BackupError::NotABackup);
    }
    Ok(bundle)
}

impl From<BackupError> for BotError {
    fn from(e: BackupError) -> Self {
        BotError::Usage(e.to_string())
    }
}

/// The files a backup carries: the installation files and their `.bak` copies. The rotated
/// journals (`.1`, `.2`) are only an audit trail and stay behind.
const FILES: [&str; 8] = [
    "config.toml",
    "config.toml.bak",
    "secret",
    "secret.bak",
    "journal.jsonl",
    "journal.jsonl.bak",
    "state.json",
    "state.json.bak",
];

fn read(path: &Path) -> Result<Option<String>, BotError> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| BotError::Usage(format!("{} is not text", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(StoreError::Io(e).into()),
    }
}

/// Encrypt the installation in `paths` into a backup file's bytes.
pub fn create(paths: &Paths, passphrase: &str, cost: Cost) -> Result<Vec<u8>, BotError> {
    let mut files = BTreeMap::new();
    for name in FILES {
        if let Some(text) = read(&paths.dir.join(name))? {
            files.insert(name.to_owned(), text);
        }
    }
    // The setups of other Telegram accounts: losing one's controller key strands its devices.
    for user in crate::tenants(paths)? {
        for name in FILES {
            if let Some(text) = read(&paths.tenant(user).dir.join(name))? {
                files.insert(format!("tenants/{user}/{name}"), text);
            }
        }
    }
    if !files.contains_key("secret") && !files.contains_key("secret.bak") {
        return Err(BotError::Usage(format!(
            "no bot installation in {}: run `init` first",
            paths.dir.display()
        )));
    }
    Ok(seal(&Bundle { v: 1, files }, passphrase, cost)?)
}

/// An installation file, or one of another account's setup: `tenants/<user ID>/<file>`.
fn known_file(name: &str) -> bool {
    if FILES.contains(&name) {
        return true;
    }
    let mut parts = name.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("tenants"), Some(user), Some(file), None)
            if user.parse::<i64>().is_ok_and(|u| u > 0)
                && user.bytes().all(|b| b.is_ascii_digit())
                && FILES.contains(&file)
    )
}

/// Write the installation in backup `file` into `paths`, which must not hold one.
/// Returns the number of files written.
pub fn restore(paths: &Paths, file: &[u8], passphrase: &str) -> Result<usize, BotError> {
    for name in ["secret", "secret.bak", "journal.jsonl"] {
        if paths.dir.join(name).exists() {
            return Err(BotError::Usage(format!(
                "{} already holds a bot installation; restore into an empty folder",
                paths.dir.display()
            )));
        }
    }
    let bundle = open(file, passphrase)?;
    if bundle.files.keys().any(|k| !known_file(k)) {
        return Err(BackupError::NotABackup.into());
    }
    std::fs::create_dir_all(&paths.dir).map_err(StoreError::Io)?;
    for (name, text) in &bundle.files {
        let path = paths.dir.join(name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(StoreError::Io)?;
        }
        write_atomic(&path, text.as_bytes())?;
    }
    Ok(bundle.files.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_holds_only_installation_files_and_those_of_other_setups() {
        assert!(known_file("secret") && known_file("tenants/42/journal.jsonl"));
        for name in [
            "tenants/42/x",
            "tenants/-1/secret",
            "tenants/+1/secret",
            "tenants/../secret",
            "tenants/42/a/secret",
            "../secret",
            "tenants/42",
        ] {
            assert!(!known_file(name), "{name}");
        }
    }

    const FAST: Cost = Cost {
        m_kib: 64,
        t: 1,
        p: 1,
    };

    fn bundle() -> Bundle {
        Bundle {
            v: 1,
            files: BTreeMap::from([("secret".into(), "{\"k\":1}".into())]),
        }
    }

    #[test]
    fn a_sealed_bundle_opens_with_its_passphrase_only() {
        let file = seal(&bundle(), "correct horse battery", FAST).unwrap_or_default();
        assert_eq!(open(&file, "correct horse battery"), Ok(bundle()));
        assert_eq!(
            open(&file, "wrong horse battery"),
            Err(BackupError::Decrypt)
        );
    }

    #[test]
    fn a_changed_header_or_body_fails_the_tag() {
        let file = seal(&bundle(), "correct horse battery", FAST).unwrap_or_default();
        let mut salt = file.clone();
        salt[20] ^= 1;
        assert_eq!(
            open(&salt, "correct horse battery"),
            Err(BackupError::Decrypt)
        );
        let mut body = file.clone();
        let last = body.len() - 1;
        body[last] ^= 1;
        assert_eq!(
            open(&body, "correct horse battery"),
            Err(BackupError::Decrypt)
        );
    }

    #[test]
    fn short_passphrases_and_strange_files_are_refused() {
        assert_eq!(
            seal(&bundle(), "short", FAST),
            Err(BackupError::ShortPassphrase)
        );
        assert_eq!(
            open(b"hello", "correct horse battery"),
            Err(BackupError::NotABackup)
        );
        let mut huge = seal(&bundle(), "correct horse battery", FAST).unwrap_or_default();
        huge[6..10].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(
            open(&huge, "correct horse battery"),
            Err(BackupError::NotABackup)
        );
    }

    #[test]
    fn two_seals_differ() {
        let a = seal(&bundle(), "correct horse battery", FAST).unwrap_or_default();
        let b = seal(&bundle(), "correct horse battery", FAST).unwrap_or_default();
        assert_ne!(a, b);
    }
}
