//! Looking for a newer release, and installing it.
//!
//! [`check`] asks GitHub for the latest release and compares its version with
//! the one compiled in. [`install`] downloads the update bundle for this
//! platform, checks its signature against [`PUBLIC_KEY`] and puts it in place:
//! the `.app` on macOS, the AppImage on Linux, the setup `.exe` on Windows
//! (which runs after the app quits). The bundles and their `.sig` files are
//! the ones the Tauri app's updater took too, signed with the same key, so an
//! old copy updates itself into this one.
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::state::AppState;

/// The repository the releases are published from.
pub const REPOSITORY: &str = "AVMG20/gitnoob";

/// The public half of the key the release workflow signs update bundles with
/// (minisign, base64 as the Tauri signer writes it). The same one as in
/// `src-tauri/tauri.conf.json`.
pub const PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDlGRUQyN0FEQUMyM0NENTMKUldSVHpTT3NyU2Z0bjIrc0Uva0QzVitySjBuYzVqQzJYZlQvNHFmK3NMME9LTEtodkw2K3VPTkgK";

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
    /// What this copy can install by itself, when it can.
    pub bundle: Option<Bundle>,
}

/// A signed update bundle: its download and its signature's.
#[derive(Clone, Debug, Serialize)]
pub struct Bundle {
    pub name: String,
    pub url: String,
    pub sig_url: String,
}

/// What to start once the update is in place, after the app quits.
#[derive(Clone, Debug)]
pub enum Restart {
    /// The new `.app` (macOS).
    Open(PathBuf),
    /// The new AppImage (Linux).
    Run(PathBuf),
    /// The setup program, which waits for the app to close and starts it again (Windows).
    Installer(PathBuf),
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
    let bundle = pick_bundle(&release.assets, appimage().is_some());
    Some(Update {
        version,
        current: current.to_string(),
        notes: release.body.unwrap_or_default(),
        date: release.published_at.map(|d| d.chars().take(10).collect()),
        page: release.html_url,
        asset_url: asset.map(|a| a.browser_download_url.clone()),
        asset_name: asset.map(|a| a.name.clone()),
        bundle,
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
/// the setup `.exe` (else the `.msi`) on Windows; on Linux the `.AppImage` when
/// running as one, else the `.deb`.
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
    } else if appimage().is_some() {
        assets.iter().find(|a| has(a, ".appimage"))
    } else {
        assets.iter().find(|a| has(a, ".deb")).or_else(|| assets.iter().find(|a| has(a, ".appimage")))
    }
}

/// The AppImage this process runs from (its runtime sets `APPIMAGE`).
fn appimage() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file())
}

/// The bundle this copy can install by itself, with its `.sig` beside it: the
/// `.app.tar.gz` on macOS, the setup `.exe` on Windows, the `.AppImage` on Linux
/// when running as one (a `.deb` install is the package manager's job).
fn pick_bundle(assets: &[Asset], appimage: bool) -> Option<Bundle> {
    let ends = |a: &&Asset, end: &str| a.name.to_ascii_lowercase().ends_with(end);
    let found = if cfg!(target_os = "macos") {
        assets.iter().find(|a| ends(a, ".app.tar.gz"))
    } else if cfg!(target_os = "windows") {
        assets.iter().find(|a| ends(a, "-setup.exe"))
    } else if appimage {
        assets.iter().find(|a| ends(a, ".appimage"))
    } else {
        None
    }?;
    let sig = assets.iter().find(|a| a.name == format!("{}.sig", found.name))?;
    Some(Bundle { name: found.name.clone(), url: found.browser_download_url.clone(), sig_url: sig.browser_download_url.clone() })
}

/// Checks `data` against a signature from the Tauri signer: the base64 of a
/// minisign signature file, made with the key whose public half is `key`.
pub fn verify(data: &[u8], signature: &str, key: &str) -> Result<(), String> {
    let b64 = |s: &str, what: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(s.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| format!("The update's {what} is not readable."))
    };
    let key = minisign_verify::PublicKey::decode(&b64(key, "key")?).map_err(|e| format!("The update key is not readable: {e}"))?;
    let sig = minisign_verify::Signature::decode(&b64(signature, "signature")?).map_err(|e| format!("The update's signature is not readable: {e}"))?;
    key.verify(data, &sig, true).map_err(|_| "The update's signature does not match. Nothing was installed.".to_string())
}

/// Downloads `update`'s bundle, checks its signature and puts it in place.
/// The running app keeps going; [`restart`] starts the new one.
pub fn install(update: &Update) -> Result<Restart, String> {
    let bundle = update.bundle.as_ref().ok_or("This copy cannot update itself. Download the new version from the release page.")?;
    let (data, signature) = crate::rt::block_on(async {
        let client = reqwest::Client::builder()
            .user_agent(concat!("gitnoob/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(600))
            .build()
            .map_err(|e| e.to_string())?;
        let get = |url: String| {
            let client = client.clone();
            async move {
                let r = client.get(&url).send().await.map_err(|e| format!("Could not download the update: {e}"))?;
                if !r.status().is_success() {
                    return Err(format!("GitHub answered {} for the update", r.status()));
                }
                r.bytes().await.map_err(|e| format!("The download stopped: {e}"))
            }
        };
        let signature = get(bundle.sig_url.clone()).await?;
        let data = get(bundle.url.clone()).await?;
        Ok::<_, String>((data, String::from_utf8_lossy(&signature).into_owned()))
    })?;
    verify(&data, &signature, PUBLIC_KEY)?;
    if cfg!(target_os = "macos") {
        replace_app(&running_app()?, &data).map(Restart::Open)
    } else if cfg!(target_os = "windows") {
        let path = std::env::temp_dir().join(&bundle.name);
        std::fs::write(&path, &data).map_err(|e| format!("Could not save the installer: {e}"))?;
        Ok(Restart::Installer(path))
    } else {
        let target = appimage().ok_or("This copy is not an AppImage, so it cannot update itself.")?;
        replace_file(&target, &data).map(|()| Restart::Run(target))
    }
}

/// Starts the new version once this process is gone. The caller quits right after.
pub fn restart(how: &Restart) -> Result<(), String> {
    let spawned = match how {
        // `open` while the old copy still runs would only bring that one forward: wait for it.
        Restart::Open(app) => std::process::Command::new("/bin/sh").arg("-c").arg("sleep 1; open \"$0\"").arg(app).spawn(),
        Restart::Run(path) => std::process::Command::new(path).spawn(),
        // `/P` is the passive install the Tauri updater asked for too: no questions, a progress bar.
        Restart::Installer(path) => std::process::Command::new(path).arg("/P").spawn(),
    };
    spawned.map(|_| ()).map_err(|e| format!("Could not start the new version: {e}"))
}

/// The `.app` this process runs from: `<x>.app/Contents/MacOS/<binary>`.
fn running_app() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| e.to_string())?;
    exe.ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .ok_or_else(|| "gitnoob is not running from an .app, so it cannot update itself.".to_string())
}

/// Unpacks `archive` (a `.tar.gz` holding one `.app`) next to `app` and swaps
/// it in. The old one is renamed aside first and put back if the swap fails.
fn replace_app(app: &Path, archive: &[u8]) -> Result<PathBuf, String> {
    let dir = app.parent().ok_or("The app has no folder.")?;
    let work = dir.join(format!(".gitnoob-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let denied = |e: std::io::Error| format!("Could not write to {}: {e}. Download the new version from the release page instead.", dir.display());
    std::fs::create_dir_all(&work).map_err(denied)?;
    let result = (|| {
        let file = work.join("update.tar.gz");
        std::fs::write(&file, archive).map_err(denied)?;
        let ok = std::process::Command::new("tar").arg("-xzf").arg(&file).arg("-C").arg(&work).status().map_err(|e| e.to_string())?.success();
        if !ok {
            return Err("Could not unpack the update.".to_string());
        }
        let new = std::fs::read_dir(&work)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "app") && p.is_dir())
            .ok_or("The update holds no app.")?;
        let old = dir.join(format!(".gitnoob-old-{}.app", std::process::id()));
        std::fs::rename(app, &old).map_err(denied)?;
        if let Err(e) = std::fs::rename(&new, app) {
            let _ = std::fs::rename(&old, app);
            return Err(denied(e));
        }
        let _ = std::fs::remove_dir_all(&old);
        Ok(app.to_path_buf())
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// Writes `data` beside `target`, makes it executable and renames it over `target`.
fn replace_file(target: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = target.with_extension("update");
    let fail = |e: std::io::Error| format!("Could not replace {}: {e}", target.display());
    std::fs::write(&tmp, data).map_err(fail)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(fail)?;
    }
    std::fs::rename(&tmp, target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        fail(e)
    })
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

    // A throwaway key made with `tauri signer generate`, and its signature of FIXTURE.
    const TEST_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDlBM0M0NDRCM0FFNzExNDEKUldSQkVlYzZTMFE4bW5qZ2doYXNvUGJNSEpNMkp5MDV5M1o3SEtuYXBzSWtLU01FS256WTJSbHAK";
    const TEST_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSQkVlYzZTMFE4bXJoRFZuaWJzaEUveU5SSC9RZ0kxeFllQU1KZXlENGN3V0VwVzNhOVlLVEQwRVpsU0dEbVVXMFplVmlzZXY3Z0taclZMR1IxdkJCUUtJang3QmwrRndFPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3NDE1ODI2CWZpbGU6ZgpCUzVpWlJzNnlUZld4UnRUWEZmbGhiVnFmTHUxdEc0SjNOYUNqWEpEL2JoQnA2VWlJRi90ZVd4Vks0eWFsTjljbWIyT2M4OFhESjd6NDhIS2wrZ0REdz09Cg==";
    const FIXTURE: &[u8] = b"gitnoob update fixture\n";

    #[test]
    fn a_signed_bundle_is_checked_against_the_key() {
        assert_eq!(verify(FIXTURE, TEST_SIG, TEST_KEY), Ok(()));
        assert!(verify(b"gitnoob update fixture, changed\n", TEST_SIG, TEST_KEY).is_err());
        // Signed with another key than the one releases use.
        assert!(verify(FIXTURE, TEST_SIG, PUBLIC_KEY).is_err());
        assert!(verify(FIXTURE, "not base64", TEST_KEY).is_err());
        // The release key itself reads.
        let pk = base64::engine::general_purpose::STANDARD.decode(PUBLIC_KEY).unwrap();
        assert!(minisign_verify::PublicKey::decode(std::str::from_utf8(&pk).unwrap()).is_ok());
    }

    #[test]
    fn the_bundle_needs_its_signature() {
        let asset = |n: &str| Asset { name: n.into(), browser_download_url: format!("https://example.invalid/{n}") };
        let all = vec![
            asset("gitnoob_universal.app.tar.gz"),
            asset("gitnoob_universal.app.tar.gz.sig"),
            asset("gitnoob_2.0.0_x64-setup.exe"),
            asset("gitnoob_2.0.0_x64-setup.exe.sig"),
            asset("gitnoob_2.0.0_amd64.AppImage"),
            asset("gitnoob_2.0.0_amd64.AppImage.sig"),
            asset("gitnoob_2.0.0_amd64.deb"),
        ];
        let b = pick_bundle(&all, true).unwrap();
        assert_eq!(b.sig_url, format!("{}.sig", b.url));
        if cfg!(target_os = "linux") {
            assert!(pick_bundle(&all, false).is_none());
        }
        let unsigned: Vec<Asset> = all.into_iter().filter(|a| !a.name.ends_with(".sig")).collect();
        assert!(pick_bundle(&unsigned, true).is_none());
    }

    /// A bundle on disk against the release key: `GITNOOB_VERIFY=<file> cargo test -p
    /// gitnoob-core --lib update -- --ignored local` (its `.sig` beside it). For checking what CI
    /// signed before it is published.
    #[test]
    #[ignore]
    fn local_bundle_verifies() {
        let Some(file) = std::env::var_os("GITNOOB_VERIFY") else { return };
        let data = std::fs::read(&file).unwrap();
        let mut sig = file.clone();
        sig.push(".sig");
        assert_eq!(verify(&data, &std::fs::read_to_string(sig).unwrap(), PUBLIC_KEY), Ok(()));
    }

    /// Against the real latest release: its bundle for this platform downloads and its signature
    /// matches the release key. `cargo test -p gitnoob-core --lib update -- --ignored`.
    #[test]
    #[ignore]
    fn the_published_bundle_verifies() {
        let release = crate::rt::block_on(latest()).unwrap();
        let bundle = pick_bundle(&release.assets, true).expect("the latest release has no signed bundle for this platform");
        let (data, sig) = crate::rt::block_on(async {
            let get = |u: String| async move { reqwest::get(&u).await.unwrap().bytes().await.unwrap() };
            (get(bundle.url.clone()).await, get(bundle.sig_url.clone()).await)
        });
        assert_eq!(verify(&data, &String::from_utf8_lossy(&sig), PUBLIC_KEY), Ok(()));
        if cfg!(target_os = "macos") {
            let root = std::env::temp_dir().join(format!("gitnoob-update-live-{}", std::process::id()));
            let app = root.join("gitnoob.app");
            std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            assert_eq!(replace_app(&app, &data).unwrap(), app);
            assert!(app.join("Contents/MacOS/gitnoob").is_file());
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_app_is_swapped_in_place() {
        let root = std::env::temp_dir().join(format!("gitnoob-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // The new version, packed the way the release workflow packs it.
        let src = root.join("src/gitnoob.app/Contents/MacOS");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("gitnoob"), "new").unwrap();
        let archive = root.join("bundle.tar.gz");
        assert!(std::process::Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(root.join("src")).arg("gitnoob.app").status().unwrap().success());
        // The installed (old) one.
        let app = root.join("Applications/gitnoob.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/gitnoob"), "old").unwrap();
        std::fs::write(app.join("Contents/stale"), "only in the old one").unwrap();

        let placed = replace_app(&app, &std::fs::read(&archive).unwrap()).unwrap();
        assert_eq!(placed, app);
        assert_eq!(std::fs::read_to_string(app.join("Contents/MacOS/gitnoob")).unwrap(), "new");
        assert!(!app.join("Contents/stale").exists());
        // Nothing left beside it.
        let left: Vec<_> = std::fs::read_dir(root.join("Applications")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("gitnoob.app")]);
        // A broken archive leaves the installed app alone.
        assert!(replace_app(&app, b"not a tarball").is_err());
        assert_eq!(std::fs::read_to_string(app.join("Contents/MacOS/gitnoob")).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&root);
    }
}
