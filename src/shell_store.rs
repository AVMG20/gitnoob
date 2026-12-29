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
    /// "branches" | "files"
    pub sidebar_mode: String,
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
            closed_sections: ["tags".to_string()].into_iter().collect(),
            closed_folders: BTreeSet::new(),
            section_heights: BTreeMap::new(),
            hidden_branches: BTreeMap::new(),
            tree_show_ignored: true,
            tree_compact: true,
            scratches_open: false,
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
