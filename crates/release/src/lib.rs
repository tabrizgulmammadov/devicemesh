//! Release file check shared by the agent, the update helper (ADR 0024) and the bot (ADR 0029).
//!
//! The download host is not trusted. A file is accepted only when the release key signed it, the
//! signed file name is the exact name this device asked for, and its version is higher than the
//! running one. The release workflow signs with minisign's default trusted comment, which holds the
//! file name (`timestamp:N<TAB>file:NAME<TAB>hashed`); the name carries the version and the target.

use std::fmt;

/// `MAJOR.MINOR.PATCH`, digits only. No pre-release or build part: release tags are `vX.Y.Z`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let mut parts = text.split('.');
        let mut next = || {
            let part = parts.next()?;
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            // No leading zero, so one version has one spelling.
            if !digits || (part.len() > 1 && part.starts_with('0')) {
                return None;
            }
            part.parse().ok()
        };
        let version = Version {
            major: next()?,
            minor: next()?,
            patch: next()?,
        };
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        Version::parse(&text).ok_or_else(|| serde::de::Error::custom("version is not X.Y.Z"))
    }
}

/// Kind of a release file: an agent package (ADR 0017) or a plain bot program (ADR 0029).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Deb,
    Rpm,
    MacPkg,
    WindowsSetup,
    /// The `devicemesh-bot` program alone, for the bot's own update. Not a package.
    BotLinux,
    BotMacos,
    BotWindows,
}

impl Kind {
    /// The bot program kind for `os` (`std::env::consts::OS`). `None`: no bot is released for it.
    pub fn bot(os: &str) -> Option<Kind> {
        match os {
            "linux" => Some(Kind::BotLinux),
            "macos" => Some(Kind::BotMacos),
            "windows" => Some(Kind::BotWindows),
            _ => None,
        }
    }

    /// An agent package that an OS installer takes, not a bot program.
    pub fn is_agent_package(self) -> bool {
        matches!(
            self,
            Kind::Deb | Kind::Rpm | Kind::MacPkg | Kind::WindowsSetup
        )
    }
}

/// File name the release workflow gives the file of `kind` for `arch`
/// (`std::env::consts::ARCH`). `None`: no such file is built.
/// Package names checked against nFPM 2.49.0 output and release.yml on 2026-12-14; bot names
/// are the ones release.yml writes since 2026-12-15.
pub fn asset_name(version: Version, kind: Kind, arch: &str) -> Option<String> {
    // Debian's name for the CPU, and the short name the other files use.
    let (deb_arch, short_arch) = match arch {
        "x86_64" => ("amd64", "x86_64"),
        "aarch64" => ("arm64", "arm64"),
        _ => return None,
    };
    let windows_x64 = arch == "x86_64";
    Some(match kind {
        Kind::Deb => format!("devicemesh-agent_{version}_{deb_arch}.deb"),
        Kind::Rpm => format!("devicemesh-agent-{version}-1.{arch}.rpm"),
        Kind::MacPkg => format!("devicemesh-agent-{version}-macos-{short_arch}.pkg"),
        Kind::WindowsSetup if windows_x64 => format!("devicemesh-agent-{version}-setup.exe"),
        Kind::BotLinux => format!("devicemesh-bot-{version}-linux-{short_arch}"),
        Kind::BotMacos => format!("devicemesh-bot-{version}-macos-{short_arch}"),
        Kind::BotWindows if windows_x64 => {
            format!("devicemesh-bot-{version}-windows-{short_arch}.exe")
        }
        Kind::WindowsSetup | Kind::BotWindows => return None,
    })
}

/// Signature file names to try, in order: minisign 2 (SLH-DSA) writes `.minisig2`, an Ed25519
/// key writes `.minisig`.
pub fn signature_names(asset: &str) -> [String; 2] {
    [format!("{asset}.minisig2"), format!("{asset}.minisig")]
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The release public key cannot be read.
    Key,
    /// No release file is built for this package kind and CPU.
    NoAsset,
    /// The signature file cannot be read, or the signature does not match the file and key.
    Signature,
    /// The trusted comment names no file, or more than one.
    Comment,
    /// The key signed another file name than the one asked for.
    Name { signed: String, wanted: String },
    /// The file is not newer than the running program (no downgrade, no reinstall).
    NotNewer { running: Version, offered: Version },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Key => f.write_str("release key cannot be read"),
            Error::NoAsset => f.write_str("no release file is built for this device"),
            Error::Signature => f.write_str("release signature does not match"),
            Error::Comment => f.write_str("signature names no single file"),
            Error::Name { signed, wanted } => {
                write!(f, "signature is for {signed}, not {wanted}")
            }
            Error::NotNewer { running, offered } => {
                write!(f, "version {offered} is not newer than {running}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Check a downloaded release file. `public_key` and `signature` are the text of `minisign.pub` and
/// of the signature file. The wanted file name is built here from `offered`, `kind` and `arch`, so
/// a name and a version cannot disagree. Returns that name.
pub fn accept(
    public_key: &str,
    file: &[u8],
    signature: &str,
    offered: Version,
    kind: Kind,
    arch: &str,
    running: Version,
) -> Result<String, Error> {
    let wanted = asset_name(offered, kind, arch).ok_or(Error::NoAsset)?;
    let key = minisign_verify::PublicKey::decode(public_key)
        .or_else(|_| minisign_verify::PublicKey::from_base64(public_key.trim()))
        .map_err(|_| Error::Key)?;
    let signature = minisign_verify::Signature::decode(signature).map_err(|_| Error::Signature)?;
    key.verify(file, &signature, false)
        .map_err(|_| Error::Signature)?;
    let signed = signed_file(signature.trusted_comment()).ok_or(Error::Comment)?;
    if signed != wanted {
        return Err(Error::Name {
            signed: signed.to_owned(),
            wanted,
        });
    }
    if offered <= running {
        return Err(Error::NotNewer { running, offered });
    }
    Ok(wanted)
}

/// The one `file:` field of a minisign trusted comment.
fn signed_file(comment: &str) -> Option<&str> {
    let mut names = comment.split('\t').filter_map(|f| f.strip_prefix("file:"));
    let name = names.next()?;
    names.next().is_none().then_some(name)
}

/// Check a release file whose name the caller builds itself, for files that are not agent
/// packages (the bot's own program, which updates itself). The same checks as [`accept`]: the
/// release key signed the file, the trusted comment names exactly `wanted`, and `offered` is
/// newer than `running`. The caller must build `wanted` from `offered`, so the two cannot disagree.
pub fn accept_named(
    public_key: &str,
    file: &[u8],
    signature: &str,
    wanted: &str,
    offered: Version,
    running: Version,
) -> Result<(), Error> {
    let key = minisign_verify::PublicKey::decode(public_key)
        .or_else(|_| minisign_verify::PublicKey::from_base64(public_key.trim()))
        .map_err(|_| Error::Key)?;
    let signature = minisign_verify::Signature::decode(signature).map_err(|_| Error::Signature)?;
    key.verify(file, &signature, false)
        .map_err(|_| Error::Signature)?;
    let signed = signed_file(signature.trusted_comment()).ok_or(Error::Comment)?;
    if signed != wanted {
        return Err(Error::Name {
            signed: signed.to_owned(),
            wanted: wanted.to_owned(),
        });
    }
    if offered <= running {
        return Err(Error::NotNewer { running, offered });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trusted_comment_names_one_file() {
        assert_eq!(
            signed_file("timestamp:1\tfile:a.deb\thashed"),
            Some("a.deb")
        );
        assert_eq!(signed_file("timestamp:1\tfile:a.deb"), Some("a.deb"));
        assert_eq!(signed_file("timestamp:1\thashed"), None);
        assert_eq!(signed_file("file:a.deb\tfile:b.deb"), None);
        assert_eq!(signed_file("timestamp:1 file:a.deb"), None);
    }
}
