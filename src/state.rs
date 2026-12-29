//! Shared app state: the core `AppState` and a cached copy of the config, as GPUI globals.
//! SHARED CONTRACT (see DESIGN.md): additions are fine, keep these signatures.
//!
//! The core blocks. Never call it on the UI thread: go through `run` / `call` / `repo_call`,
//! which run on the background executor, and await the task from `cx.spawn(..)`:
//! ```ignore
//! let task = state::repo_call(cx, &repo, move |s| gitnoob_core::refs::tree(s));
//! cx.spawn(async move |this, cx| {
//!     let tree = task.await;
//!     this.update(cx, |this, cx| { /* ... */ cx.notify() }).ok();
//! }).detach();
//! ```
use gitnoob_core::config::Config;
use gitnoob_core::state::AppState;
use gpui::{App, AppContext as _, Global, Task};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct AppCore(pub Arc<AppState>);
impl Global for AppCore {}

/// The config as last read or written, for synchronous reads from render code.
pub struct AppConfig(pub Config);
impl Global for AppConfig {}

/// Where the Tauri app kept its settings: `app_config_dir()` for the identifier
/// `dev.gitnoob.app`. The same folder, so an existing install keeps its profiles,
/// projects and settings.
pub fn config_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    #[cfg(target_os = "macos")]
    let base = home.join("Library/Application Support");
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or(home);
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    base.join("dev.gitnoob.app")
}

pub fn init(cx: &mut App) {
    let scratch = std::env::var_os("GITNOOB_CONFIG_DIR");
    // A scratch config dir (screenshots, agents) must never put a keychain dialog on screen.
    if scratch.is_some() {
        gitnoob_core::config::silence_keychain();
    }
    let dir = scratch.map(PathBuf::from).unwrap_or_else(config_dir);
    let _ = std::fs::create_dir_all(&dir);
    gitnoob_core::config::use_dir(&dir);
    let state = AppState::new(dir);
    // Before any git command runs, so the very first fetch already uses the right key.
    gitnoob_core::ssh::apply(&state.config());
    let config = state.config();
    cx.set_global(AppCore(Arc::new(state)));
    cx.set_global(AppConfig(config));
}

/// The core state, not aimed at any repository in particular.
pub fn core(cx: &App) -> Arc<AppState> {
    cx.global::<AppCore>().0.clone()
}

/// A state pinned to `repo` (the work tree root). Every repository call goes through one of
/// these, so a tab switch while it runs cannot move it to another repository.
pub fn pinned(cx: &App, repo: &Path) -> AppState {
    core(cx).pinned_to(repo.to_path_buf())
}

/// Runs `f` on a background thread with the unaimed state.
pub fn run<T: Send + 'static>(cx: &App, f: impl FnOnce(&AppState) -> T + Send + 'static) -> Task<T> {
    let core = core(cx);
    cx.background_spawn(async move { f(&core) })
}

/// Like `run` for fallible calls; a panic inside `f` becomes an `Err`.
pub fn call<T: Send + 'static>(
    cx: &App,
    f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
) -> Task<Result<T, String>> {
    let core = core(cx);
    cx.background_spawn(async move { guard(|| f(&core)).and_then(|r| r) })
}

/// Runs a fallible call against `repo` on a background thread.
pub fn repo_call<T: Send + 'static>(
    cx: &App,
    repo: &Path,
    f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
) -> Task<Result<T, String>> {
    let state = pinned(cx, repo);
    cx.background_spawn(async move { guard(|| f(&state)).and_then(|r| r) })
}

/// Runs `f`, turning a panic into an error.
pub fn guard<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "internal error".into())
    })
}

/// The config as the window last saw it.
pub fn config(cx: &App) -> &Config {
    &cx.global::<AppConfig>().0
}

/// Re-reads the config from the core after a call that changed it (profile switch, open repo).
pub fn reload_config(cx: &mut App) {
    let config = core(cx).config();
    let before = (config.global.ui_theme.clone(), config.global.ui_zoom, config.global.editor_font_size);
    let old = cx.global::<AppConfig>().0.global.clone();
    let forge_before = forge_print(&cx.global::<AppConfig>().0);
    let forge_after = forge_print(&config);
    cx.set_global(AppConfig(config));
    if (old.ui_theme, old.ui_zoom, old.editor_font_size) != before {
        crate::theme::apply(cx);
    }
    // A profile's forge or host changed, or another profile answers now: the open
    // repositories' pull requests are read again.
    if forge_before != forge_after {
        cx.defer(crate::app::reload_reviews);
    }
    cx.refresh_windows();
}

fn forge_print(c: &Config) -> String {
    let profiles: Vec<String> = c.profiles.iter().map(|p| format!("{}:{:?}:{}", p.id, p.forge, p.host)).collect();
    let repos: std::collections::BTreeMap<_, _> = c.repo_profiles.iter().collect();
    format!("{:?}|{}|{:?}", c.active_profile, profiles.join(","), repos)
}

/// Changes and persists the config (synchronously: it is a small JSON write), then re-renders.
pub fn update_config(cx: &mut App, f: impl FnOnce(&mut Config)) -> Result<(), String> {
    let result = core(cx).update_config(f);
    reload_config(cx);
    result
}
