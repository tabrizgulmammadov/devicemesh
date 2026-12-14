//! The viewer key (ADR 0026, Decision 3). Made once, kept in the `secret` file of the config
//! directory, mode 0600 on Unix. The owner adds its public half to the bot with `/viewer add`.
//! The private key is never shown or logged.
//!
//! The pinned bot key (threat T31): the `controller` file of the same directory holds the public
//! controller key of the owner's bot, pinned the first time the owner trusts a link. Deleting the
//! file (or Forget bot key in the window) makes the viewer ask again with the next link.

use devicemesh_protocol::{
    SigningKey, VerifyingKey, fingerprint, generate_signing_key, key_from_text, key_to_text,
    secret_key_from_text, secret_key_to_text,
};
use devicemesh_store::{Loaded, load_json, save_secret_json};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// `$HOME/.config/devicemesh-view`, or under `USERPROFILE` on Windows.
pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    Path::new(&home).join(".config").join("devicemesh-view")
}

pub fn secret_path(dir: &Path) -> PathBuf {
    dir.join("secret")
}

#[derive(Serialize, Deserialize)]
struct SecretFile {
    viewer_key: String,
}

/// Read the viewer key, or make one on the first start.
pub fn load_or_create(dir: &Path) -> Result<SigningKey, String> {
    let path = secret_path(dir);
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    match load_json::<SecretFile>(&path).map_err(|e| fail(&e))? {
        Loaded::Primary(f) | Loaded::Backup(f) => {
            secret_key_from_text(&f.viewer_key).map_err(|_| fail(&"the viewer key is damaged"))
        }
        Loaded::Corrupt => Err(fail(
            &"the file is damaged. Delete it to make a new viewer key, then add the viewer again with /viewer add",
        )),
        Loaded::Missing => {
            make_private_dir(dir).map_err(|e| fail(&e))?;
            let key = generate_signing_key().map_err(|e| fail(&e))?;
            let file = SecretFile {
                viewer_key: secret_key_to_text(&key),
            };
            save_secret_json(&path, &file).map_err(|e| fail(&e))?;
            Ok(key)
        }
    }
}

/// The file of the pinned bot key.
pub fn controller_path(dir: &Path) -> PathBuf {
    dir.join("controller")
}

#[derive(Serialize, Deserialize)]
struct ControllerFile {
    /// The bot's public controller key, base64url.
    controller_key: String,
    /// Unix milliseconds.
    pinned_at: u64,
}

/// The pinned bot key, or `None` before the first trusted link.
pub fn pinned_controller(dir: &Path) -> Result<Option<VerifyingKey>, String> {
    let path = controller_path(dir);
    let damaged = || {
        format!(
            "The bot key file {} is damaged. Delete it, then open the link again: the viewer \
             asks you to compare the bot key again.",
            path.display()
        )
    };
    match load_json::<ControllerFile>(&path).map_err(|e| format!("{}: {e}", path.display()))? {
        Loaded::Primary(f) | Loaded::Backup(f) => key_from_text(&f.controller_key)
            .map(Some)
            .map_err(|_| damaged()),
        Loaded::Corrupt => Err(damaged()),
        Loaded::Missing => Ok(None),
    }
}

/// Pin the bot key. Only after the owner compared its fingerprint with the bot's.
pub fn pin_controller(dir: &Path, key: &VerifyingKey, now_ms: u64) -> Result<(), String> {
    let path = controller_path(dir);
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    make_private_dir(dir).map_err(|e| fail(&e))?;
    let file = ControllerFile {
        controller_key: key_to_text(key),
        pinned_at: now_ms,
    };
    // No `.bak` stays, so deleting the file is enough to forget the key.
    save_secret_json(&path, &file).map_err(|e| fail(&e))
}

/// Forget the bot key, for example after the bot's controller key changed (ADR 0019).
pub fn forget_controller(dir: &Path) -> Result<(), String> {
    let path = controller_path(dir);
    let mut bak = path.clone().into_os_string();
    bak.push(".bak");
    for p in [path.clone(), PathBuf::from(bak)] {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// What the owner sends to the bot, `/viewer add CODE`, and the fingerprint the bot shows back.
pub struct AddCode {
    pub code: String,
    pub fingerprint: String,
}

pub fn add_code(key: &SigningKey) -> AddCode {
    let public = key.verifying_key();
    AddCode {
        code: key_to_text(&public),
        fingerprint: fingerprint(&public),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use devicemesh_protocol::key_from_text;

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!(
            "dm-view-config-{}-{}",
            std::process::id(),
            devicemesh_protocol::Uuid::new_v4()
        ))
    }

    #[test]
    fn the_key_is_made_once_and_read_back() {
        let dir = temp_dir().join("nested");
        let first = load_or_create(&dir).unwrap();
        let again = load_or_create(&dir).unwrap();
        assert_eq!(first.to_bytes(), again.to_bytes());
        let code = add_code(&first);
        assert_eq!(code.code.len(), 43);
        assert_eq!(key_from_text(&code.code).unwrap(), first.verifying_key());
        assert_eq!(code.fingerprint, fingerprint(&first.verifying_key()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&secret_path(&dir)), 0o600);
            assert_eq!(mode(&dir), 0o700);
        }
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_bot_key_is_pinned_read_back_and_forgotten() {
        let dir = temp_dir();
        assert_eq!(pinned_controller(&dir).unwrap(), None);
        let bot = SigningKey::from_bytes(&[4; 32]).verifying_key();
        pin_controller(&dir, &bot, 1).unwrap();
        assert_eq!(pinned_controller(&dir).unwrap(), Some(bot));
        // A second pin leaves no backup copy that would bring the old key back after Forget.
        let other = SigningKey::from_bytes(&[5; 32]).verifying_key();
        pin_controller(&dir, &other, 2).unwrap();
        assert_eq!(pinned_controller(&dir).unwrap(), Some(other));
        forget_controller(&dir).unwrap();
        assert_eq!(pinned_controller(&dir).unwrap(), None);
        // Forgetting twice is fine.
        forget_controller(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            pin_controller(&dir, &bot, 3).unwrap();
            let mode = std::fs::metadata(controller_path(&dir))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_bot_key_file_is_an_error_not_a_first_use() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(controller_path(&dir), b"not json").unwrap();
        let err = pinned_controller(&dir).unwrap_err();
        assert!(err.contains("damaged"), "{err}");
        std::fs::write(
            controller_path(&dir),
            br#"{"controller_key":"short","pinned_at":1}"#,
        )
        .unwrap();
        assert!(pinned_controller(&dir).unwrap_err().contains("damaged"));
        forget_controller(&dir).unwrap();
        assert_eq!(pinned_controller(&dir).unwrap(), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_not_replaced() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(secret_path(&dir), b"not json").unwrap();
        let err = load_or_create(&dir).unwrap_err();
        assert!(err.contains("damaged"), "{err}");
        assert_eq!(std::fs::read(secret_path(&dir)).unwrap(), b"not json");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
