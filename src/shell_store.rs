//! Window-only state the Vue app kept in the browser's localStorage (pane sizes, open sidebar
//! sections, closed branch folders, dimmed branches, Files tree options, search toggles,
//! activity log). Saved as `ui-state.json` next to `config.json`, so the shared config format
//! stays exactly as the core writes it. OWNER: shell agent.
use gpui::{App, Global};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct UiState {
    pub sidebar_width: f32,
    pub right_width: f32,
    /// The file list beside a review's diff (design px); 0 = from the pane's width.
    pub review_files_width: f32,
    pub sidebar_hidden: bool,
    pub right_hidden: bool,
    /// "branches" | "files", in every project while `Global::shared_sidebar_tab` is on. Read it
    /// through `sidebar_mode()`.
    pub sidebar_mode: String,
    /// The same per repository root, for when that setting is off. A project not in here shows
    /// `sidebar_mode`.
    pub sidebar_modes: BTreeMap<String, String>,
    /// Names given to projects, per repository root. One not in here is called after its folder.
    /// Read it through `project_name()`.
    pub project_names: BTreeMap<String, String>,
    /// Sidebar sections that are collapsed ("locals", "remotes", "tags", ...).
    pub closed_sections: BTreeSet<String>,
    /// Sidebar section heights (px, used as weights: open sections share the height in these
    /// proportions); empty = the defaults.
    pub section_heights: BTreeMap<String, f32>,
    /// Closed branch folders, "local:feature" / "remote:origin:feature" / "remote:origin".
    pub closed_folders: BTreeSet<String>,
    /// Dimmed branches per repository root.
    pub hidden_branches: BTreeMap<String, Vec<String>>,
    /// Files tree: show ignored files, compact folders, file icons by type.
    pub tree_show_ignored: bool,
    pub tree_compact: bool,
    /// The Scratches folder at the end of the Files tree is open (in every project).
    pub scratches_open: bool,
    /// How much of the Files tree's height the open Scratches folder may take (0 to 1).
    pub scratches_share: f32,
    /// The ending the last scratch was made with, offered first for the next.
    pub scratch_ext: String,
    /// Search window toggles.
    pub search_case: bool,
    pub search_word: bool,
    pub search_regex: bool,
    pub search_ignored: bool,
    pub search_deps: bool,
    pub search_changed: bool,
    /// Recent files per repository root (newest first).
    pub recent_files: BTreeMap<String, Vec<String>>,
    /// Commands typed into "Run git command" (newest last).
    pub typed_commands: Vec<String>,
    /// Commit graph columns (widths in design px, visibility).
    pub graph_columns: GraphColumns,
    /// A changed file opens in File mode (the editor with change bars) instead of Diff.
    pub open_changes_as_file: bool,
    /// The blame column stays on for every file opened in File mode.
    pub blame: bool,
    /// Diffs open side by side.
    pub diff_split: bool,
    /// Changed-file lists show a folder tree instead of full paths.
    pub changes_tree: bool,
    /// Unfinished commit messages by "repo root \0 branch" (dropped after 30 days).
    pub commit_drafts: BTreeMap<String, CommitDraft>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub struct GraphColumns {
    pub refs: f32,
    /// The graph column's width cap (design px); 0 fits every lane. Lanes past it are cut off.
    pub graph: f32,
    pub author: f32,
    pub date: f32,
    pub show_refs: bool,
    pub show_author: bool,
    pub show_date: bool,
}

impl Default for GraphColumns {
    fn default() -> Self {
        GraphColumns { refs: 150., graph: 0., author: 140., date: 96., show_refs: true, show_author: true, show_date: true }
    }
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct CommitDraft {
    pub message: String,
    /// Unix seconds of the last edit.
    pub at: u64,
}

const DRAFT_TTL_SECS: u64 = 30 * 24 * 60 * 60;

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Default for UiState {
    fn default() -> Self {
        UiState {
            sidebar_width: 260.,
            right_width: 340.,
            review_files_width: 0.,
            sidebar_hidden: false,
            right_hidden: false,
            sidebar_mode: "branches".into(),
            sidebar_modes: BTreeMap::new(),
            project_names: BTreeMap::new(),
            closed_sections: ["tags".to_string()].into_iter().collect(),
            closed_folders: BTreeSet::new(),
            section_heights: BTreeMap::new(),
            hidden_branches: BTreeMap::new(),
            tree_show_ignored: true,
            tree_compact: true,
            scratches_open: false,
            scratches_share: 0.3,
            scratch_ext: String::new(),
            search_case: false,
            search_word: false,
            search_regex: false,
            search_ignored: false,
            search_deps: false,
            search_changed: false,
            recent_files: BTreeMap::new(),
            typed_commands: Vec::new(),
            graph_columns: GraphColumns::default(),
            open_changes_as_file: false,
            blame: false,
            diff_split: false,
            changes_tree: false,
            commit_drafts: BTreeMap::new(),
        }
    }
}

impl UiState {
    fn sidebar_mode_of(&self, root: &str, shared: bool) -> &'static str {
        let own = if shared { None } else { self.sidebar_modes.get(root) };
        if own.unwrap_or(&self.sidebar_mode) == "files" { "files" } else { "branches" }
    }

    fn set_sidebar_mode_of(&mut self, root: &str, shared: bool, mode: &str) {
        if shared {
            self.sidebar_mode = mode.to_string();
        } else {
            self.sidebar_modes.insert(root.to_string(), mode.to_string());
        }
    }

    fn project_name_of(&self, root: &str) -> String {
        self.project_names.get(root).cloned().unwrap_or_else(|| folder_name(root))
    }

    fn set_project_name_of(&mut self, root: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() || name == folder_name(root) {
            self.project_names.remove(root);
        } else {
            self.project_names.insert(root.to_string(), name.to_string());
        }
    }
}

struct Store {
    path: PathBuf,
    state: UiState,
}
impl Global for Store {}

pub fn init(cx: &mut App) {
    let dir = crate::state::core(cx).config_dir();
    let path = dir.join("ui-state.json");
    let mut state: UiState = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let now = now_secs();
    state.commit_drafts.retain(|_, d| !d.message.trim().is_empty() && now.saturating_sub(d.at) < DRAFT_TTL_SECS);
    crate::changes_list::set_tree_mode(state.changes_tree);
    crate::diff_view::set_split_default(state.diff_split);
    cx.set_global(Store { path, state });
}

/// The kept commit message for `key`, if any.
pub fn draft(cx: &App, key: &str) -> Option<String> {
    get(cx).commit_drafts.get(key).map(|d| d.message.clone()).filter(|m| !m.trim().is_empty())
}

/// Keeps (or with an empty message drops) the commit message for `key`.
pub fn set_draft(cx: &mut App, key: &str, message: &str) {
    let key = key.to_string();
    let message = message.to_string();
    update(cx, move |s| {
        if message.trim().is_empty() {
            s.commit_drafts.remove(&key);
        } else {
            s.commit_drafts.insert(key, CommitDraft { message, at: now_secs() });
        }
    });
}

pub fn get(cx: &App) -> &UiState {
    &cx.global::<Store>().state
}

/// Changes and saves the UI state.
pub fn update(cx: &mut App, f: impl FnOnce(&mut UiState)) {
    let store = cx.global_mut::<Store>();
    f(&mut store.state);
    if let Ok(json) = serde_json::to_string_pretty(&store.state) {
        let tmp = store.path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &store.path);
        }
    }
}

/// The sidebar tab `root` shows: "branches" or "files".
pub fn sidebar_mode(cx: &App, root: &str) -> &'static str {
    get(cx).sidebar_mode_of(root, crate::state::config(cx).global.shared_sidebar_tab)
}

/// Shows sidebar tab `mode` in `root`, or in every project when they share it.
pub fn set_sidebar_mode(cx: &mut App, root: &str, mode: &str) {
    let shared = crate::state::config(cx).global.shared_sidebar_tab;
    update(cx, |s| s.set_sidebar_mode_of(root, shared, mode));
}

/// The name of the folder at `root`.
pub fn folder_name(root: &str) -> String {
    std::path::Path::new(root).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What the project at `root` is called in the app: the name it was given, else its folder's.
pub fn project_name(cx: &App, root: &str) -> String {
    get(cx).project_name_of(root)
}

/// Calls the project at `root` `name`; empty or the folder's own name undoes that.
pub fn set_project_name(cx: &mut App, root: &str, name: &str) {
    update(cx, |s| s.set_project_name_of(root, name));
}

/// Remembers `path` as recently opened in `repo`.
pub fn touch_recent_file(cx: &mut App, repo: &str, path: &str) {
    let (repo, path) = (repo.to_string(), path.to_string());
    update(cx, move |s| {
        let list = s.recent_files.entry(repo).or_default();
        list.retain(|p| *p != path);
        list.insert(0, path);
        list.truncate(50);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_sidebar_tab_is_the_same_in_every_project() {
        let mut s = UiState::default();
        s.set_sidebar_mode_of("/a", true, "files");
        assert_eq!(s.sidebar_mode_of("/a", true), "files");
        assert_eq!(s.sidebar_mode_of("/b", true), "files");
        assert!(s.sidebar_modes.is_empty());
    }

    #[test]
    fn a_sidebar_tab_per_project_leaves_the_others_alone() {
        let mut s = UiState::default();
        s.set_sidebar_mode_of("/a", false, "files");
        assert_eq!(s.sidebar_mode_of("/a", false), "files");
        assert_eq!(s.sidebar_mode_of("/b", false), "branches");
        // Kept across a restart.
        let s: UiState = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(s.sidebar_mode_of("/a", false), "files");
    }

    #[test]
    fn a_project_without_a_sidebar_tab_of_its_own_starts_with_the_shared_one() {
        let mut s = UiState::default();
        s.set_sidebar_mode_of("/a", true, "files");
        s.set_sidebar_mode_of("/a", false, "branches");
        assert_eq!(s.sidebar_mode_of("/a", false), "branches");
        assert_eq!(s.sidebar_mode_of("/b", false), "files");
    }

    #[test]
    fn a_renamed_project_keeps_its_name_until_it_is_undone() {
        let mut s = UiState::default();
        assert_eq!(s.project_name_of("/code/shop-m2"), "shop-m2");
        s.set_project_name_of("/code/shop-m2", "  The shop ");
        assert_eq!(s.project_name_of("/code/shop-m2"), "The shop");
        // Another folder of the same name is another project.
        assert_eq!(s.project_name_of("/old/shop-m2"), "shop-m2");
        // Kept across a restart.
        let mut s: UiState = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(s.project_name_of("/code/shop-m2"), "The shop");
        for undo in ["", "shop-m2"] {
            s.set_project_name_of("/code/shop-m2", "The shop");
            s.set_project_name_of("/code/shop-m2", undo);
            assert_eq!(s.project_name_of("/code/shop-m2"), "shop-m2");
            assert!(s.project_names.is_empty());
        }
    }
}
