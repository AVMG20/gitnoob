//! Scratch files: one folder next to the settings, the same from every project.

use std::path::{Path, PathBuf};

use gitnoob_core::scratch;
use gitnoob_core::state::AppState;

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gitnoob-scratch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
    fn state(&self) -> AppState {
        AppState::new(self.0.clone())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn made_numbered_listed_renamed_and_deleted() {
    let folder = Folder::new("life");
    let state = folder.state();
    // Nothing yet, and looking does not make the folder.
    assert_eq!(scratch::list(&state).unwrap(), Vec::<String>::new());
    assert!(!scratch::folder(&state).exists());

    assert_eq!(scratch::create(&state, "scratch.json").unwrap(), "scratch.json");
    assert_eq!(scratch::create(&state, "scratch.json").unwrap(), "scratch_1.json");
    assert_eq!(scratch::create(&state, " Alpha.md ").unwrap(), "Alpha.md");
    std::fs::write(scratch::folder(&state).join(".DS_Store"), "x").unwrap();
    assert_eq!(scratch::list(&state).unwrap(), ["Alpha.md", "scratch.json", "scratch_1.json"]);

    // A taken name is refused, not written over.
    assert!(scratch::rename(&state, "scratch.json", "Alpha.md").is_err());
    assert_eq!(scratch::rename(&state, "scratch.json", "answer.json").unwrap(), "answer.json");
    scratch::delete(&state, &["scratch_1.json".into()], false).unwrap();
    assert_eq!(scratch::list(&state).unwrap(), ["Alpha.md", "answer.json"]);
}

#[test]
fn the_same_from_every_project_and_saved_against_its_hash() {
    let folder = Folder::new("shared");
    let state = folder.state();
    let (a, b) = (state.pinned_to("/repo/a".into()), state.pinned_to("/repo/b".into()));
    let name = scratch::create(&a, "scratch.json").unwrap();

    let read = scratch::read(&b, &name).unwrap();
    assert_eq!((read.text.as_str(), read.readonly.as_deref()), ("", None));
    let hash = scratch::write(&b, &name, "{\"a\": 1}\n", Some(&read.hash), None).unwrap();
    assert_eq!(scratch::read(&a, &name).unwrap().text, "{\"a\": 1}\n");

    // The other project's editor still holds the empty file: its save is refused.
    let refused = scratch::write(&a, &name, "mine", Some(&read.hash), None).unwrap_err();
    assert!(refused.starts_with("Conflict"), "{refused}");
    scratch::write(&a, &name, "mine", Some(&hash), None).unwrap();
}

#[test]
fn stays_inside_its_folder() {
    let folder = Folder::new("inside");
    let state = folder.state();
    for name in ["../out.txt", "a/b.txt", "a\\b.txt", "..", "", "/etc/hosts"] {
        assert!(scratch::create(&state, name).is_err(), "{name:?}");
    }
    std::fs::write(folder.0.join("config-like.json"), "keep").unwrap();
    assert!(scratch::read(&state, "../config-like.json").is_err());
    assert!(scratch::delete(&state, &["../config-like.json".into()], false).is_err());
    assert!(Path::new(&folder.0.join("config-like.json")).exists());
}
