//! The newest release in the public release repository (ADR 0024), for the update button and the
//! bot's own update ([`crate::selfupdate`]).
//!
//! The bot reads only the version from GitHub's redirect of `releases/latest`; no API token, no
//! file. The version is a hint: the device downloads the file itself and installs it only if the
//! release key signed it.

use devicemesh_release::Version;
use std::time::Duration;

/// GitHub answers with a redirect to `.../releases/tag/vX.Y.Z`.
pub const LATEST: &str = "https://github.com/tabrizgulmammadov/devicemesh-releases/releases/latest";
/// How often the bot asks.
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// The version in a `Location` such as `https://github.com/OWNER/REPO/releases/tag/v0.3.0`.
pub fn tag_version(location: &str) -> Option<Version> {
    let tag = location.strip_prefix(LATEST.strip_suffix("latest")?)?;
    Version::parse(tag.strip_prefix("tag/v")?)
}

/// `None`: the repository has no release yet.
pub async fn latest() -> Result<Option<Version>, String> {
    crate::install_crypto();
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("devicemesh-bot/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client.get(LATEST).send().await.map_err(|e| e.to_string())?;
    if !response.status().is_redirection() {
        return Err(format!("{LATEST}: {}", response.status()));
    }
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .unwrap_or("");
    Ok(tag_version(location))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_tag_of_this_repository_gives_a_version() {
        let base = "https://github.com/tabrizgulmammadov/devicemesh-releases/releases";
        assert_eq!(
            tag_version(&format!("{base}/tag/v0.3.0")),
            Version::parse("0.3.0")
        );
        // No release yet: GitHub sends the release list.
        assert_eq!(tag_version(base), None);
        assert_eq!(tag_version(&format!("{base}/tag/0.3.0")), None);
        assert_eq!(tag_version(&format!("{base}/tag/v0.3.0-rc1")), None);
        assert_eq!(
            tag_version("https://github.com/someone/else/releases/tag/v9.0.0"),
            None
        );
    }
}
