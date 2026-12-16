//! The command surface (`commands.rs`) where it does more than delegate:
//! opening a repository records it, closing forgets it, a search streams
//! through its callback.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use gitnoob_core::commands;
use gitnoob_core::search::{Event, SearchOptions};
use gitnoob_core::state::AppState;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A throwaway folder holding a repository and a config dir, removed at the end.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("gitnoob-commands-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        let sandbox = Sandbox { dir };
        sandbox.git(&["init", "-q", "-b", "main"]);
        sandbox.git(&["config", "user.name", "Test"]);
        sandbox.git(&["config", "user.email", "test@example.com"]);
        sandbox.git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(sandbox.repo().join("a.txt"), "needle in a haystack\n").unwrap();
        sandbox.git(&["add", "a.txt"]);
        sandbox.git(&["commit", "-q", "-m", "first"]);
        sandbox
    }

    fn repo(&self) -> PathBuf {
        self.dir.join("repo")
    }

    fn state(&self) -> AppState {
        AppState::new(self.dir.join("config"))
    }

    fn git(&self, args: &[&str]) {
        let status = Command::new("git").args(args).current_dir(self.repo()).status().unwrap();
        assert!(status.success(), "git {args:?} failed");
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn canonical(path: &Path) -> String {
    gitnoob_core::state::discover_workdir(path).unwrap().to_string_lossy().into_owned()
}

#[test]
fn opening_a_repository_records_it_as_a_tab_and_a_recent() {
    let sandbox = Sandbox::new();
    let state = sandbox.state();
    // A folder inside the work tree opens the work tree.
    std::fs::create_dir_all(sandbox.repo().join("sub")).unwrap();
    let info = commands::open_repo(
        &state,
        sandbox.repo().join("sub").to_string_lossy().into_owned(),
        None,
        None,
    )
    .unwrap();
    let root = canonical(&sandbox.repo());
    assert_eq!(info.path.trim_end_matches('/'), root);
    assert_eq!(state.path().unwrap().to_string_lossy(), root);

    let config = state.config();
    let profile = config.active().unwrap();
    assert!(profile.projects.iter().any(|p| p.path == root));
    assert!(profile.recents.iter().any(|p| p.path == root));
    assert_eq!(profile.active_project.as_deref(), Some(root.as_str()));

    // Closing the tab forgets it and lets go of the path.
    let config = commands::project_close(&state, root.clone()).unwrap();
    assert!(!config.active().unwrap().projects.iter().any(|p| p.path == root));
    assert!(state.path().is_err());
}

#[test]
fn opening_without_recording_leaves_the_tabs_alone() {
    let sandbox = Sandbox::new();
    let state = sandbox.state();
    commands::open_repo(&state, sandbox.repo().to_string_lossy().into_owned(), Some(false), None)
        .unwrap();
    let config = state.config();
    let profile = config.active().unwrap();
    assert!(profile.projects.is_empty());
    assert!(profile.recents.is_empty());
}

#[test]
fn opening_a_folder_that_is_not_a_repository_says_so() {
    let sandbox = Sandbox::new();
    let state = sandbox.state();
    let plain = sandbox.dir.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let error = commands::open_repo(&state, plain.to_string_lossy().into_owned(), None, None)
        .unwrap_err();
    assert!(error.contains("not inside a Git repository"), "{error}");
}

#[test]
fn a_text_search_streams_its_hits_through_the_callback() {
    let sandbox = Sandbox::new();
    let state = sandbox.state().pinned_to(PathBuf::from(canonical(&sandbox.repo())));
    let (tx, rx) = mpsc::channel();
    commands::search_text(&state, "needle".into(), SearchOptions::default(), 1, move |event| {
        let _ = tx.send(event);
    })
    .unwrap();
    let mut files = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("the search finished") {
            Event::Hits(hits) => files.push(hits.path),
            Event::Done(done) => {
                assert_eq!(done.matches, 1);
                break;
            }
        }
    }
    assert_eq!(files, vec!["a.txt".to_string()]);
}

#[test]
fn the_update_check_stays_quiet_when_switched_off() {
    let sandbox = Sandbox::new();
    let state = sandbox.state();
    state.update_config(|config| config.global.check_updates = false).unwrap();
    // No network: switched off, it does not ask.
    assert!(commands::check_update(&state, None).unwrap().is_none());
}
