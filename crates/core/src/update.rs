//! Looking for a newer release.
//!
//! The Tauri app had its updater plugin download and verify a signed bundle.
//! This window only asks GitHub for the latest release, compares its version
//! with the one compiled in, and hands back what the window needs to offer it:
//! the version, the notes, the release page and the download for this
//! platform. Installing is the user's click, in the browser.
use serde::{Deserialize, Serialize};

use crate::state::AppState;

/// The repository the releases are published from.
pub const REPOSITORY: &str = "AVMG20/gitnoob";

/// A release newer than the running app.
#[derive(Clone, Debug, Serialize)]
pub struct Update {
    /// The version on offer, without the `v`.
    pub version: String,
    /// The version running now.
    pub current: String,
    /// The release notes, as markdown.
    pub notes: String,
    /// When it was published, `2026-08-25`.
    pub date: Option<String>,
    /// The release's page on GitHub.
    pub page: String,
    /// The installer for this platform, when the release has one.
    pub asset_url: Option<String>,
    pub asset_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// The version compiled into this build.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Asks GitHub for the latest release. `Ok(None)` when this build is up to
/// date, or when the setting is off and `force` (the button in Settings) does
/// not override it.
pub fn check(state: &AppState, force: bool) -> Result<Option<Update>, String> {
    if !force && !state.config().global.check_updates {
        return Ok(None);
    }
    let release = crate::rt::block_on(latest())?;
    Ok(offer(release, current_version()))
}

async fn latest() -> Result<Release, String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("gitnoob/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    let response = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Could not reach GitHub: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("GitHub answered {} for the latest release", response.status()));
    }
    response
        .json::<Release>()
        .await
        .map_err(|e| format!("GitHub's answer about the latest release made no sense: {e}"))
}

fn offer(release: Release, current: &str) -> Option<Update> {
    if release.draft || release.prerelease {
        return None;
    }
    let version = release.tag_name.trim_start_matches('v').to_string();
    if !newer(&version, current) {
        return None;
    }
    let asset = pick_asset(&release.assets);
    Some(Update {
        version,
        current: current.to_string(),
        notes: release.body.unwrap_or_default(),
        date: release.published_at.map(|d| d.chars().take(10).collect()),
        page: release.html_url,
        asset_url: asset.map(|a| a.browser_download_url.clone()),
        asset_name: asset.map(|a| a.name.clone()),
    })
}

/// Whether `candidate` is a later version than `current`, by its numbers:
/// `1.0.10` is after `1.0.9`. Anything after a `-` is ignored.
pub fn newer(candidate: &str, current: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        v.trim_start_matches('v')
            .split('-')
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    }
    let (a, b) = (parts(candidate), parts(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// The installer this machine would run: a `.dmg` for its processor on macOS,
/// the setup `.exe` (else the `.msi`) on Windows, the `.AppImage` on Linux.
fn pick_asset(assets: &[Asset]) -> Option<&Asset> {
    let has = |a: &&Asset, ends: &str| a.name.to_ascii_lowercase().ends_with(ends);
    if cfg!(target_os = "macos") {
        let arm = cfg!(target_arch = "aarch64");
        let dmgs: Vec<&Asset> = assets.iter().filter(|a| has(a, ".dmg")).collect();
        dmgs.iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                if arm {
                    n.contains("aarch64") || n.contains("arm64")
                } else {
                    n.contains("x64") || n.contains("x86_64") || n.contains("intel")
                }
            })
            .or_else(|| dmgs.first())
            .copied()
    } else if cfg!(target_os = "windows") {
        assets
            .iter()
            .find(|a| has(a, ".exe"))
            .or_else(|| assets.iter().find(|a| has(a, ".msi")))
    } else {
        assets.iter().find(|a| has(a, ".appimage"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_their_numbers() {
        assert!(newer("1.0.10", "1.0.9"));
        assert!(newer("v2.0.0", "1.9.9"));
        assert!(!newer("1.0.13", "1.0.13"));
        assert!(!newer("1.0.12", "1.0.13"));
        assert!(newer("1.1", "1.0.13"));
    }

    #[test]
    fn an_older_or_draft_release_is_not_offered() {
        let release = |tag: &str, draft: bool| Release {
            tag_name: tag.into(),
            body: Some("notes".into()),
            html_url: "https://example.invalid/r".into(),
            published_at: Some("2026-08-25T09:14:02Z".into()),
            draft,
            prerelease: false,
            assets: vec![],
        };
        assert!(offer(release("v1.0.0", false), "1.0.13").is_none());
        assert!(offer(release("v9.0.0", true), "1.0.13").is_none());
        let update = offer(release("v9.0.0", false), "1.0.13").unwrap();
        assert_eq!(update.version, "9.0.0");
        assert_eq!(update.date.as_deref(), Some("2026-08-25"));
    }
}
