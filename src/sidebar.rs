//! Sidebar: Branches (local branches with ahead/behind, gone upstreams, trunk, solo; remotes;
//! pull requests; tags; stashes; worktrees; submodules; Git LFS) or the Files tree. Filter,
//! keyboard navigation, context menus for everything, drag a branch / commit / stash onto a
//! branch (`ops::drop_on_branch`). OWNER: shell agent.
use crate::actions::*;
use crate::assets::Lucide;
use crate::file_tree::FileTree;
use crate::ops::{self, Dropped};
use crate::project::Project;
use crate::shell_dialogs::copy;
use crate::shell_fuzzy;
use crate::shell_menu;
use crate::shell_store;
use crate::shell_widgets::{icon_button, segmented};
use crate::state;
use crate::theme::{u, ui};
use crate::views::{CenterItem, DragBranch, DragCommit};
use gitnoob_core::commands as cmd;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState, MoveDown};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, IconName, h_flex, v_flex};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

const INDENT: f32 = 14.;
const BASE_PAD: f32 = 10.;
const ROW_H: f32 = 30.;

/// A section's default height weight (px): branches and remotes get most of the room.
fn default_height(id: &str) -> f32 {
    match id {
        "locals" => 320.,
        "remotes" => 240.,
        _ => 120.,
    }
}

/// One sidebar section in `rows`: its header row and the rows under it (`start..end`).
#[derive(Clone, Copy)]
struct Span {
    id: &'static str,
    header: usize,
    start: usize,
    end: usize,
}

/// A press on the edge between two sections: (upper, lower, pointer y, their heights then).
#[derive(Clone, Copy)]
struct SectionGrab {
    upper: &'static str,
    lower: &'static str,
    y: Pixels,
    hu: f32,
    hl: f32,
}

/// Drag payload: a stash row.
#[derive(Clone, Debug)]
pub struct DragStash {
    pub index: usize,
    pub message: String,
}

/// The floating label shown while dragging something from the sidebar.
pub struct DragLabel(pub SharedString, pub &'static str);
impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        h_flex()
            .h(u(28.))
            .px(u(10.))
            .gap(u(6.))
            .rounded(px(4.))
            .bg(c.popover)
            .border_1()
            .border_color(c.accent)
            .shadow_md()
            .text_size(u(13.))
            .text_color(c.text)
            .child(Icon::new(Lucide(self.1)).size(u(13.)).text_color(c.muted))
            .child(self.0.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Section(&'static str),
    Folder(String),
    Local(String),
    RemoteHeader(String),
    Remote(String),
    Review(i64),
    /// The note under the reviews section: connect a token, or what went wrong (retry).
    ReviewNote,
    Tag(String),
    Stash(usize),
    Worktree(String),
    Submodule(String),
    Lfs,
    Empty(&'static str),
    More,
}

#[derive(Clone)]
enum Kind {
    Section { count: usize, add: Option<&'static str> },
    Folder { closed: bool },
    /// `elsewhere`: (name, path) of the other worktree that has it checked out.
    Local { head: bool, ahead: usize, behind: usize, upstream: Option<String>, gone: Option<String>, trunk: bool, dim: bool, oid: String, elsewhere: Option<(String, String)> },
    RemoteHeader { closed: bool, count: usize },
    Remote { oid: String, trunk: bool, dim: bool },
    Review { draft: bool, current: bool, author: String, checks: Option<String> },
    /// `retry`: the forge failed (click reads again); else no token (click opens settings).
    Note { retry: bool },
    Tag { oid: String, annotated: bool },
    Stash { branch: Option<String>, when: i64, oid: String, files: usize },
    /// `missing`: its folder is gone (git still holds its branch until a prune).
    Worktree { current: bool, main: bool, branch: Option<String>, path: String, missing: bool },
    Submodule { state: gitnoob_core::submodule::State, abs: String },
    Lfs { installed: bool },
    Empty,
    More,
}

#[derive(Clone)]
struct Row {
    key: Key,
    depth: usize,
    label: SharedString,
    positions: Vec<usize>,
    kind: Kind,
}

pub struct Sidebar {
    project: Entity<Project>,
    files: Entity<FileTree>,
    filter: Entity<InputState>,
    query: String,
    rows: Arc<Vec<Row>>,
    selected: Option<Key>,
    /// Stashes ⌘-clicked for "apply several".
    picked_stashes: HashSet<usize>,
    /// Local branches picked with ⌘/Ctrl- or Shift-click, for the menu that acts on all of them;
    /// `pick_anchor` is where a Shift-click range starts.
    picked: Vec<String>,
    pick_anchor: Option<String>,
    remote_budget: usize,
    focus_handle: FocusHandle,
    /// One scroll per section; `heights` the sections' weights (px, from `ui-state.json`),
    /// `measured` their laid-out list heights, `edges` whether an edge is held.
    scrolls: HashMap<&'static str, UniformListScrollHandle>,
    heights: HashMap<String, f32>,
    measured: Rc<RefCell<HashMap<&'static str, f32>>>,
    edges: HashMap<&'static str, Rc<Cell<bool>>>,
    grab: Option<SectionGrab>,
    _subs: Vec<Subscription>,
}

impl Sidebar {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches, tags, stashes…"));
        let files = cx.new(|cx| FileTree::new(project.clone(), window, cx));
        let subs = vec![
            cx.observe(&project, |this, _, cx| {
                this.rebuild(cx);
                cx.notify();
            }),
            cx.subscribe_in(&filter, window, |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.query = input.read(cx).value().trim().to_string();
                    this.remote_budget = 200;
                    this.rebuild(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(row) = this.rows.iter().find(|r| matches!(r.key, Key::Local(_) | Key::Remote(_) | Key::Tag(_))).cloned() {
                        this.selected = Some(row.key.clone());
                        this.activate(&row, false, window, cx);
                    }
                }
                _ => {}
            }),
        ];
        let mut this = Sidebar {
            project,
            files,
            filter,
            query: String::new(),
            rows: Arc::new(Vec::new()),
            selected: None,
            picked_stashes: HashSet::new(),
            picked: Vec::new(),
            pick_anchor: None,
            remote_budget: 200,
            focus_handle: cx.focus_handle(),
            scrolls: HashMap::new(),
            heights: shell_store::get(cx).section_heights.clone().into_iter().collect(),
            measured: Rc::new(RefCell::new(HashMap::new())),
            edges: HashMap::new(),
            grab: None,
            _subs: subs,
        };
        this.rebuild(cx);
        this
    }

    /// "branches" or "files". Not kept here: projects may share it.
    fn mode(&self, cx: &App) -> &'static str {
        shell_store::sidebar_mode(cx, &self.project.read(cx).root.to_string_lossy())
    }

    fn keep_mode(&self, mode: &str, cx: &mut App) {
        let root = self.project.read(cx).root.to_string_lossy().into_owned();
        shell_store::set_sidebar_mode(cx, &root, mode);
    }

    pub fn set_mode(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_mode(mode, cx);
        if mode == "files" {
            self.files.update(cx, |f, cx| f.focus(window, cx));
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// Debug (screenshots): selects the local branch `name` and focuses the list.
    #[cfg(debug_assertions)]
    pub fn debug_select(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(Key::Local(name.to_string()));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn reveal_in_files(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_mode("files", cx);
        let path = path.to_string();
        self.files.update(cx, |f, cx| f.reveal(&path, window, cx));
        cx.notify();
    }

    /// The open reviews the project read (empty when it has none or could not read them).
    fn reviews<'a>(&self, cx: &'a App) -> &'a [gitnoob_core::forge::Review] {
        match &self.project.read(cx).reviews {
            crate::project::Reviews::Loaded(list) => list.as_slice(),
            _ => &[],
        }
    }

    // ---------------------------------------------------------------------------- rows

    fn matches(&self, text: &str) -> Option<Vec<usize>> {
        if self.query.is_empty() {
            return Some(Vec::new());
        }
        shell_fuzzy::contains(&self.query, text).map(|(_, p)| p)
    }

    fn rebuild(&mut self, cx: &App) {
        let p = self.project.read(cx);
        let store = shell_store::get(cx);
        let closed = &store.closed_sections;
        let folders = &store.closed_folders;
        let root = p.root.to_string_lossy().into_owned();
        let hidden: HashSet<String> = store.hidden_branches.get(&root).cloned().unwrap_or_default().into_iter().collect();
        let searching = !self.query.is_empty();
        let trunk = p.trunk.clone();
        let solo: HashSet<String> = p.solo.iter().cloned().collect();
        let soloing = !solo.is_empty();
        let mut rows: Vec<Row> = Vec::new();
        let refs = p.refs.clone();

        let section = |rows: &mut Vec<Row>, id: &'static str, label: &str, count: usize, add: Option<&'static str>| -> bool {
            rows.push(Row { key: Key::Section(id), depth: 0, label: label.to_string().into(), positions: Vec::new(), kind: Kind::Section { count, add } });
            searching || !closed.contains(id)
        };

        // Local branches.
        if let Some(refs) = &refs {
            let mut locals: Vec<_> = refs.locals.iter().filter_map(|b| self.matches(&b.name).map(|pos| (b, pos))).collect();
            locals.sort_by(|a, b| (Some(&b.0.name) == trunk.as_ref()).cmp(&(Some(&a.0.name) == trunk.as_ref())).then(a.0.name.cmp(&b.0.name)));
            if section(&mut rows, "locals", "Branches", locals.len(), Some("branch")) {
                shelve(&mut rows, locals.iter().map(|(b, pos)| (b.name.clone(), pos.clone())).collect(), "local", 1, folders, searching, |name, label, pos, depth| {
                    let b = locals.iter().find(|(b, _)| b.name == name).map(|(b, _)| *b).unwrap();
                    let full = format!("refs/heads/{name}");
                    Row {
                        key: Key::Local(name.clone()),
                        depth,
                        label,
                        positions: pos,
                        kind: Kind::Local {
                            head: b.is_head,
                            ahead: b.ahead,
                            behind: b.behind,
                            upstream: b.upstream.clone(),
                            gone: b.gone.clone(),
                            trunk: trunk.as_deref() == Some(name.as_str()),
                            dim: hidden.contains(&name) || (soloing && !solo.contains(&full)),
                            oid: b.oid.clone(),
                            elsewhere: p.worktrees.iter().find(|w| !w.is_current && w.branch.as_deref() == Some(name.as_str())).map(|w| (w.name.clone(), w.path.clone())),
                        },
                    }
                });
                if locals.is_empty() {
                    rows.push(empty_row("locals", if searching { "No matching branches" } else { "No branches yet" }));
                }
            }

            // Remotes, grouped by remote.
            let mut groups: Vec<(String, Vec<(&gitnoob_core::refs::RemoteBranch, Vec<usize>)>)> = Vec::new();
            for remote in p.remotes.iter() {
                groups.push((remote.clone(), Vec::new()));
            }
            for b in &refs.remotes {
                let Some(pos) = self.matches(&b.name) else { continue };
                match groups.iter_mut().find(|(r, _)| *r == b.remote) {
                    Some((_, list)) => list.push((b, pos)),
                    None => groups.push((b.remote.clone(), vec![(b, pos)])),
                }
            }
            if searching {
                groups.retain(|(_, l)| !l.is_empty());
            }
            let total: usize = groups.iter().map(|(_, l)| l.len()).sum();
            if section(&mut rows, "remotes", "Remotes", total, Some("remote")) {
                let mut budget = self.remote_budget;
                for (remote, mut list) in groups {
                    let key = format!("remote:{remote}");
                    let shut = !searching && folders.contains(&key);
                    rows.push(Row {
                        key: Key::RemoteHeader(remote.clone()),
                        depth: 1,
                        label: remote.clone().into(),
                        positions: Vec::new(),
                        kind: Kind::RemoteHeader { closed: shut, count: list.len() },
                    });
                    if shut {
                        continue;
                    }
                    let pin = trunk.as_ref().map(|t| t.strip_prefix(&format!("{remote}/")).unwrap_or(t).to_string());
                    list.sort_by(|a, b| (Some(&b.0.name) == pin.as_ref()).cmp(&(Some(&a.0.name) == pin.as_ref())).then(a.0.name.cmp(&b.0.name)));
                    let take = list.len().min(budget);
                    budget -= take;
                    let short: Vec<(String, Vec<usize>)> = list.iter().take(take).map(|(b, pos)| (b.name.clone(), pos.clone())).collect();
                    shelve(&mut rows, short, &key, 2, folders, searching, |name, label, pos, depth| {
                        let full = format!("{remote}/{name}");
                        let b = list.iter().find(|(b, _)| b.name == name).map(|(b, _)| *b);
                        Row {
                            key: Key::Remote(full.clone()),
                            depth,
                            label,
                            positions: pos,
                            kind: Kind::Remote {
                                oid: b.map(|b| b.oid.clone()).unwrap_or_default(),
                                trunk: trunk.as_deref() == Some(full.as_str()),
                                dim: soloing && !solo.contains(&format!("refs/remotes/{full}")),
                            },
                        }
                    });
                    if budget == 0 {
                        rows.push(Row { key: Key::More, depth: 2, label: "Show more…".into(), positions: Vec::new(), kind: Kind::More });
                        break;
                    }
                }
                if total == 0 && p.remotes.is_empty() {
                    rows.push(empty_row("remotes", "No remotes"));
                }
            }
        }

        // Pull / merge requests: whenever the remote is on GitHub or GitLab.
        {
            use crate::project::Reviews;
            let label = p.reviews_label();
            match &p.reviews {
                Reviews::Loaded(all) => {
                    let mut list: Vec<_> = all.iter().filter(|r| self.matches(&format!("{} {} {}", p.review_ref(r.number), r.title, r.source_branch)).is_some()).collect();
                    // The checked-out branch's first, then ready ones, drafts last.
                    list.sort_by_key(|r| (!r.is_current, r.draft));
                    if section(&mut rows, "reviews", label, list.len(), Some("review")) {
                        for r in &list {
                            rows.push(Row {
                                key: Key::Review(r.number),
                                depth: 1,
                                label: format!("{} {}", p.review_ref(r.number), r.title).into(),
                                positions: Vec::new(),
                                kind: Kind::Review { draft: r.draft, current: r.is_current, author: r.author.clone(), checks: r.checks.clone() },
                            });
                        }
                        if list.is_empty() {
                            rows.push(empty_row("reviews", if searching { "No matching reviews" } else if label == "Merge requests" { "No open merge requests" } else { "No open pull requests" }));
                        }
                    }
                }
                Reviews::NoToken { unreadable } if !searching => {
                    let forge = if label == "Merge requests" { "GitLab" } else { "GitHub" };
                    if section(&mut rows, "reviews", label, 0, None) {
                        let text = if *unreadable { "Token unreadable: enter it again in Settings".to_string() } else { format!("Connect {forge} in Settings") };
                        rows.push(Row { key: Key::ReviewNote, depth: 1, label: text.into(), positions: Vec::new(), kind: Kind::Note { retry: false } });
                    }
                }
                Reviews::Failed(e) if !searching => {
                    if section(&mut rows, "reviews", label, 0, None) {
                        rows.push(Row { key: Key::ReviewNote, depth: 1, label: e.lines().next().unwrap_or("").to_string().into(), positions: Vec::new(), kind: Kind::Note { retry: true } });
                    }
                }
                _ => {}
            }
        }

        // Tags.
        if let Some(refs) = &refs {
            let mut tags: Vec<_> = refs.tags.iter().filter_map(|t| self.matches(&t.name).map(|pos| (t, pos))).collect();
            tags.sort_by(|a, b| b.0.when.cmp(&a.0.when).then(a.0.name.cmp(&b.0.name)));
            if section(&mut rows, "tags", "Tags", tags.len(), Some("tag")) {
                for (t, pos) in tags {
                    rows.push(Row { key: Key::Tag(t.name.clone()), depth: 1, label: t.name.clone().into(), positions: pos, kind: Kind::Tag { oid: t.oid.clone(), annotated: t.annotated } });
                }
            }
        }

        // Stashes.
        let stashes: Vec<_> = p.stashes.iter().filter_map(|s| self.matches(&format!("{} {}", s.message, s.branch.clone().unwrap_or_default())).map(|_| s)).collect();
        if section(&mut rows, "stashes", "Stashes", stashes.len(), Some("stash")) {
            for s in stashes {
                rows.push(Row {
                    key: Key::Stash(s.index),
                    depth: 1,
                    label: s.message.clone().into(),
                    positions: Vec::new(),
                    kind: Kind::Stash { branch: s.branch.clone(), when: s.time, oid: s.oid.clone(), files: s.files },
                });
            }
            if p.stashes.is_empty() {
                rows.push(empty_row("stashes", "No stashes"));
            }
        }

        // Worktrees (only when there is more than the main one).
        if p.worktrees.len() > 1 {
            let list: Vec<_> = p.worktrees.iter().filter_map(|w| self.matches(&format!("{} {}", w.name, w.branch.clone().unwrap_or_default())).map(|_| w)).collect();
            if section(&mut rows, "worktrees", "Worktrees", list.len(), Some("worktree")) {
                for w in list {
                    rows.push(Row {
                        key: Key::Worktree(w.path.clone()),
                        depth: 1,
                        label: w.name.clone().into(),
                        positions: Vec::new(),
                        kind: Kind::Worktree { current: w.is_current, main: w.is_main, branch: w.branch.clone(), path: w.path.clone(), missing: w.prunable },
                    });
                }
            }
        }

        // Submodules.
        if !p.submodules.is_empty() {
            let list: Vec<_> = p.submodules.iter().filter_map(|s| self.matches(&s.path).map(|pos| (s, pos))).collect();
            if section(&mut rows, "submodules", "Submodules", list.len(), Some("submodule")) {
                for (s, pos) in list {
                    rows.push(Row { key: Key::Submodule(s.path.clone()), depth: 1, label: s.path.clone().into(), positions: pos, kind: Kind::Submodule { state: s.state, abs: s.abs.clone() } });
                }
            }
        }

        // Git LFS.
        if let Some(lfs) = &p.lfs
            && lfs.in_use
            && !searching
        {
            rows.push(Row {
                key: Key::Lfs,
                depth: 0,
                label: if lfs.installed { "Git LFS".into() } else { "Git LFS is not installed".into() },
                positions: Vec::new(),
                kind: Kind::Lfs { installed: lfs.installed },
            });
        }

        // Picks that are no longer listed (deleted, filtered out) drop out.
        self.picked.retain(|n| rows.iter().any(|r| matches!(&r.key, Key::Local(k) if k == n)));
        self.rows = Arc::new(rows);
    }

    // ---------------------------------------------------------------------------- actions

    fn toggle_section(&mut self, id: &'static str, cx: &mut Context<Self>) {
        shell_store::update(cx, |s| {
            if !s.closed_sections.remove(id) {
                s.closed_sections.insert(id.to_string());
            }
        });
        self.rebuild(cx);
        cx.notify();
    }

    fn toggle_folder(&mut self, key: &str, cx: &mut Context<Self>) {
        let key = key.to_string();
        shell_store::update(cx, |s| {
            if !s.closed_folders.remove(&key) {
                s.closed_folders.insert(key);
            }
        });
        self.rebuild(cx);
        cx.notify();
    }

    /// ⌘/Ctrl-click (`range` false) adds or removes a branch; Shift-click picks every branch
    /// between the anchor and this one. The branch selected before the first pick joins in, as in
    /// Finder.
    fn pick_branch(&mut self, name: &str, prev: Option<&Key>, range: bool) {
        let prev = match prev {
            Some(Key::Local(n)) => Some(n.clone()),
            _ => None,
        };
        if range {
            let locals: Vec<&String> = self.rows.iter().filter_map(|r| if let Key::Local(n) = &r.key { Some(n) } else { None }).collect();
            let from = self.pick_anchor.clone().or(prev).and_then(|a| locals.iter().position(|n| **n == a));
            let to = locals.iter().position(|n| *n == name);
            if let (Some(a), Some(b)) = (from, to) {
                self.picked = locals[a.min(b)..=a.max(b)].iter().map(|n| n.to_string()).collect();
                return;
            }
            self.picked = vec![name.to_string()];
        } else {
            if self.picked.is_empty() {
                if let Some(p) = prev.filter(|p| p != name) {
                    self.picked.push(p);
                }
            }
            match self.picked.iter().position(|n| n == name) {
                Some(i) => {
                    self.picked.remove(i);
                }
                None => self.picked.push(name.to_string()),
            }
        }
        self.pick_anchor = Some(name.to_string());
    }

    /// Dims (or undims) several branches in the list at once.
    fn set_hidden(&mut self, names: &[String], dim: bool, cx: &mut Context<Self>) {
        let root = self.project.read(cx).root.to_string_lossy().into_owned();
        shell_store::update(cx, |s| {
            let list = s.hidden_branches.entry(root.clone()).or_default();
            for n in names {
                let at = list.iter().position(|x| x == n);
                match (dim, at) {
                    (true, None) => list.push(n.clone()),
                    (false, Some(i)) => {
                        list.remove(i);
                    }
                    _ => {}
                }
            }
            if list.is_empty() {
                s.hidden_branches.remove(&root);
            }
        });
        self.rebuild(cx);
        cx.notify();
    }

    /// The menu for several picked branches.
    fn picked_menu(&self, menu: PopupMenu, cx: &mut Context<Self>) -> PopupMenu {
        use shell_menu::item;
        let icon = |n: &'static str| Icon::new(Lucide(n));
        let names = self.picked.clone();
        let n = names.len();
        let root = self.project.read(cx).root.to_string_lossy().into_owned();
        let hidden = shell_store::get(cx).hidden_branches.get(&root).cloned().unwrap_or_default();
        let all_dim = names.iter().all(|x| hidden.contains(x));
        let head = self.project.read(cx).head_branch();
        let doomed: Vec<gitnoob_core::refs::Doomed> = self
            .rows
            .iter()
            .filter_map(|r| match (&r.key, &r.kind) {
                (Key::Local(name), Kind::Local { oid, .. }) if names.contains(name) && Some(name) != head.as_ref() => Some(gitnoob_core::refs::Doomed { name: name.clone(), oid: oid.clone() }),
                _ => None,
            })
            .collect();
        let (w1, w2) = (cx.entity().downgrade(), cx.entity().downgrade());
        let (n1, n2) = (names.clone(), names.clone());
        let project = self.project.clone();
        shell_menu::menu(menu)
            .label(format!("{n} branches"))
            .item(item(if all_dim { format!("Undim {n} in the list") } else { format!("Dim {n} in the list") }).icon(icon(if all_dim { "eye" } else { "eye-off" })).on_click(move |_, _, cx| {
                w1.update(cx, |this, cx| this.set_hidden(&n1, !all_dim, cx)).ok();
            }))
            .item(item("Copy branch names").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, n2.join("\n"), "Branch names")))
            .separator()
            .item(item(format!("Delete {} branches…", doomed.len())).icon(icon("trash-2")).danger().disabled(doomed.is_empty()).on_click(move |_, window, cx| {
                w2.update(cx, |this, _| this.picked.clear()).ok();
                crate::dialogs::delete_branches_dialog(&project, doomed.clone(), window, cx);
            }))
    }

    fn toggle_hidden(&mut self, name: &str, cx: &mut Context<Self>) {
        let root = self.project.read(cx).root.to_string_lossy().into_owned();
        let name = name.to_string();
        shell_store::update(cx, |s| {
            let list = s.hidden_branches.entry(root.clone()).or_default();
            if let Some(i) = list.iter().position(|n| *n == name) {
                list.remove(i);
            } else {
                list.push(name);
            }
            if list.is_empty() {
                s.hidden_branches.remove(&root);
            }
        });
        self.rebuild(cx);
        cx.notify();
    }

    /// Click (`double` = double-click) on a row.
    fn activate(&mut self, row: &Row, double: bool, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.clone();
        match (&row.key, &row.kind) {
            (Key::Section(id), _) => self.toggle_section(id, cx),
            (Key::Folder(k), _) => self.toggle_folder(&k.clone(), cx),
            (Key::RemoteHeader(r), _) => self.toggle_folder(&format!("remote:{r}"), cx),
            (Key::Local(name), Kind::Local { oid, head, .. }) => {
                if double {
                    if !head {
                        ops::checkout(&project, name.clone(), cx);
                    }
                } else {
                    let oid = oid.clone();
                    project.update(cx, |p, cx| p.reveal_commit(oid, cx));
                }
            }
            (Key::Remote(name), Kind::Remote { oid, .. }) => {
                if double {
                    ops::checkout(&project, name.clone(), cx);
                } else {
                    let oid = oid.clone();
                    project.update(cx, |p, cx| p.reveal_commit(oid, cx));
                }
            }
            (Key::Tag(name), Kind::Tag { oid, .. }) => {
                if double {
                    ops::checkout(&project, name.clone(), cx);
                } else {
                    let oid = oid.clone();
                    project.update(cx, |p, cx| p.reveal_commit(oid, cx));
                }
            }
            (Key::Stash(_), Kind::Stash { oid, .. }) => {
                let oid = oid.clone();
                project.update(cx, |p, cx| p.select_commit(Some(oid), cx));
            }
            (Key::Review(n), _) => {
                let n = *n as u64;
                project.update(cx, |p, cx| p.open(CenterItem::Review { number: n }, cx));
            }
            (Key::ReviewNote, Kind::Note { retry }) => {
                if *retry {
                    project.update(cx, |p, cx| p.load_reviews(cx));
                } else {
                    crate::settings_view::open(Some("profiles"), window, cx);
                }
            }
            (Key::Worktree(_), Kind::Worktree { path, current, missing, .. }) => {
                if !current && !missing {
                    let from = project.read(cx).root.clone();
                    crate::app::open_worktree(path.into(), from, window, cx);
                }
            }
            (Key::Submodule(_), Kind::Submodule { abs, state }) => {
                if *state == gitnoob_core::submodule::State::Absent {
                    let path = row.label.to_string();
                    ops::run_msg(&project, &format!("Clone {path}"), cx, move |s| cmd::submodule_update(s, Some(path), Some(false)));
                } else if double {
                    crate::app::open_repo(abs.into(), window, cx);
                }
            }
            (Key::Lfs, _) => {
                ops::run_msg(&project, "Fetch LFS files", cx, |s| cmd::lfs_pull(s, None));
            }
            (Key::More, _) => {
                self.remote_budget += 400;
                self.rebuild(cx);
                cx.notify();
            }
            _ => {}
        }
    }

    fn solo_click(&mut self, full: String, oid: String, cx: &mut Context<Self>) {
        let alone = { let p = self.project.read(cx); p.solo.len() == 1 && p.solo[0] == full };
        self.project.update(cx, |p, cx| {
            p.set_solo(if alone { Vec::new() } else { vec![full] }, cx);
            if !oid.is_empty() {
                p.reveal_commit(oid, cx);
            }
        });
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.rows.clone();
        let sel: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| !matches!(r.kind, Kind::Empty)).map(|(i, _)| i).collect();
        if sel.is_empty() {
            return;
        }
        let cur = self.selected.as_ref().and_then(|k| rows.iter().position(|r| &r.key == k));
        let pos = cur.and_then(|c| sel.iter().position(|i| *i == c));
        let next = match pos {
            None => if delta > 0 { 0 } else { sel.len() - 1 },
            Some(p) => (p as isize + delta).clamp(0, sel.len() as isize - 1) as usize,
        };
        let ix = sel[next];
        self.selected = Some(rows[ix].key.clone());
        if let Some(sp) = self.spans().into_iter().find(|sp| ix >= sp.start && ix < sp.end) {
            self.scrolls.entry(sp.id).or_default().scroll_to_item(ix - sp.start, ScrollStrategy::Top);
        }
        cx.notify();
    }

    /// The sections in `rows` (the Git LFS row, at depth 0 after them, is not one).
    fn spans(&self) -> Vec<Span> {
        let mut out: Vec<Span> = Vec::new();
        for (ix, r) in self.rows.iter().enumerate() {
            match (&r.key, &r.kind) {
                (Key::Section(id), _) => out.push(Span { id, header: ix, start: ix + 1, end: ix + 1 }),
                (Key::Lfs, _) => break,
                _ => {
                    if let Some(last) = out.last_mut() {
                        last.end = ix + 1;
                    }
                }
            }
        }
        out
    }

    fn weight(&self, id: &str) -> f32 {
        self.heights.get(id).copied().unwrap_or_else(|| default_height(id)).max(1.)
    }

    /// The edge between the sections `upper` and `lower` moved, was pressed, released or
    /// double clicked (that resets every section's height).
    fn section_edge(&mut self, upper: &'static str, lower: &'static str, ev: crate::shell_widgets::EdgeEvent, cx: &mut Context<Self>) {
        use crate::shell_widgets::EdgeEvent;
        let spans = self.spans();
        let content = |id: &str| spans.iter().find(|s| s.id == id).map(|s| (s.end - s.start) as f32 * ROW_H + 10.).unwrap_or(ROW_H);
        match ev {
            EdgeEvent::Start(y) => {
                // The weights become the heights on screen, so the other sections stay put.
                let measured = self.measured.borrow().clone();
                for (id, h) in &measured {
                    self.heights.insert(id.to_string(), *h);
                }
                let hu = measured.get(upper).copied().unwrap_or_else(|| self.weight(upper));
                let hl = measured.get(lower).copied().unwrap_or_else(|| self.weight(lower));
                self.grab = Some(SectionGrab { upper, lower, y, hu, hl });
            }
            EdgeEvent::Move(y) => {
                let Some(g) = self.grab.filter(|g| g.upper == upper && g.lower == lower) else { return };
                let total = g.hu + g.hl;
                let min_u = content(upper).min(3. * ROW_H);
                let min_l = content(lower).min(3. * ROW_H);
                let lo = min_u.max(total - content(lower));
                let hi = (total - min_l).min(content(upper)).max(lo);
                let hu = (g.hu + f32::from(y - g.y)).clamp(lo, hi);
                self.heights.insert(upper.to_string(), hu);
                self.heights.insert(lower.to_string(), total - hu);
            }
            EdgeEvent::End => {
                self.grab = None;
                let saved: std::collections::BTreeMap<String, f32> = self.heights.iter().map(|(k, v)| (k.clone(), v.round())).collect();
                shell_store::update(cx, |s| s.section_heights = saved);
            }
            EdgeEvent::Reset => {
                self.grab = None;
                self.heights.clear();
                shell_store::update(cx, |s| s.section_heights.clear());
            }
        }
        cx.notify();
    }

    /// The sections, stacked: each header stays on top of its own scrolling list, open
    /// sections share the height (in their weights, none taller than its rows), with a
    /// row-resize edge between two open ones.
    fn render_sections(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let spans = self.spans();
        let rows = self.rows.clone();
        let focused = self.focus_handle.contains_focused(window, cx);
        let sel = self.selected.as_ref().and_then(|k| rows.iter().position(|r| &r.key == k));
        let depths: Vec<usize> = rows.iter().map(|r| r.depth).collect();
        let active = crate::shell_widgets::active_block(&depths, sel);
        let mut out = Vec::new();
        let mut prev_open: Option<&'static str> = None;
        for sp in &spans {
            let open = sp.end > sp.start;
            let header = self.render_row(sp.header, &rows[sp.header], focused, active, cx);
            let edge = match (prev_open, open) {
                (Some(upper), true) => {
                    let lower = sp.id;
                    let state = self.edges.entry(lower).or_insert_with(|| Rc::new(Cell::new(false))).clone();
                    let weak = cx.entity().downgrade();
                    Some(
                        crate::shell_widgets::resize_edge(
                            ElementId::Name(format!("sb-edge-{lower}").into()),
                            Axis::Vertical,
                            state,
                            move |ev, _, cx| {
                                weak.update(cx, |this, cx| this.section_edge(upper, lower, ev, cx)).ok();
                            },
                            cx,
                        )
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(-4.))
                        .h(px(8.)),
                    )
                }
                _ => None,
            };
            out.push(div().relative().flex_none().w_full().child(header).children(edge).into_any_element());
            if !open {
                continue;
            }
            prev_open = Some(sp.id);
            let n = sp.end - sp.start;
            let content = n as f32 * ROW_H + 10.;
            let start = sp.start;
            let scroll = self.scrolls.entry(sp.id).or_default().clone();
            let list = uniform_list(
                ElementId::Name(format!("sb-list-{}", sp.id).into()),
                n,
                cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                    let rows = this.rows.clone();
                    let focused = this.focus_handle.contains_focused(window, cx);
                    let sel = this.selected.as_ref().and_then(|k| rows.iter().position(|r| &r.key == k));
                    let depths: Vec<usize> = rows.iter().map(|r| r.depth).collect();
                    let active = crate::shell_widgets::active_block(&depths, sel);
                    range.filter_map(|i| rows.get(start + i).map(|row| this.render_row(start + i, row, focused, active, cx))).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&scroll)
            .size_full();
            let measured = self.measured.clone();
            let id = sp.id;
            let probe = canvas(
                move |bounds, _, _| {
                    measured.borrow_mut().insert(id, f32::from(bounds.size.height));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full();
            out.push(
                div()
                    .relative()
                    .w_full()
                    .flex_grow(self.weight(sp.id))
                    .flex_shrink(1.)
                    .flex_basis(px(0.))
                    .min_h(u(content.min(3. * ROW_H)))
                    .max_h(u(content))
                    .pt(u(2.))
                    .pb(u(8.))
                    .child(probe)
                    .child(list)
                    .vertical_scrollbar(&scroll)
                    .into_any_element(),
            );
        }
        // Git LFS (and anything after the sections) sits under them.
        if let Some(lfs) = rows.iter().position(|r| r.key == Key::Lfs) {
            out.push(div().flex_none().w_full().child(self.render_row(lfs, &rows[lfs], focused, active, cx)).into_any_element());
        }
        out
    }

    fn selected_row(&self) -> Option<Row> {
        let k = self.selected.as_ref()?;
        self.rows.iter().find(|r| &r.key == k).cloned()
    }

    fn expand_collapse(&mut self, expand: bool, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row() else { return };
        match (&row.key, &row.kind) {
            (Key::Section(id), Kind::Section { .. }) => {
                let closed = shell_store::get(cx).closed_sections.contains(*id);
                if closed == expand {
                    self.toggle_section(id, cx);
                }
            }
            (Key::Folder(k), Kind::Folder { closed }) if *closed == expand => self.toggle_folder(&k.clone(), cx),
            (Key::RemoteHeader(r), Kind::RemoteHeader { closed, .. }) if *closed == expand => self.toggle_folder(&format!("remote:{r}"), cx),
            _ => {
                if !expand {
                    // Jump to the section header above.
                    let ix = self.rows.iter().position(|r| r.key == row.key).unwrap_or(0);
                    if let Some(h) = self.rows[..ix].iter().rev().find(|r| r.depth < row.depth) {
                        self.selected = Some(h.key.clone());
                        cx.notify();
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------------------- menus

    fn build_menu(&self, row: &Row, menu: PopupMenu, window: &mut Window, cx: &mut Context<Self>) -> PopupMenu {
        let _ = window;
        if matches!(&row.key, Key::Local(n) if self.picked.len() > 1 && self.picked.contains(n)) {
            return self.picked_menu(menu, cx);
        }
        let project = self.project.clone();
        let p = project.read(cx);
        let head = p.head_branch().unwrap_or_default();
        let trunk_local = p.trunk_local();
        let weak = cx.entity().downgrade();
        let menu = shell_menu::menu(menu);
        use shell_menu::item;
        let icon = |n: &'static str| Icon::new(Lucide(n));
        macro_rules! act {
            (|$pj:ident, $w:ident, $cx:ident| $body:expr) => {{
                let $pj = project.clone();
                move |_: &ClickEvent, $w: &mut Window, $cx: &mut App| {
                    let _ = &$w;
                    $body
                }
            }};
        }
        match (&row.key, &row.kind) {
            (Key::Section(id), Kind::Section { .. }) => match *id {
                "locals" => menu
                    .item(item("New branch…").icon(icon("git-branch-plus")).keys(crate::shortcuts::hint("branch.create", cx)).on_click(act!(|pj, w, cx| crate::dialogs::branch_dialog(&pj, None, w, cx))))
                    .item(item("Start work…").icon(icon("sprout")).on_click(act!(|pj, w, cx| crate::dialogs::start_work_dialog(&pj, w, cx))))
                    .item(item("Tidy branches…").icon(icon("trash-2")).on_click(act!(|pj, w, cx| crate::dialogs::tidy_dialog(&pj, w, cx)))),
                "remotes" => menu
                    .item(item("Add remote…").icon(icon("plus")).on_click(act!(|pj, w, cx| crate::dialogs::remote_dialog(&pj, None, w, cx))))
                    .item(item("Fetch all").icon(icon("refresh-cw")).on_click(act!(|pj, w, cx| ops::fetch(&pj, None, cx)))),
                "reviews" => {
                    let what = if project.read(cx).reviews_label() == "Merge requests" { "New merge request…" } else { "New pull request…" };
                    menu.item(item(what).icon(icon("git-pull-request-create")).on_click(act!(|pj, w, cx| ops::create_review(&pj, None, w, cx))))
                }
                "tags" => menu.item(item("New tag on HEAD…").icon(icon("tag")).on_click(act!(|pj, w, cx| crate::dialogs::tag_dialog(&pj, "HEAD".into(), w, cx)))),
                "stashes" => menu
                    .item(item("Stash everything").icon(icon("archive")).on_click(act!(|pj, w, cx| ops::stash_push(&pj, None, cx))))
                    .item(item("Stash with a message…").icon(icon("archive")).on_click(act!(|pj, w, cx| crate::dialogs::stash_dialog(&pj, w, cx))))
                    .item(item("Recover dropped stashes…").icon(icon("archive-restore")).on_click(act!(|pj, w, cx| crate::dialogs::lost_stashes_dialog(&pj, w, cx)))),
                "worktrees" => menu.item(item("New worktree…").icon(icon("folder-git-2")).on_click(act!(|pj, w, cx| crate::dialogs::worktree_dialog(&pj, None, None, w, cx)))),
                "submodules" => menu
                    .item(item("Add submodule…").icon(icon("plus")).on_click(act!(|pj, w, cx| crate::dialogs::submodule_dialog(&pj, w, cx))))
                    .item(item("Update all").icon(icon("refresh-cw")).on_click(act!(|pj, w, cx| ops::run_msg(&pj, "Update submodules", cx, |s| cmd::submodule_update(s, None, Some(true))))))
                    .item(item("Take addresses from .gitmodules").on_click(act!(|pj, w, cx| ops::run_msg(&pj, "Sync submodule URLs", cx, |s| cmd::submodule_sync(s, None))))),
                _ => menu,
            },
            (Key::Folder(k), _) => {
                let k = k.clone();
                let w = weak.clone();
                menu.item(item("Collapse / expand").on_click(move |_, _, cx| {
                    w.update(cx, |this, cx| this.toggle_folder(&k, cx)).ok();
                }))
            }
            (Key::Local(name), Kind::Local { head: is_head, upstream, gone, oid, trunk, dim, .. }) => {
                let name = name.clone();
                let full = format!("refs/heads/{name}");
                let in_wt = p.worktrees.iter().find(|w| w.branch.as_deref() == Some(name.as_str()) && !w.is_current).map(|w| w.name.clone());
                let in_wt2 = in_wt.is_some();
                let mut m = menu;
                let (n1, n2, n3, n4, n5, n6) = (name.clone(), name.clone(), name.clone(), name.clone(), name.clone(), name.clone());
                let up = upstream.clone();
                m = m.item(
                    item(match &up { Some(u_) => format!("Pull from {u_}"), None => "Pull".into() })
                        .icon(icon("arrow-down-to-line"))
                        .disabled(up.is_none())
                        .on_click(act!(|pj, w, cx| ops::pull_branch(&pj, n1.clone(), None, cx))),
                );
                let push_label = match (&upstream, gone) {
                    (Some(u_), _) => format!("Push to {u_}"),
                    (None, Some(g)) => format!("Push to recreate {g}"),
                    _ => "Push and set upstream".into(),
                };
                let set_up = upstream.is_none() && gone.is_none();
                m = m.item(item(push_label).icon(icon("arrow-up-from-line")).on_click(act!(|pj, w, cx| ops::request_push(&pj, n2.clone(), set_up, false, w, cx))));
                if let Some(t) = trunk_local.clone().filter(|t| *t != name) {
                    m = m.item(item(format!("Update from {t}")).icon(icon("git-pull-request-arrow")).on_click(act!(|pj, w, cx| ops::update_from_trunk(&pj, n3.clone(), cx))));
                }
                m = m.item(item("Check out").icon(icon("git-branch")).disabled(*is_head).on_click(act!(|pj, w, cx| ops::checkout(&pj, n4.clone(), cx))));
                m = m.item(
                    item(match &in_wt { Some(w) => format!("Open the worktree {w}"), None => "Open in a new worktree…".into() })
                        .icon(icon("folder-git-2"))
                        .on_click(act!(|pj, w, cx| {
                            // Checked out elsewhere: a checkout goes to that folder's tab.
                            if in_wt2 {
                                ops::checkout(&pj, n5.clone(), cx)
                            } else {
                                crate::dialogs::worktree_dialog(&pj, Some(n5.clone()), None, w, cx)
                            }
                        })),
                );
                m = m.item(item("New branch from here…").icon(icon("git-branch-plus")).on_click(act!(|pj, w, cx| crate::dialogs::branch_dialog(&pj, Some(n6.clone()), w, cx))));
                if p.forge_kind.is_some() {
                    if let Some(r) = p.review_for(&name) {
                        let num = r.number as u64;
                        m = m.item(item(format!("Open {}", p.review_ref(r.number))).icon(icon("git-pull-request")).on_click(act!(|pj, w, cx| pj.update(cx, |p, cx| p.open(CenterItem::Review { number: num }, cx)))));
                    } else if upstream.is_some() {
                        let n = name.clone();
                        let what = if p.reviews_label() == "Merge requests" { "Create merge request…" } else { "Create pull request…" };
                        m = m.item(item(what).icon(icon("git-pull-request-create")).on_click(act!(|pj, w, cx| ops::create_review(&pj, Some(n.clone()), w, cx))));
                    }
                }
                if !*is_head && !head.is_empty() {
                    let (a, b, c_, hd) = (name.clone(), name.clone(), name.clone(), head.clone());
                    let hd2 = head.clone();
                    m = m
                        .separator()
                        .item(item(format!("Merge {name} into {head}")).icon(icon("git-merge")).on_click(act!(|pj, w, cx| ops::merge(&pj, a.clone(), false, cx))))
                        .item(item(format!("Merge {head} into {name}")).icon(icon("git-merge")).on_click(act!(|pj, w, cx| ops::merge_into(&pj, hd.clone(), b.clone(), false, cx))))
                        .item(item(format!("Rebase {head} onto {name}")).icon(icon("git-branch")).on_click(act!(|pj, w, cx| ops::rebase(&pj, c_.clone(), cx))))
                        .item(item(format!("Interactive rebase of {hd2} onto {name}…")).icon(icon("list-checks")).on_click({
                            let n = name.clone();
                            act!(|pj, w, cx| pj.update(cx, |p, cx| p.open(CenterItem::Rebase { onto: n.clone() }, cx)))
                        }));
                }
                // Solo.
                let (f1, f2, o1) = (full.clone(), full.clone(), oid.clone());
                let soloed = p.solo.contains(&full);
                let solo_list = p.solo.clone();
                m = m.separator();
                if p.solo.is_empty() {
                    m = m.item(item("Solo in the graph").icon(icon("focus")).keys("⌥-click").on_click(act!(|pj, w, cx| {
                        let (f, o) = (f1.clone(), o1.clone());
                        pj.update(cx, |p, cx| {
                            p.set_solo(vec![f], cx);
                            p.reveal_commit(o, cx);
                        })
                    })));
                    if let Some(t) = trunk_local.clone().filter(|t| *t != name) {
                        let tf = format!("refs/heads/{t}");
                        m = m.item(item(format!("Solo with {t}")).icon(icon("focus")).on_click(act!(|pj, w, cx| {
                            let v = vec![f2.clone(), tf.clone()];
                            pj.update(cx, |p, cx| p.set_solo(v, cx))
                        })));
                    }
                } else if soloed {
                    let rest: Vec<String> = solo_list.iter().filter(|s| **s != full).cloned().collect();
                    if !rest.is_empty() {
                        m = m.item(item("Take out of the solo").icon(icon("minus")).on_click(act!(|pj, w, cx| {
                            let r = rest.clone();
                            pj.update(cx, |p, cx| p.set_solo(r, cx))
                        })));
                    }
                    m = m.item(item("Stop soloing").icon(icon("eye")).on_click(act!(|pj, w, cx| pj.update(cx, |p, cx| p.set_solo(Vec::new(), cx)))));
                } else {
                    let mut more = solo_list.clone();
                    more.push(full.clone());
                    m = m
                        .item(item("Add to the solo").icon(icon("plus")).on_click(act!(|pj, w, cx| {
                            let v = more.clone();
                            pj.update(cx, |p, cx| p.set_solo(v, cx))
                        })))
                        .item(item("Stop soloing").icon(icon("eye")).on_click(act!(|pj, w, cx| pj.update(cx, |p, cx| p.set_solo(Vec::new(), cx)))));
                }
                // Upstream.
                let remote_names: Vec<String> = p.refs.as_ref().map(|r| r.remotes.iter().map(|b| format!("{}/{}", b.remote, b.name)).collect()).unwrap_or_default();
                let suggestion = remote_names.iter().find(|r| r.split_once('/').map(|x| x.1) == Some(name.as_str())).cloned();
                m = m.separator();
                if let Some(u_) = upstream.clone() {
                    let n = name.clone();
                    m = m.item(item(format!("Stop tracking {u_}")).icon(icon("link-2-off")).on_click(act!(|pj, w, cx| ops::unset_upstream(&pj, n.clone(), cx))));
                } else if let Some(s) = suggestion {
                    let n = name.clone();
                    m = m.item(item(format!("Track {s}")).icon(icon("link")).on_click(act!(|pj, w, cx| ops::set_upstream(&pj, n.clone(), s.clone(), cx))));
                }
                let (n7, n8, n9, n10) = (name.clone(), name.clone(), name.clone(), name.clone());
                let is_trunk = *trunk;
                let w1 = weak.clone();
                m.item(
                    item(if is_trunk { "Not the main branch" } else { "Use as the main branch" })
                        .icon(icon("milestone"))
                        .on_click(act!(|pj, w, cx| ops::set_trunk(&pj, if is_trunk { None } else { Some(n7.clone()) }, cx))),
                )
                .item(item("Copy branch name").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, n8.clone(), "Branch name")))
                .item(item(if *dim { "Undim in the list" } else { "Dim in the list" }).icon(icon(if *dim { "eye" } else { "eye-off" })).on_click(move |_, _, cx| {
                    w1.update(cx, |this, cx| this.toggle_hidden(&n9, cx)).ok();
                }))
                .item(item("Rename…").icon(icon("pencil")).on_click(act!(|pj, w, cx| ops::rename_branch(&pj, n10.clone(), w, cx))))
                .separator()
                .item(item("Delete branch…").icon(icon("trash-2")).danger().disabled(*is_head).on_click({
                    let n = name.clone();
                    act!(|pj, w, cx| crate::dialogs::delete_branch_dialog(&pj, n.clone(), w, cx))
                }))
            }
            (Key::Remote(full), Kind::Remote { oid, .. }) => {
                let (remote, name) = full.split_once('/').map(|(r, n)| (r.to_string(), n.to_string())).unwrap_or_default();
                let full = full.clone();
                let has_local = p.refs.as_ref().is_some_and(|r| r.locals.iter().any(|b| b.name == name));
                let (f1, f2, f3, f4, f5, n1) = (full.clone(), full.clone(), full.clone(), full.clone(), full.clone(), name.clone());
                let mut m = menu
                    .item(item(if has_local { format!("Check out {name}") } else { "Check out as a local branch".into() }).icon(icon("git-branch")).on_click(act!(|pj, w, cx| ops::checkout(&pj, f1.clone(), cx))))
                    .item(item("New branch from here…").icon(icon("git-branch-plus")).on_click(act!(|pj, w, cx| crate::dialogs::branch_dialog(&pj, Some(f2.clone()), w, cx))))
                    .item(item("Check out in a new worktree…").icon(icon("folder-git-2")).on_click(act!(|pj, w, cx| crate::dialogs::worktree_dialog(&pj, Some(n1.clone()), Some(f3.clone()), w, cx))));
                if !head.is_empty() {
                    let (hd, hd2) = (head.clone(), head.clone());
                    m = m
                        .separator()
                        .item(item(format!("Merge {full} into {head}")).icon(icon("git-merge")).on_click(act!(|pj, w, cx| ops::merge(&pj, f4.clone(), false, cx))))
                        .item(item(format!("Rebase {head} onto {full}")).icon(icon("git-branch")).on_click(act!(|pj, w, cx| ops::rebase(&pj, f5.clone(), cx))))
                        .item(item("Set as upstream of current branch").icon(icon("link")).on_click({
                            let f = full.clone();
                            act!(|pj, w, cx| ops::set_upstream(&pj, hd.clone(), f.clone(), cx))
                        }));
                    let _ = hd2;
                }
                let o = oid.clone();
                let full_ref = format!("refs/remotes/{full}");
                let w1 = weak.clone();
                let (c1, r1, n2) = (full.clone(), remote.clone(), name.clone());
                m.separator()
                    .item(item("Solo in the graph").icon(icon("focus")).on_click(move |_, _, cx| {
                        w1.update(cx, |this, cx| this.solo_click(full_ref.clone(), o.clone(), cx)).ok();
                    }))
                    .item(item("Copy name").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, c1.clone(), "Branch name")))
                    .separator()
                    .item(item(format!("Delete {name} on {remote}…")).icon(icon("trash-2")).danger().on_click(act!(|pj, w, cx| ops::delete_remote_branch(&pj, r1.clone(), n2.clone(), w, cx))))
            }
            (Key::RemoteHeader(remote), _) => {
                let (r1, r2, r3, r4, r5) = (remote.clone(), remote.clone(), remote.clone(), remote.clone(), remote.clone());
                menu.item(item("Fetch from this remote").icon(icon("refresh-cw")).on_click(act!(|pj, w, cx| ops::fetch(&pj, Some(r1.clone()), cx))))
                    .separator()
                    .item(item("Change address…").icon(icon("link")).on_click(act!(|pj, w, cx| crate::dialogs::remote_dialog(&pj, Some(r2.clone()), w, cx))))
                    .item(item("Rename…").icon(icon("pencil")).on_click(act!(|pj, w, cx| {
                        let from = r3.clone();
                        crate::shell_dialogs::prompt(
                            w,
                            cx,
                            crate::shell_dialogs::Prompt::new(format!("Rename {from}"))
                                .label("New name")
                                .hint("The remote-tracking branches move with the name; local branches keep tracking them.")
                                .initial(from.clone())
                                .ok("Rename"),
                            {
                                let pj = pj.clone();
                                move |to, _, cx| {
                                    let f = from.clone();
                                    ops::run_msg(&pj, "Rename remote", cx, move |s| cmd::remote_rename(s, f, to))
                                }
                            },
                        )
                    })))
                    .item(item("Copy name").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, r4.clone(), "Remote name")))
                    .separator()
                    .item(item(format!("Remove {remote}…")).icon(icon("trash-2")).danger().on_click(act!(|pj, w, cx| {
                        let r = r5.clone();
                        let pj2 = pj.clone();
                        crate::shell_dialogs::confirm(w, cx, format!("Remove {r}?"), "Its remote-tracking branches go with it. Nothing on the server changes.", "Remove", true, move |_, cx| {
                            let r = r.clone();
                            ops::run_msg(&pj2, "Remove remote", cx, move |s| cmd::remote_remove(s, r));
                        })
                    })))
            }
            (Key::Tag(name), Kind::Tag { oid, .. }) => {
                let (n1, n2, n3, n4, n5, o1) = (name.clone(), name.clone(), name.clone(), name.clone(), name.clone(), oid.clone());
                let remote = p.remotes.first().cloned().unwrap_or_else(|| "origin".into());
                let (rm1, rm2) = (remote.clone(), remote.clone());
                menu.item(item("Check out this tag").icon(icon("git-branch")).on_click(act!(|pj, w, cx| ops::checkout(&pj, n1.clone(), cx))))
                    .item(item("New branch from here…").icon(icon("git-branch-plus")).on_click(act!(|pj, w, cx| crate::dialogs::branch_dialog(&pj, Some(n2.clone()), w, cx))))
                    .item(item(format!("Push tag to {remote}")).icon(icon("arrow-up-from-line")).on_click(act!(|pj, w, cx| ops::push_tag(&pj, rm1.clone(), n3.clone(), cx))))
                    .item(item("Copy tag name").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, n4.clone(), "Tag name")))
                    .item(item("Copy commit hash").icon(icon("hash")).on_click(move |_, _, cx| copy(cx, o1.clone(), "Hash")))
                    .separator()
                    .item(item(format!("Delete tag on {remote}…")).icon(icon("cloud-off")).danger().on_click({
                        let n = name.clone();
                        act!(|pj, w, cx| ops::delete_remote_tag(&pj, rm2.clone(), n.clone(), w, cx))
                    }))
                    .item(item("Delete tag locally…").icon(icon("trash-2")).danger().on_click(act!(|pj, w, cx| ops::delete_tag(&pj, n5.clone(), w, cx))))
            }
            (Key::Stash(index), Kind::Stash { .. }) => {
                let index = *index;
                let message = row.label.to_string();
                let mut m = menu;
                let picked: Vec<usize> = { let mut v: Vec<usize> = self.picked_stashes.iter().copied().collect(); v.sort_unstable_by(|a, b| b.cmp(a)); v };
                if picked.len() > 1 && picked.contains(&index) {
                    let (pk1, pk2) = (picked.clone(), picked.clone());
                    let w1 = weak.clone();
                    let n = picked.len();
                    m = m
                        .item(item(format!("Apply {n} stashes and keep them")).icon(icon("archive")).on_click(act!(|pj, w, cx| ops::stash_apply_many(&pj, pk1.clone(), false, cx))))
                        .item(item(format!("Pop {n} stashes")).icon(icon("archive")).on_click(act!(|pj, w, cx| ops::stash_apply_many(&pj, pk2.clone(), true, cx))))
                        .separator()
                        .item(item("Clear the selection").on_click(move |_, _, cx| {
                            w1.update(cx, |this, cx| {
                                this.picked_stashes.clear();
                                cx.notify();
                            })
                            .ok();
                        }));
                    return m;
                }
                let msg2 = message.clone();
                m.item(item("Apply and keep").icon(icon("archive")).on_click(act!(|pj, w, cx| ops::stash_apply(&pj, index, false, cx))))
                    .item(item("Pop (apply and remove)").icon(icon("archive")).on_click(act!(|pj, w, cx| ops::stash_apply(&pj, index, true, cx))))
                    .item(item("Rename…").icon(icon("pencil")).on_click(act!(|pj, w, cx| ops::stash_rename(&pj, index, msg2.clone(), w, cx))))
                    .item(item("Turn into a branch…").icon(icon("git-branch-plus")).on_click(act!(|pj, w, cx| ops::stash_branch(&pj, index, w, cx))))
                    .separator()
                    .item(item("Drop this stash…").icon(icon("trash-2")).danger().on_click(act!(|pj, w, cx| crate::dialogs::drop_stash_dialog(&pj, index, message.clone(), w, cx))))
            }
            (Key::Review(n), _) => {
                let n = *n;
                let url = self.reviews(cx).iter().find(|r| r.number == n).map(|r| r.url.clone()).unwrap_or_default();
                let target = self.reviews(cx).iter().find(|r| r.number == n).map(|r| gitnoob_core::review::ReviewTarget {
                    number: r.number,
                    branch: r.source_branch.clone(),
                    head_sha: r.head_sha.clone(),
                    source: r.source.as_ref().map(|s| gitnoob_core::review::Source {
                        owner: s.owner.clone(),
                        ssh_url: s.ssh_url.clone(),
                        https_url: s.https_url.clone(),
                        is_fork: s.is_fork,
                    }),
                });
                let u2 = url.clone();
                menu.item(item("Open the review").icon(icon("git-pull-request")).on_click(act!(|pj, w, cx| pj.update(cx, |p, cx| p.open(CenterItem::Review { number: n as u64 }, cx)))))
                    .item(item("Check it out").icon(icon("git-branch")).disabled(target.is_none()).on_click(act!(|pj, w, cx| {
                        if let Some(t) = target.clone() {
                            ops::run_msg(&pj, "Check out review", cx, move |s| cmd::checkout_review(s, t));
                        }
                    })))
                    .item(item("Open in the browser").icon(icon("external-link")).on_click(move |_, _, cx| cx.open_url(&url)))
                    .item(item("Copy link").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, u2.clone(), "Link")))
            }
            (Key::Worktree(_), Kind::Worktree { path, current, main, missing, .. }) => {
                let (p1, p2, p3, p4) = (path.clone(), path.clone(), path.clone(), path.clone());
                let name = row.label.to_string();
                let mut m = menu
                    .item(item("Open as a tab").icon(icon("app-window")).disabled(*current || *missing).on_click(move |_, w, cx| crate::app::open_repo(p1.clone().into(), w, cx)))
                    .item(item("Reveal in Finder").icon(icon("folder-open")).disabled(*missing).on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(&p2))))
                    .item(item("Copy path").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, p3.clone(), "Path")));
                if *missing {
                    m = m.item(item("Prune missing worktrees").icon(icon("eraser")).on_click(act!(|pj, w, cx| ops::run_msg(&pj, "Prune worktrees", cx, cmd::worktree_prune))));
                }
                m.separator()
                    .item(item("Remove worktree…").icon(icon("trash-2")).danger().disabled(*main || *current).on_click(act!(|pj, w, cx| {
                        crate::dialogs::remove_worktree_dialog(&pj, p4.clone(), name.clone(), w, cx)
                    })))
            }
            (Key::Submodule(path), Kind::Submodule { abs, state }) => {
                let (s1, s2, s3, s4, s5) = (path.clone(), path.clone(), path.clone(), path.clone(), path.clone());
                let (a1, a2, a3) = (abs.clone(), abs.clone(), abs.clone());
                let absent = *state == gitnoob_core::submodule::State::Absent;
                menu.item(item("Open as its own tab").icon(icon("app-window")).disabled(absent).on_click(move |_, w, cx| crate::app::open_repo(a1.clone().into(), w, cx)))
                    .item(item(if absent { "Clone it" } else { "Move to the recorded commit" }).icon(icon("refresh-cw")).on_click(act!(|pj, w, cx| {
                        let s = s1.clone();
                        ops::run_msg(&pj, &format!("Update {s}"), cx, move |st| cmd::submodule_update(st, Some(s), Some(false)))
                    })))
                    .item(item("Move it, and its own submodules").on_click(act!(|pj, w, cx| {
                        let s = s2.clone();
                        ops::run_msg(&pj, &format!("Update {s}"), cx, move |st| cmd::submodule_update(st, Some(s), Some(true)))
                    })))
                    .item(item("Take the address from .gitmodules").on_click(act!(|pj, w, cx| {
                        let s = s3.clone();
                        ops::run_msg(&pj, "Sync submodule URL", cx, move |st| cmd::submodule_sync(st, Some(s)))
                    })))
                    .separator()
                    .item(item("Reveal in Finder").icon(icon("folder-open")).on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(&a2))))
                    .item(item("Copy path").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, a3.clone(), "Path")))
                    .separator()
                    .item(item("Empty the folder (deinit)…").danger().disabled(absent).on_click(act!(|pj, w, cx| {
                        let s = s4.clone();
                        let pj2 = pj.clone();
                        crate::shell_dialogs::confirm(w, cx, format!("Empty {s}?"), "The submodule stays in .gitmodules; its folder is emptied until you update it again.", "Empty", true, move |_, cx| {
                            let s = s.clone();
                            ops::run_msg(&pj2, "Empty submodule", cx, move |st| cmd::submodule_deinit(st, s, Some(false)));
                        })
                    })))
                    .item(item("Remove submodule…").icon(icon("trash-2")).danger().on_click(act!(|pj, w, cx| {
                        let s = s5.clone();
                        let pj2 = pj.clone();
                        crate::shell_dialogs::confirm(w, cx, format!("Remove {s}?"), "Removes it from .gitmodules, the index and the work tree. Commit to make it final.", "Remove", true, move |_, cx| {
                            let s = s.clone();
                            ops::run_msg(&pj2, "Remove submodule", cx, move |st| cmd::submodule_remove(st, s));
                        })
                    })))
            }
            (Key::Lfs, Kind::Lfs { installed }) => {
                if *installed {
                    menu.item(item("Fetch every LFS file").icon(icon("cloud-download")).on_click(act!(|pj, w, cx| ops::run_msg(&pj, "Fetch LFS files", cx, |s| cmd::lfs_pull(s, None)))))
                } else {
                    menu.item(item("Get Git LFS…").icon(icon("external-link")).on_click(|_, _, cx| cx.open_url("https://git-lfs.com")))
                }
            }
            _ => menu,
        }
    }

    // ---------------------------------------------------------------------------- render

    fn render_row(&self, ix: usize, row: &Row, focused: bool, active: Option<(usize, usize, usize)>, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        // Indent guides under each folder / remote level above this row (not under sections).
        let guides = (1..row.depth).map(move |l| (BASE_PAD + l as f32 * INDENT + 6.5, active.is_some_and(|(al, s, e)| al == l && ix >= s && ix < e)));
        let key = row.key.clone();
        let selected = self.selected.as_ref() == Some(&key);
        let pad = u(BASE_PAD + row.depth as f32 * INDENT);
        let id = ElementId::Name(format!("sb-{ix}").into());
        let mut el = h_flex()
            .id(id)
            .group("sb-row")
            .relative()
            .h(u(30.))
            .w_full()
            .flex_none()
            .pl(pad)
            // Room for the scrollbar, so it never sits on a row's trailing buttons.
            .pr(u(16.))
            .gap(u(7.))
            .text_size(u(13.5))
            .text_color(c.text)
            .children(crate::shell_widgets::indent_guides(guides, cx));

        let is_header = matches!(row.kind, Kind::Section { .. });
        let picked = matches!(&row.key, Key::Local(n) if self.picked.len() > 1 && self.picked.contains(n));
        el = el.map(|el| {
            if picked {
                el.bg(if focused { c.selected } else { c.elevated })
            } else if selected && focused {
                el.bg(c.selected)
            } else if selected {
                el.bg(c.elevated)
            } else if matches!(row.kind, Kind::Empty) {
                el
            } else {
                el.hover(|s| s.bg(c.hover))
            }
        });

        let chevron = |open: bool| Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(u(13.)).text_color(c.placeholder);
        let label = |text: SharedString, positions: &[usize], color: Hsla| {
            div().flex_1().min_w_0().truncate().text_color(color).child(shell_fuzzy::highlighted(text, positions, c.match_fg))
        };

        // The whole name on hover: a long one is cut off, and in folder mode the row shows only
        // the part after the last folder.
        let full: Option<SharedString> = match (&row.key, &row.kind) {
            (Key::Local(n) | Key::Remote(n) | Key::Tag(n), _) => Some(n.clone().into()),
            (_, Kind::Review { .. } | Kind::Stash { .. } | Kind::Worktree { .. }) => Some(row.label.clone()),
            _ => None,
        };
        let tipped = move |d: Div| -> AnyElement {
            match full.clone() {
                Some(tip) => d.id(("sb-name", ix)).tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx)).into_any_element(),
                None => d.into_any_element(),
            }
        };

        match &row.kind {
            Kind::Section { count, add } => {
                let open = !self.query.is_empty() || !shell_store::get(cx).closed_sections.contains(match &row.key {
                    Key::Section(id) => *id,
                    _ => "",
                });
                // A full-width hairline above every section but the first (rows stay 30px: the
                // list needs one height).
                el = el
                    .when(ix > 0, |el| el.border_t_1().border_color(c.border_strong))
                    .text_size(u(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.muted)
                    .child(chevron(open))
                    .child(div().flex_1().child(row.label.clone()))
                    .child(div().text_size(u(11.5)).text_color(c.placeholder).group_hover("sb-row", |s| s.invisible()).child(count.to_string()));
                if let Some(what) = add {
                    let what = *what;
                    let project = self.project.clone();
                    el = el.child(
                        div()
                            .id(("sb-add", ix))
                            .absolute()
                            .right(u(6.))
                            .size(u(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .invisible()
                            .group_hover("sb-row", |s| s.visible())
                            .hover(|s| s.bg(c.selected))
                            .child(Icon::new(IconName::Plus).size(u(14.)).text_color(c.muted))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                match what {
                                    "branch" => crate::dialogs::branch_dialog(&project, None, window, cx),
                                    "remote" => crate::dialogs::remote_dialog(&project, None, window, cx),
                                    "tag" => crate::dialogs::tag_dialog(&project, "HEAD".into(), window, cx),
                                    "stash" => crate::dialogs::stash_dialog(&project, window, cx),
                                    "worktree" => crate::dialogs::worktree_dialog(&project, None, None, window, cx),
                                    "submodule" => crate::dialogs::submodule_dialog(&project, window, cx),
                                    "review" => ops::create_review(&project, None, window, cx),
                                    _ => {}
                                }
                            }),
                    );
                }
            }
            Kind::Folder { closed } => {
                el = el.child(chevron(!closed)).child(Icon::new(Lucide(if *closed { "folder" } else { "folder-open" })).size(u(14.)).text_color(c.placeholder)).child(label(row.label.clone(), &row.positions, c.muted));
            }
            Kind::RemoteHeader { closed, count } => {
                el = el
                    .child(chevron(!closed))
                    .child(Icon::new(Lucide("cloud")).size(u(14.)).text_color(c.muted))
                    .child(label(row.label.clone(), &[], c.text))
                    .child(div().text_size(u(11.5)).text_color(c.placeholder).child(count.to_string()));
            }
            Kind::Local { head, ahead, behind, upstream, gone, trunk, dim, elsewhere, .. } => {
                let fg = if *dim { c.placeholder } else { c.text };
                el = el
                    .child(if *head {
                        Icon::new(Lucide("circle-dot")).size(u(14.)).text_color(c.accent)
                    } else {
                        Icon::new(Lucide("git-branch")).size(u(14.)).text_color(if *dim { c.placeholder } else { c.muted })
                    })
                    .child(tipped(label(row.label.clone(), &row.positions, fg).when(*head, |d| d.font_weight(FontWeight::SEMIBOLD))))
                    .when(*trunk, |el| el.child(div().id(("sb-trunk", ix)).child(Icon::new(Lucide("milestone")).size(u(13.)).text_color(c.placeholder)).tooltip(|w, cx| Tooltip::new("The main branch").build(w, cx))))
                    .when(gone.is_some(), |el| {
                        let g = gone.clone().unwrap_or_default();
                        el.child(
                            div()
                                .id(("sb-gone", ix))
                                .child(Icon::new(Lucide("cloud-off")).size(u(13.)).text_color(c.warning))
                                .tooltip(move |w, cx| Tooltip::new(format!("{g} was deleted on the remote")).build(w, cx)),
                        )
                    })
                    .when_some(elsewhere.clone(), |el, (wname, wpath)| {
                        el.child(
                            div()
                                .id(("sb-elsewhere", ix))
                                .child(Icon::new(Lucide("folder-git-2")).size(u(13.)).text_color(c.placeholder))
                                .tooltip(move |w, cx| Tooltip::new(format!("Checked out in the worktree {wname} ({wpath})")).build(w, cx)),
                        )
                    })
                    .when(*ahead > 0, |el| el.child(div().text_size(u(12.)).text_color(c.success).child(format!("↑{ahead}"))))
                    .when(*behind > 0, |el| el.child(div().text_size(u(12.)).text_color(c.warning).child(format!("↓{behind}"))))
                    .when(upstream.is_none() && gone.is_none() && !*trunk, |el| {
                        el.child(div().id(("sb-local-only", ix)).child(Icon::new(Lucide("hard-drive")).size(u(12.)).text_color(c.placeholder)).tooltip(|w, cx| Tooltip::new("Only on this machine").build(w, cx)))
                    });
            }
            Kind::Remote { trunk, dim, .. } => {
                el = el
                    .child(Icon::new(Lucide("git-branch")).size(u(14.)).text_color(c.placeholder))
                    .child(tipped(label(row.label.clone(), &row.positions, if *dim { c.placeholder } else { c.text })))
                    .when(*trunk, |el| el.child(Icon::new(Lucide("milestone")).size(u(13.)).text_color(c.placeholder)));
            }
            Kind::Review { draft, current, author, checks } => {
                let w = crate::diff_style::work(cx);
                let tint = match checks.as_deref() {
                    Some("failure") => w.removed,
                    Some("pending") => w.warning,
                    _ if *draft => c.placeholder,
                    _ if *current => c.accent,
                    _ => c.success,
                };
                el = el
                    .child(Icon::new(Lucide(if *draft { "git-pull-request-draft" } else { "git-pull-request" })).size(u(14.)).text_color(tint))
                    .child(tipped(label(row.label.clone(), &[], if *draft { c.muted } else { c.text })))
                    .when(*draft, |el| el.child(div().flex_none().text_size(u(11.5)).text_color(c.placeholder).child("draft")))
                    .when(!*draft, |el| el.child(div().flex_none().max_w(u(90.)).truncate().text_size(u(11.5)).text_color(c.placeholder).child(author.clone())));
            }
            Kind::Note { retry } => {
                el = el
                    .cursor_pointer()
                    .child(Icon::new(Lucide(if *retry { "rotate-cw" } else { "key-round" })).size(u(13.)).text_color(c.placeholder))
                    .child(div().flex_1().min_w_0().truncate().text_size(u(12.5)).text_color(c.muted).child(row.label.clone()))
                    .when(*retry, |el| el.child(div().flex_none().text_size(u(12.)).text_color(c.match_fg).child("Retry")))
                    .tooltip({
                        let tip = row.label.clone();
                        move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                    });
            }
            Kind::Tag { annotated, .. } => {
                el = el
                    .child(Icon::new(Lucide("tag")).size(u(14.)).text_color(c.muted))
                    .child(tipped(label(row.label.clone(), &row.positions, c.text)))
                    .when(!annotated, |el| el.child(div().text_size(u(11.5)).text_color(c.placeholder).child("light")));
            }
            Kind::Stash { branch, when, files, .. } => {
                let picked = matches!(row.key, Key::Stash(i) if self.picked_stashes.contains(&i));
                el = el
                    .when(picked, |el| el.bg(c.accent_soft))
                    .child(Icon::new(Lucide("archive")).size(u(14.)).text_color(c.muted))
                    .child(tipped(label(row.label.clone(), &[], c.text)))
                    .child(div().flex_none().text_size(u(11.5)).text_color(c.placeholder).child(format!(
                        "{}{} · {}",
                        branch.as_ref().map(|b| format!("{b} · ")).unwrap_or_default(),
                        files,
                        crate::shell_widgets::ago(*when)
                    )));
            }
            Kind::Worktree { current, branch, missing, .. } => {
                el = el
                    .child(Icon::new(Lucide("folder-git-2")).size(u(14.)).text_color(if *current { c.accent } else { c.muted }))
                    .child(tipped(label(row.label.clone(), &[], if *missing { c.muted } else { c.text })))
                    .when(*missing, |el| el.child(div().flex_none().text_size(u(11.5)).text_color(c.warning).child("missing")))
                    .child(div().text_size(u(11.5)).text_color(c.placeholder).truncate().max_w(u(110.)).child(branch.clone().unwrap_or_else(|| "detached".into())));
            }
            Kind::Submodule { state, .. } => {
                use gitnoob_core::submodule::State;
                let (txt, col) = match state {
                    State::Ready => ("", c.muted),
                    State::Absent => ("not cloned", c.placeholder),
                    State::Moved => ("moved", c.warning),
                    State::Conflicted => ("conflicted", c.danger),
                };
                el = el
                    .child(Icon::new(Lucide("package")).size(u(14.)).text_color(c.muted))
                    .child(label(row.label.clone(), &row.positions, c.text))
                    .when(!txt.is_empty(), |el| el.child(div().text_size(u(11.5)).text_color(col).child(txt)));
            }
            Kind::Lfs { installed } => {
                el = el
                    .border_t_1()
                    .border_color(c.border_strong)
                    .child(Icon::new(Lucide("hard-drive-download")).size(u(14.)).text_color(if *installed { c.muted } else { c.warning }))
                    .child(label(row.label.clone(), &[], if *installed { c.muted } else { c.warning }))
                    .when(*installed, |el| el.child(div().text_size(u(11.5)).text_color(c.placeholder).child("fetch files")));
            }
            Kind::Empty => {
                el = el.child(div().pl(u(20.)).text_size(u(13.)).text_color(c.placeholder).child(row.label.clone()));
                return el.into_any_element();
            }
            Kind::More => {
                el = el.child(div().pl(u(20.)).text_size(u(13.)).text_color(c.match_fg).child(row.label.clone()));
            }
        }

        // Clicks.
        let r = row.clone();
        el = el.on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            let prev = this.selected.replace(r.key.clone());
            window.focus(&this.focus_handle, cx);
            let m = ev.modifiers();
            let picking = (m.shift || m.secondary(cx)) && matches!(r.key, Key::Local(_));
            if !picking {
                this.picked.clear();
                this.pick_anchor = match &r.key {
                    Key::Local(n) => Some(n.clone()),
                    _ => None,
                };
            }
            match (&r.key, &r.kind) {
                (Key::Local(name), _) if picking => this.pick_branch(name, prev.as_ref(), m.shift),
                (Key::Local(name), Kind::Local { oid, .. }) if m.alt => this.solo_click(format!("refs/heads/{name}"), oid.clone(), cx),
                (Key::Remote(name), Kind::Remote { oid, .. }) if m.alt => this.solo_click(format!("refs/remotes/{name}"), oid.clone(), cx),
                (Key::Stash(i), _) if m.platform => {
                    if !this.picked_stashes.remove(i) {
                        this.picked_stashes.insert(*i);
                    }
                }
                _ => {
                    if !is_header || ev.click_count() == 1 {
                        this.activate(&r, ev.click_count() >= 2, window, cx);
                    }
                }
            }
            cx.notify();
        }));

        // Drag sources and drop targets.
        match (&row.key, &row.kind) {
            (Key::Local(name), _) => {
                let target = name.clone();
                let drag = DragBranch { name: name.clone(), remote: false };
                el = el
                    .on_drag(drag, |d, _, _, cx| cx.new(|_| DragLabel(d.name.clone().into(), "git-branch")))
                    .drag_over::<DragBranch>(move |s, _, _, _| s.bg(c.accent_soft).border_1().border_color(c.accent))
                    .drag_over::<DragCommit>(move |s, _, _, _| s.bg(c.accent_soft).border_1().border_color(c.accent))
                    .drag_over::<DragStash>(move |s, _, _, _| s.bg(c.accent_soft).border_1().border_color(c.accent));
                let (t1, t2, t3) = (target.clone(), target.clone(), target);
                el = el
                    .on_drop(cx.listener(move |this, d: &DragBranch, window, cx| ops::drop_on_branch(&this.project, Dropped::Branch(d.clone()), &t1, window, cx)))
                    .on_drop(cx.listener(move |this, d: &DragCommit, window, cx| ops::drop_on_branch(&this.project, Dropped::Commit(d.clone()), &t2, window, cx)))
                    .on_drop(cx.listener(move |this, d: &DragStash, window, cx| ops::drop_on_branch(&this.project, Dropped::Stash(d.index, d.message.clone()), &t3, window, cx)));
            }
            (Key::Remote(name), _) => {
                el = el.on_drag(DragBranch { name: name.clone(), remote: true }, |d, _, _, cx| cx.new(|_| DragLabel(d.name.clone().into(), "git-branch")));
            }
            (Key::Stash(i), _) => {
                el = el.on_drag(DragStash { index: *i, message: row.label.to_string() }, |d, _, _, cx| cx.new(|_| DragLabel(d.message.clone().into(), "archive")));
            }
            _ => {}
        }

        let k = key.clone();
        el = el.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, _, cx| {
                // Right-clicking a picked branch keeps the picks for their menu; anything else drops them.
                if !matches!(&k, Key::Local(n) if this.picked.contains(n)) {
                    this.picked.clear();
                }
                this.selected = Some(k.clone());
                cx.notify();
            }),
        );
        let weak = cx.entity().downgrade();
        let row = row.clone();
        el.context_menu(move |menu, window, cx| {
            let Some(this) = weak.upgrade() else { return menu };
            this.update(cx, |this, cx| this.build_menu(&row, menu, window, cx))
        })
        .into_any_element()
    }

    fn render_tidy(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.project.read(cx);
        if p.tidy.is_empty() || !state::config(cx).global.suggest_tidy || self.mode(cx) != "branches" {
            return None;
        }
        let key: String = { let mut v: Vec<String> = p.tidy.iter().map(|t| format!("{}@{}", t.name, t.oid)).collect(); v.sort(); v.join(" ") };
        if p.tidy_dismissed == key {
            return None;
        }
        let c = ui(cx);
        let n = p.tidy.len();
        let project = self.project.clone();
        let p2 = self.project.clone();
        Some(
            h_flex()
                .mx(u(10.))
                .mb(u(6.))
                .pl(u(10.))
                .pr(u(6.))
                .py(u(6.))
                .gap(u(8.))
                .items_center()
                .rounded(px(4.))
                .border_1()
                .border_color(c.border)
                .bg(c.bg)
                .text_size(u(12.5))
                .child(Icon::new(Lucide("sparkles")).size(u(13.)).text_color(c.match_fg))
                // A narrow sidebar cuts the sentence, never the Review link.
                .child(div().flex_1().min_w_0().truncate().text_color(c.muted).child(format!("{n} branch{} look{} safe to delete", if n == 1 { "" } else { "es" }, if n == 1 { "s" } else { "" })))
                .child(div().id("tidy-review").flex_none().cursor_pointer().text_color(c.match_fg).hover(|s| s.underline()).child("Review").on_click(move |_, w, cx| crate::dialogs::tidy_dialog(&project, w, cx)))
                .child(crate::shell_widgets::dismiss_button("tidy-x", cx).on_click(move |_, _, cx| {
                    let key = key.clone();
                    p2.update(cx, |p, cx| {
                        p.tidy_dismissed = key;
                        cx.notify();
                    })
                }))
                .into_any_element(),
        )
    }
}

fn empty_row(id: &'static str, text: &str) -> Row {
    Row { key: Key::Empty(id), depth: 1, label: text.to_string().into(), positions: Vec::new(), kind: Kind::Empty }
}

/// Lays out `names` (sorted) as a folder tree by "/": folder rows (closable) and leaf rows
/// built by `leaf(full_name, label, positions_in_label, depth)`.
fn shelve(
    rows: &mut Vec<Row>,
    names: Vec<(String, Vec<usize>)>,
    scope: &str,
    base: usize,
    closed: &std::collections::BTreeSet<String>,
    searching: bool,
    mut leaf: impl FnMut(String, SharedString, Vec<usize>, usize) -> Row,
) {
    let mut trail: Vec<String> = Vec::new();
    let mut hidden: Option<usize> = None;
    for (name, pos) in names {
        let parts: Vec<&str> = name.split('/').collect();
        let dirs: Vec<String> = parts[..parts.len() - 1].iter().map(|s| s.to_string()).collect();
        let mut same = 0;
        while same < dirs.len() && same < trail.len() && dirs[same] == trail[same] {
            same += 1;
        }
        if let Some(h) = hidden
            && h >= same
        {
            hidden = None;
        }
        trail.truncate(same);
        for (i, d) in dirs.iter().enumerate().skip(same) {
            trail.push(d.to_string());
            if hidden.is_some() {
                continue;
            }
            let path = format!("{scope}:{}", trail.join("/"));
            let shut = !searching && closed.contains(&path);
            rows.push(Row { key: Key::Folder(path), depth: base + i, label: d.to_string().into(), positions: Vec::new(), kind: Kind::Folder { closed: shut } });
            if shut {
                hidden = Some(i);
            }
        }
        if hidden.is_none() {
            let prefix: usize = dirs.iter().map(|d| d.len() + 1).sum();
            let label = parts[parts.len() - 1].to_string();
            let lpos = pos.iter().filter(|p| **p >= prefix).map(|p| p - prefix).collect();
            let depth = base + dirs.len();
            drop(parts);
            rows.push(leaf(name, label.into(), lpos, depth));
        }
    }
}

impl Focusable for Sidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let mode = self.mode(cx);
        let mode_ix = if mode == "files" { 1 } else { 0 };
        let weak = cx.entity().downgrade();
        let header = h_flex().h(u(44.)).flex_none().px(u(10.)).gap(u(6.)).child(
            segmented(
                "sb-mode",
                &["Branches", "Files"],
                mode_ix,
                move |ix, window, cx| {
                    weak.update(cx, |this, cx| this.set_mode(if ix == 1 { "files" } else { "branches" }, window, cx)).ok();
                },
                cx,
            )
            .flex_1(),
        );

        let body: AnyElement = if mode == "files" {
            div().flex_1().min_h_0().child(self.files.clone()).into_any_element()
        } else {
            let sections = self.render_sections(window, cx);
            v_flex()
                .flex_1()
                .min_h_0()
                .child(
                    div().px(u(10.)).pb(u(10.)).flex_none().border_b_1().border_color(c.border_strong).child(
                        Input::new(&self.filter)
                            .h(u(30.))
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).size(u(14.)).text_color(c.placeholder)),
                    ),
                )
                .children(self.render_tidy(cx))
                .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                    if this.filter.read(cx).focus_handle(cx).is_focused(window) {
                        cx.stop_propagation();
                        if this.selected.is_none() {
                            this.move_selection(1, cx);
                        }
                        window.focus(&this.focus_handle, cx);
                        cx.notify();
                    }
                }))
                .child(
                    v_flex()
                        .id("sidebar-list")
                        .key_context("Sidebar")
                        .track_focus(&self.focus_handle)
                        .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_selection(-1, cx)))
                        .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
                        .on_action(cx.listener(|this, _: &OpenSelected, window, cx| {
                            if let Some(r) = this.selected_row() {
                                this.activate(&r, false, window, cx);
                            }
                        }))
                        .on_action(cx.listener(|this, _: &CollapseSelected, _, cx| this.expand_collapse(false, cx)))
                        .on_action(cx.listener(|this, _: &ExpandSelected, _, cx| this.expand_collapse(true, cx)))
                        .on_action(cx.listener(|this, _: &FilterSidebar, window, cx| this.filter.update(cx, |i, cx| i.focus(window, cx))))
                        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" && !this.query.is_empty() {
                                this.filter.update(cx, |i, cx| i.set_value("", window, cx));
                                cx.stop_propagation();
                            }
                        }))
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .children(sections),
                )
                .into_any_element()
        };
        let _ = window;
        let project = self.project.clone();
        v_flex()
            .size_full()
            .bg(c.sidebar)
            .pt(px(0.))
            .child(header)
            .child(body)
            .when(mode == "branches", |el| {
                el.child(
                    h_flex()
                        .h(u(36.))
                        .flex_none()
                        .px(u(8.))
                        .gap(u(2.))
                        .border_t_1()
                        .border_color(c.border_strong)
                        .child(icon_button("sb-tidy", Icon::new(Lucide("trash-2"))).tooltip("Tidy branches…").on_click({
                            let p = project.clone();
                            move |_, w, cx| crate::dialogs::tidy_dialog(&p, w, cx)
                        }))
                        .child(div().flex_1())
                        .child(icon_button("sb-collapse", Icon::new(Lucide("chevrons-down-up"))).tooltip("Collapse all").on_click(cx.listener(|this, _, _, cx| {
                            shell_store::update(cx, |s| {
                                for id in ["locals", "remotes", "reviews", "tags", "stashes", "worktrees", "submodules"] {
                                    s.closed_sections.insert(id.to_string());
                                }
                            });
                            this.rebuild(cx);
                            cx.notify();
                        }))),
                )
            })
    }
}
