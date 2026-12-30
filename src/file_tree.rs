//! Files tree (port of FileTree / useFileTree / useFileOps / fileTreeRows): the work tree as a
//! lazy tree, status colours, ignored files dimmed, new / rename / duplicate / move (drag onto a
//! folder) / cut-copy-paste / trash / stop tracking / ignore, file and folder history, blame,
//! files dropped in from the Finder, multi-select (⌘ / ⇧ click), filter, reveal.
//!
//! Two ways to find something. The box on top asks the core for any file of the repository. Typing
//! with the tree focused narrows the rows that are on screen (`narrow`), and reads nothing.
//!
//! Below the repository's files is the Scratches folder (`scratch.rs`), the same in every project.
//! It scrolls on its own, in a share of the height that can be dragged, so many scratches do not
//! push the files out. Its rows have paths no file can have (`scratch::is_row`), and nothing that goes to git or the
//! work tree may be handed one.
use crate::actions::*;
use crate::assets::Lucide;
use crate::ops;
use crate::project::{Project, ProjectEvent};
use crate::scratch;
use crate::shell_dialogs::{Prompt, confirm, copy, prompt};
use crate::shell_menu;
use crate::shell_store;
use crate::shell_widgets::{EdgeEvent, icon_button, resize_edge};
use crate::state;
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gitnoob_core::commands as cmd;
use gitnoob_core::files::Entry;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Icon, IconName, h_flex, v_flex};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

const ROW_H: f32 = 30.;
const INDENT: f32 = 14.;

/// Drag payload: files / folders from the tree.
#[derive(Clone, Debug)]
pub struct DragPaths(pub Vec<String>);

#[derive(Clone)]
struct Row {
    path: String,
    name: SharedString,
    depth: usize,
    dir: bool,
    open: bool,
    ignored: bool,
    loading: bool,
    /// Gone from disk but still in git: put back from the status, struck through.
    deleted: bool,
    /// Matched character positions in `name` (filter).
    positions: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Clip {
    Cut,
    Copy,
}

pub struct FileTree {
    project: Entity<Project>,
    /// What each folder holds, as last read. Only open folders are kept (and read again) after a
    /// refresh, so a long session does not keep every folder ever opened.
    children: HashMap<String, Arc<Vec<Entry>>>,
    loading: HashSet<String>,
    open: BTreeSet<String>,
    rows: Arc<Vec<Row>>,
    /// Each row's depth, for the indent guide of the cursor's block.
    depths: Arc<Vec<usize>>,
    selected: BTreeSet<String>,
    cursor: Option<String>,
    anchor: Option<String>,
    clip: Option<(Clip, Vec<String>)>,
    filter: Entity<InputState>,
    query: String,
    found: Option<Vec<gitnoob_core::files::Found>>,
    generation: u64,
    /// What was typed over the tree: only the rows on screen with it in their name show.
    typed: String,
    /// The click that ended a search, and what it was on. The rows move under the pointer then, so
    /// a double click's second half is still about that one.
    ended_on: Option<(std::time::Instant, String)>,
    /// The colour of each changed path and of every folder above one (see [`shared_status`]).
    status: HashMap<String, &'static str>,
    /// The status these colours were worked out from.
    status_of: Option<Arc<gitnoob_core::refs::WorkingStatus>>,
    /// Deleted files by folder: not on disk, so the listing leaves them out.
    deleted: HashMap<String, Vec<String>>,
    focus_handle: FocusHandle,
    scroll: UniformListScrollHandle,
    /// Where the Scratches folder is in `rows`; what comes after it is in the folder.
    scratches_at: Option<usize>,
    scratch_scroll: UniformListScrollHandle,
    /// The laid-out heights of the files and of the scratches under them (window pixels).
    heights: Rc<Cell<(f32, f32)>>,
    /// The edge between the two is held.
    edge: Rc<Cell<bool>>,
    /// Where the pointer took the edge, and the heights then.
    grab: Option<(Pixels, f32, f32)>,
    /// The scratches' share while the edge is dragged; saved when it is let go.
    share: Option<f32>,
    _subs: Vec<Subscription>,
}

impl FileTree {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Find a file…"));
        let subs = vec![
            cx.subscribe(&project, |this, _, ev: &ProjectEvent, cx| {
                if let ProjectEvent::Refreshed(r) = ev
                    && (r.status || r.refs)
                {
                    this.reload_open(cx);
                }
            }),
            cx.observe(&project, |this, _, cx| {
                if this.read_status(cx) {
                    this.rebuild(cx);
                    cx.notify();
                }
            }),
            cx.observe(&scratch::entity(cx), |this, _, cx| {
                this.rebuild(cx);
                cx.notify();
            }),
            cx.subscribe_in(&filter, window, |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.typed.clear();
                    this.query = input.read(cx).value().trim().to_string();
                    this.run_filter(cx);
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(r) = this.rows.iter().find(|r| !r.dir).cloned() {
                        this.open_file(&r.path, true, window, cx);
                    }
                }
                _ => {}
            }),
        ];
        let mut this = FileTree {
            project,
            children: HashMap::new(),
            loading: HashSet::new(),
            open: BTreeSet::new(),
            rows: Arc::new(Vec::new()),
            depths: Arc::new(Vec::new()),
            selected: BTreeSet::new(),
            cursor: None,
            anchor: None,
            clip: None,
            filter,
            query: String::new(),
            found: None,
            generation: 0,
            typed: String::new(),
            ended_on: None,
            status: HashMap::new(),
            status_of: None,
            deleted: HashMap::new(),
            focus_handle: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            scratches_at: None,
            scratch_scroll: UniformListScrollHandle::new(),
            heights: Rc::default(),
            edge: Rc::default(),
            grab: None,
            share: None,
            _subs: subs,
        };
        this.read_status(cx);
        this.load("", cx);
        // Debug (screenshots): `GITNOOB_HISTORY=<path>` (a trailing `/` for a folder) opens its history.
        static ONCE: std::sync::Once = std::sync::Once::new();
        if cfg!(debug_assertions)
            && let Ok(path) = std::env::var("GITNOOB_HISTORY")
            && !ONCE.is_completed()
        {
            ONCE.call_once(|| {});
            let project = this.project.clone();
            window.defer(cx, move |window, cx| {
                let folder = path.ends_with('/');
                crate::file_tree_history::open(project, path.trim_end_matches('/').to_string(), folder, window, cx)
            });
        }
        #[cfg(debug_assertions)]
        stress_tabs(this.project.clone(), window, cx);
        this
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    /// Works out the colours once per status read (the project notifies far more often); true
    /// when the status changed.
    fn read_status(&mut self, cx: &App) -> bool {
        let now = self.project.read(cx).status.clone();
        if match (&now, &self.status_of) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        } {
            return false;
        }
        self.status.clear();
        self.deleted.clear();
        if let Some(s) = &now {
            let mut files: HashMap<&str, &'static str> = HashMap::new();
            for e in s.staged.iter().chain(s.unstaged.iter()) {
                let k: &'static str = match e.kind.as_str() {
                    "added" | "untracked" => "added",
                    "deleted" => "deleted",
                    "renamed" => "renamed",
                    _ => "modified",
                };
                files.entry(e.path.as_str()).or_insert(k);
            }
            for p in &s.conflicted {
                files.insert(p.as_str(), "conflict");
            }
            for e in s.unstaged.iter().filter(|e| e.kind == "deleted") {
                let (dir, name) = e.path.rsplit_once('/').unwrap_or(("", &e.path));
                self.deleted.entry(dir.to_string()).or_default().push(name.to_string());
            }
            // Each folder above a change takes the colour its changes share.
            let mut folders: HashMap<&str, &'static str> = HashMap::new();
            for (path, k) in &files {
                let mut at = *path;
                while let Some((dir, _)) = at.rsplit_once('/') {
                    let e = folders.entry(dir).or_insert(k);
                    *e = shared_status([*e, *k].into_iter()).unwrap_or(k);
                    at = dir;
                }
            }
            self.status = files.into_iter().chain(folders).map(|(p, k)| (p.to_string(), k)).collect();
        }
        self.status_of = now;
        true
    }

    fn load(&mut self, dir: &str, cx: &mut Context<Self>) {
        if !self.loading.insert(dir.to_string()) {
            return;
        }
        let d = dir.to_string();
        let task = self.project.read(cx).call(cx, move |s| cmd::list_dir(s, d));
        let dir = dir.to_string();
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                this.loading.remove(&dir);
                match res {
                    Ok(entries) => {
                        this.children.insert(dir, Arc::new(entries));
                    }
                    Err(_) => {
                        this.children.insert(dir.clone(), Arc::new(Vec::new()));
                        this.open.remove(&dir);
                    }
                }
                this.rebuild(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.rebuild(cx);
    }

    /// Re-reads every folder that is open (after a refresh), keeping the old rows meanwhile, and
    /// forgets the closed ones (they are read again when opened).
    fn reload_open(&mut self, cx: &mut Context<Self>) {
        let open = &self.open;
        self.children.retain(|dir, _| dir.is_empty() || open.contains(dir));
        let mut dirs: Vec<String> = vec![String::new()];
        dirs.extend(self.open.iter().cloned());
        for d in dirs {
            self.loading.remove(&d);
            self.load(&d, cx);
        }
        scratch::reload(cx);
    }

    fn rebuild(&mut self, cx: &App) {
        let show_ignored = shell_store::get(cx).tree_show_ignored;
        let mut rows = Vec::new();
        if let Some(found) = &self.found {
            // Filter rows show the whole path; the core gives indices into it.
            for f in found {
                rows.push(Row { path: f.path.clone(), name: f.path.clone().into(), depth: 0, dir: f.dir, open: false, ignored: f.ignored, loading: false, deleted: false, positions: f.indices.iter().map(|i| *i as usize).collect() });
            }
        } else {
            self.walk("", 0, show_ignored, &mut rows);
            // Not before the files above them are read, or they would jump down a moment later.
            if self.children.contains_key("") {
                scratch_rows(shell_store::get(cx).scratches_open, &scratch::entity(cx).read(cx).files, &mut rows);
            }
        }
        if !self.typed.is_empty() {
            rows = narrow(rows, &self.typed);
        }
        self.depths = Arc::new(rows.iter().map(|r| r.depth).collect());
        self.scratches_at = rows.iter().rposition(|r| r.path == scratch::ROOT);
        self.rows = Arc::new(rows);
    }

    /// Brings row `ix` into view, in the list it is in. The Scratches folder itself always is.
    fn scroll_to(&self, ix: usize, strategy: ScrollStrategy) {
        match self.scratches_at {
            Some(at) if ix == at => {}
            Some(at) if ix > at => self.scratch_scroll.scroll_to_item(ix - at - 1, strategy),
            _ => self.scroll.scroll_to_item(ix, strategy),
        }
    }

    /// The edge above the Scratches folder was pressed, moved, let go or double clicked.
    fn scratch_edge(&mut self, ev: EdgeEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            EdgeEvent::Start(y) => {
                let (files, scratches) = self.heights.get();
                self.grab = Some((y, files, scratches));
            }
            EdgeEvent::Move(y) => {
                let (Some((from, files, scratches)), Some(at)) = (self.grab, self.scratches_at) else { return };
                let tall = |rows: usize| f32::from(u(list_height(rows)).to_pixels(window.rem_size()));
                let share = share_after(files, scratches, f32::from(y - from), tall(at), tall(self.rows.len() - at - 1), tall(3));
                self.share = share.or(self.share);
            }
            EdgeEvent::End | EdgeEvent::Reset => {
                self.grab = None;
                let share = if matches!(ev, EdgeEvent::Reset) { Some(shell_store::UiState::default().scratches_share) } else { self.share };
                self.share = None;
                if let Some(share) = share {
                    shell_store::update(cx, |s| s.scratches_share = share);
                    // The other projects' trees have the same share.
                    scratch::entity(cx).update(cx, |_, cx| cx.notify());
                }
            }
        }
        cx.notify();
    }

    /// The rows in `range` as a list that scrolls on its own, as tall as `weight` gives it but
    /// not taller than its rows.
    fn render_list(&self, id: &'static str, range: std::ops::Range<usize>, weight: f32, cx: &mut Context<Self>) -> AnyElement {
        let start = range.start;
        let scratches = self.scratches_at.is_some_and(|at| start > at);
        let scroll = if scratches { &self.scratch_scroll } else { &self.scroll };
        let list = uniform_list(
            id,
            range.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let rows = this.rows.clone();
                let focused = this.focus_handle.contains_focused(window, cx);
                let active = this.active_guide();
                range.filter_map(|i| rows.get(start + i).map(|row| this.render_row(start + i, row, focused, active, cx))).collect::<Vec<_>>()
            }),
        )
        .track_scroll(scroll)
        .size_full();
        let heights = self.heights.clone();
        let probe = canvas(
            move |bounds, _, _| {
                let (files, below) = heights.get();
                let h = f32::from(bounds.size.height);
                heights.set(if scratches { (files, h) } else { (h, below) });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let content = list_height(range.len());
        div()
            .relative()
            .w_full()
            .flex_grow(weight)
            .flex_shrink(1.)
            .flex_basis(px(0.))
            .min_h(u(content.min(list_height(3))))
            .max_h(u(content))
            .child(probe)
            .child(list)
            .vertical_scrollbar(scroll)
            .into_any_element()
    }

    /// The indent guide of the block the cursor is in.
    fn active_guide(&self) -> Option<(usize, usize, usize)> {
        let sel = self.cursor.as_ref().and_then(|p| self.rows.iter().position(|r| &r.path == p));
        crate::shell_widgets::active_block(&self.depths, sel)
    }

    /// The files, and under them the Scratches folder: its own row, always in view, and what is
    /// in it.
    fn render_lists(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let count = self.rows.len();
        let files = self.scratches_at.unwrap_or(count);
        let mut out = Vec::new();
        let share = self.share.unwrap_or(shell_store::get(cx).scratches_share).clamp(0.01, 0.99);
        if files > 0 {
            // In hundreds: flex weights that add up to less than 1 leave room unused.
            out.push(self.render_list("file-tree", 0..files, (1. - share) * 100., cx));
        }
        let Some(at) = self.scratches_at else { return out };
        let focused = self.focus_handle.contains_focused(window, cx);
        let open = count > at + 1;
        let weak = cx.entity().downgrade();
        let edge = (files > 0 && open).then(|| {
            resize_edge("ft-scratch-edge", Axis::Vertical, self.edge.clone(), move |ev, window, cx| { weak.update(cx, |this, cx| this.scratch_edge(ev, window, cx)).ok(); }, cx)
                .absolute()
                .left_0()
                .right_0()
                .top(px(-4.))
                .h(px(8.))
        });
        out.push(div().relative().flex_none().w_full().child(self.render_row(at, &self.rows[at], focused, self.active_guide(), cx)).children(edge).into_any_element());
        if open {
            out.push(self.render_list("file-tree-scratches", at + 1..count, share * 100., cx));
        }
        out
    }

    /// The rows under `dir`, in the core's order (folders first, then by name), with the
    /// deleted files of that folder among the files.
    fn walk(&self, dir: &str, depth: usize, show_ignored: bool, rows: &mut Vec<Row>) {
        let Some(entries) = self.children.get(dir) else { return };
        let mut gone: Vec<&String> = self.deleted.get(dir).map(|v| v.iter().filter(|n| !entries.iter().any(|e| &e.name == *n)).collect()).unwrap_or_default();
        gone.sort_by_key(|n| n.to_lowercase());
        let mut gone = gone.into_iter().peekable();
        let deleted_row = |name: &String| Row {
            path: if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") },
            name: name.clone().into(),
            depth,
            dir: false,
            open: false,
            ignored: false,
            loading: false,
            deleted: true,
            positions: Vec::new(),
        };
        for e in entries.iter().filter(|e| show_ignored || !e.ignored) {
            if !e.dir {
                while let Some(n) = gone.next_if(|n| n.to_lowercase() < e.name.to_lowercase()) {
                    rows.push(deleted_row(n));
                }
            }
            let open = e.dir && self.open.contains(&e.path);
            rows.push(Row {
                path: e.path.clone(),
                name: e.name.clone().into(),
                depth,
                dir: e.dir,
                open,
                ignored: e.ignored,
                loading: open && self.loading.contains(&e.path),
                deleted: false,
                positions: Vec::new(),
            });
            if open {
                self.walk(&e.path, depth + 1, show_ignored, rows);
            }
        }
        rows.extend(gone.map(deleted_row));
    }

    fn run_filter(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        if self.query.is_empty() {
            self.found = None;
            self.rebuild(cx);
            cx.notify();
            return;
        }
        let generation = self.generation;
        let q = self.query.clone();
        let root = self.project.read(cx).root.clone();
        let ignored = shell_store::get(cx).tree_show_ignored;
        let task = cx.background_spawn(async move {
            state::guard(|| gitnoob_core::files::find_paths(&root, &q, 300, generation, &[], false, ignored, true)).and_then(|r| r)
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.found = Some(res.unwrap_or_default());
                this.rebuild(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if path == scratch::ROOT {
            shell_store::update(cx, |s| s.scratches_open = !s.scratches_open);
            // Every project's tree shows the folder, and they all watch the list.
            scratch::entity(cx).update(cx, |_, cx| cx.notify());
        } else if !self.open.remove(path) {
            self.open.insert(path.to_string());
            // Read again even when known: it may have changed while closed.
            self.load(path, cx);
        }
        self.rebuild(cx);
        cx.notify();
    }

    /// Opens every ancestor of `path`, selects and scrolls to it.
    pub fn reveal(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |i, cx| i.set_value("", window, cx));
        self.query.clear();
        self.found = None;
        self.typed.clear();
        if scratch::is_row(path) && !shell_store::get(cx).scratches_open {
            shell_store::update(cx, |s| s.scratches_open = true);
        }
        let mut acc = String::new();
        let parts: Vec<&str> = if scratch::is_row(path) { Vec::new() } else { path.split('/').collect() };
        for part in &parts[..parts.len().saturating_sub(1)] {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            self.open.insert(acc.clone());
            if !self.children.contains_key(&acc) {
                self.load(&acc.clone(), cx);
            }
        }
        self.selected = [path.to_string()].into_iter().collect();
        self.cursor = Some(path.to_string());
        self.rebuild(cx);
        if let Some(ix) = self.rows.iter().position(|r| r.path == path) {
            self.scroll_to(ix, ScrollStrategy::Center);
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn open_file(&mut self, path: &str, keep: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = scratch::name_of(path) {
            let name = name.to_string();
            self.project.update(cx, |p, cx| p.open(CenterItem::Scratch { name, keep }, cx));
            return;
        }
        let root = self.project.read(cx).root.to_string_lossy().into_owned();
        shell_store::touch_recent_file(cx, &root, path);
        let path = path.to_string();
        self.project.update(cx, |p, cx| p.open(CenterItem::WorkFile { path, diff: false, staged: false, line: None, keep }, cx));
    }

    fn click(&mut self, row: &Row, ev: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = ev.modifiers();
        if let Some((at, path)) = self.ended_on.take()
            && ev.click_count() >= 2
            && at.elapsed().as_millis() < 700
        {
            if self.rows.iter().any(|r| r.path == path && !r.dir && !r.deleted) {
                self.open_file(&path, true, window, cx);
            }
            return;
        }
        window.focus(&self.focus_handle, cx);
        if m.platform {
            if !self.selected.remove(&row.path) {
                self.selected.insert(row.path.clone());
            }
            self.anchor = Some(row.path.clone());
        } else if m.shift {
            let a = self.anchor.clone().or(self.cursor.clone()).unwrap_or_else(|| row.path.clone());
            let ia = self.rows.iter().position(|r| r.path == a).unwrap_or(0);
            let ib = self.rows.iter().position(|r| r.path == row.path).unwrap_or(0);
            let (lo, hi) = (ia.min(ib), ia.max(ib));
            self.selected = self.rows[lo..=hi].iter().map(|r| r.path.clone()).collect();
        } else {
            self.selected = [row.path.clone()].into_iter().collect();
            self.anchor = Some(row.path.clone());
            if row.dir {
                if self.found.is_some() {
                    let p = row.path.clone();
                    self.reveal(&p, window, cx);
                    self.toggle(&row.path, cx);
                } else {
                    self.toggle(&row.path, cx);
                }
            } else if row.deleted {
                let path = row.path.clone();
                self.project.update(cx, |p, cx| p.open(CenterItem::WorkFile { path, diff: true, staged: false, line: None, keep: ev.click_count() >= 2 }, cx));
            } else {
                self.open_file(&row.path, ev.click_count() >= 2, window, cx);
            }
        }
        self.cursor = Some(row.path.clone());
        // Picked: the search has done its work. ⌘ and ⇧ are still picking.
        if !self.typed.is_empty() && !m.platform && !m.shift {
            self.ended_on = Some((std::time::Instant::now(), row.path.clone()));
            self.end_search(cx);
        }
        cx.notify();
    }

    fn move_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let cur = self.cursor.as_ref().and_then(|c| self.rows.iter().position(|r| &r.path == c));
        let next = match cur {
            None => 0,
            Some(i) => {
                let last = self.rows.len() as isize - 1;
                let step = |i: isize| (i + delta).clamp(0, last);
                let mut next = step(i as isize);
                // Past the folders that are only there to say where a match is.
                while self.only_leads(next as usize) && step(next) != next {
                    next = step(next);
                }
                if self.only_leads(next as usize) { i } else { next as usize }
            }
        };
        let path = self.rows[next].path.clone();
        self.cursor = Some(path.clone());
        self.selected = [path].into_iter().collect();
        self.scroll_to(next, ScrollStrategy::Top);
        cx.notify();
    }

    /// While typing: a folder that shows only because something in it matched.
    fn only_leads(&self, ix: usize) -> bool {
        !self.typed.is_empty() && self.rows.get(ix).is_some_and(|r| r.positions.is_empty())
    }

    /// Typed over the tree. True when the key was one for it: a character adds to what is typed,
    /// Backspace takes one off, Esc shows everything again.
    fn type_over(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control {
            return false;
        }
        match k.key.as_str() {
            "escape" if !self.typed.is_empty() => {
                self.end_search(cx);
                return true;
            }
            "backspace" if !self.typed.is_empty() => {
                self.typed.pop();
            }
            _ => {
                let Some(ch) = k.key_char.as_deref().filter(|c| !c.is_empty() && !c.chars().any(char::is_control)) else { return false };
                if self.typed.is_empty() && ch.trim().is_empty() {
                    return false;
                }
                self.typed.push_str(ch);
            }
        }
        if self.typed.is_empty() {
            self.end_search(cx);
            return true;
        }
        self.rebuild(cx);
        // On the best match, and nothing else selected: a key that acts on the selection must not
        // reach a row that is not on screen.
        let best = best_match(&self.rows, &self.typed);
        self.cursor = best.map(|ix| self.rows[ix].path.clone());
        self.anchor = self.cursor.clone();
        self.selected = self.cursor.iter().cloned().collect();
        self.scroll_to(best.unwrap_or(0), ScrollStrategy::Top);
        cx.notify();
        true
    }

    /// Every row is back, with the one the keyboard is on in view. Something was picked, or the
    /// search was given up.
    fn end_search(&mut self, cx: &mut Context<Self>) {
        self.typed.clear();
        self.rebuild(cx);
        if let Some(ix) = self.cursor.as_ref().and_then(|c| self.rows.iter().position(|r| &r.path == c)) {
            self.scroll_to(ix, ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// The selected files and folders of the repository, scratches left out.
    fn selected_files(&self) -> Vec<String> {
        self.selected.iter().filter(|p| !scratch::is_row(p)).cloned().collect()
    }

    fn selected_scratches(&self) -> Vec<String> {
        self.selected.iter().filter_map(|p| scratch::name_of(p)).map(str::to_string).collect()
    }

    fn cursor_row(&self) -> Option<Row> {
        let c = self.cursor.as_ref()?;
        self.rows.iter().find(|r| &r.path == c).cloned()
    }

    /// The folder new things go into for `row` (itself when a folder, else its parent).
    fn folder_of(row: Option<&Row>) -> String {
        match row {
            Some(r) if scratch::is_row(&r.path) => String::new(),
            Some(r) if r.dir => r.path.clone(),
            Some(r) => r.path.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default(),
            None => String::new(),
        }
    }

    fn targets(&self, row: &Row) -> Vec<String> {
        if self.selected.contains(&row.path) && self.selected.len() > 1 {
            self.selected_files()
        } else {
            vec![row.path.clone()]
        }
    }

    // ---------------------------------------------------------------------------- file ops

    fn create(&mut self, dir: String, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.clone();
        let weak = cx.entity().downgrade();
        let title = if folder { "New folder" } else { "New file" };
        let where_ = if dir.is_empty() { "the top of the repository".to_string() } else { dir.clone() };
        prompt(
            window,
            cx,
            Prompt::new(title).label(format!("Name, in {where_}")).hint("Slashes make folders on the way: src/new/file.rs").ok("Create"),
            move |name, window, cx| {
                let path = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
                let p2 = path.clone();
                // The core answers with the new path: nothing to toast.
                project.update(cx, |p, cx| p.op(format!("{title}…"), move |s| cmd::create_path(s, p2, Some(folder)), |_, _, _| {}, cx));
                if !folder {
                    let p3 = path.clone();
                    project.update(cx, |p, cx| p.open(CenterItem::WorkFile { path: p3, diff: false, staged: false, line: None, keep: true }, cx));
                }
                weak.update(cx, |this, cx| this.reveal(&path, window, cx)).ok();
            },
        );
    }

    fn rename(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.clone();
        let from = row.path.clone();
        let name = row.path.rsplit('/').next().unwrap_or(&row.path).to_string();
        let dir = row.path.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
        let weak = cx.entity().downgrade();
        prompt(window, cx, Prompt::new(format!("Rename {name}")).label("New name").initial(name).ok("Rename"), move |to, window, cx| {
            let to = if dir.is_empty() { to } else { format!("{dir}/{to}") };
            let f = from.clone();
            let weak = weak.clone();
            let window = window.window_handle();
            flush_editors(&project, cx);
            let from = from.clone();
            project.update(cx, |p, cx| {
                p.op("Renaming…", move |s| cmd::rename_path(s, f, to), move |_, res, cx| {
                    // The core answers with the new path: show it in the tree, and move the
                    // file's tabs there.
                    if let Ok(path) = res {
                        let project = cx.entity();
                        window
                            .update(cx, |_, window, cx| {
                                follow_moves(&project, vec![(from, Some(path.clone()))], window, cx);
                                weak.update(cx, |this, cx| this.reveal(&path, window, cx)).ok();
                            })
                            .ok();
                    }
                }, cx)
            });
        });
    }

    fn trash(&mut self, paths: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let project = self.project.clone();
        let what = if paths.len() == 1 { paths[0].clone() } else { format!("{} items", paths.len()) };
        confirm(window, cx, format!("Delete {what}?"), "It goes to the Trash, so you can still get it back from there.", "Move to Trash", true, move |window, cx| {
            let p = paths.clone();
            let gone: Vec<(String, Option<String>)> = paths.iter().map(|p| (p.clone(), None)).collect();
            flush_editors(&project, cx);
            ops::run_msg(&project, "Delete", cx, move |s| cmd::trash_paths(s, p));
            // Their tabs close (one holding edits that are not on disk stays open).
            follow_moves(&project, gone, window, cx);
        });
    }

    fn paste(&mut self, dest: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, paths)) = self.clip.clone() else { return };
        let project = self.project.clone();
        match kind {
            Clip::Cut => {
                self.clip = None;
                move_paths(&project, paths, dest, window, cx);
            }
            Clip::Copy => {
                project.update(cx, |p, cx| p.op("Copying…", move |s| cmd::copy_paths(s, paths, dest), |_, _, _| {}, cx));
            }
        }
    }

    fn drop_on(&mut self, paths: Vec<String>, dest: String, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<String> = paths.into_iter().filter(|p| *p != dest && !dest.starts_with(&format!("{p}/"))).collect();
        if paths.is_empty() {
            return;
        }
        move_paths(&self.project, paths, dest, window, cx);
    }

    /// What the status lists at or under `paths`: (unstaged tracked changes, untracked, staged,
    /// conflicted). A folder never goes to git as a pathspec; its changed files do.
    fn changes_under(&self, paths: &[String], cx: &App) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
        let Some(s) = self.project.read(cx).status.clone() else { return Default::default() };
        let inside = |p: &str| paths.iter().any(|t| p == t || p.starts_with(&format!("{t}/")));
        let conflicted: Vec<String> = s.conflicted.iter().filter(|p| inside(p)).cloned().collect();
        let mut tracked = Vec::new();
        let mut untracked = Vec::new();
        for e in s.unstaged.iter().filter(|e| inside(&e.path) && !s.conflicted.contains(&e.path)) {
            if e.kind == "untracked" { untracked.push(e.path.clone()) } else { tracked.push(e.path.clone()) }
        }
        let staged = s.staged.iter().filter(|e| inside(&e.path)).map(|e| e.path.clone()).collect();
        (tracked, untracked, staged, conflicted)
    }

    /// Files and folders dropped in from the Finder: copied into `dest` (`fileops::import_paths`).
    fn import_external(&mut self, paths: Vec<std::path::PathBuf>, dest: String, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let project = self.project.clone();
        ops::run_msg(&project, "Copying in", cx, move |s| gitnoob_core::fileops::import_paths(s, &paths, &dest));
    }

    fn build_menu(weak: WeakEntity<Self>, row: &Row, menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        use shell_menu::item;
        let Some(this) = weak.upgrade() else { return menu };
        if scratch::is_row(&row.path) {
            return scratch_row_menu(this, row, menu, cx);
        }
        let (project, targets, has_clip, root) = {
            let t = this.read(cx);
            (t.project.clone(), t.targets(row), t.clip.is_some(), t.project.read(cx).root.clone())
        };
        let files: Vec<String> = this.read(cx).rows.iter().filter(|r| !r.dir && targets.contains(&r.path)).map(|r| r.path.clone()).collect();
        let (tracked, untracked, staged, conflicted) = this.read(cx).changes_under(&targets, cx);
        let many = targets.len() > 1;
        let icon = |n: &'static str| Icon::new(Lucide(n));
        let here = Self::folder_of(Some(row));
        let mut m = shell_menu::menu(menu);
        macro_rules! with_this {
            (|$this:ident, $w:ident, $cx:ident| $body:expr) => {{
                let weak = weak.clone();
                move |_: &ClickEvent, $w: &mut Window, $cx: &mut App| {
                    weak.update($cx, |$this, $cx| {
                        let _ = (&$w, &$cx);
                        $body
                    })
                    .ok();
                }
            }};
        }
        let plural = |n: usize| if n == 1 { String::new() } else { format!(" {n} files") };

        // Open.
        let path = row.path.clone();
        if many {
            m = m.label(format!("{} items", targets.len()));
            if !files.is_empty() {
                let f = files.clone();
                m = m.item(item(format!("Open {} files", files.len())).icon(icon("file-text")).on_click(with_this!(|this, w, cx| {
                    for p in &f {
                        this.open_file(p, true, w, cx);
                    }
                })));
            }
        } else if row.dir {
            let (p1, p2) = (path.clone(), path.clone());
            m = m
                .item(item(if row.open { "Close" } else { "Open" }).icon(icon("folder")).on_click(with_this!(|this, w, cx| this.toggle(&p1, cx))))
                .item(item("Search in folder…").icon(icon("text-search")).on_click(move |_, w, cx| crate::search_view::open_in_folder(p2.clone(), w, cx)))
                .separator()
                .item(item("New file…").icon(icon("file-plus")).on_click({
                    let h = here.clone();
                    with_this!(|this, w, cx| this.create(h.clone(), false, w, cx))
                }))
                .item(item("New folder…").icon(icon("folder-plus")).on_click({
                    let h = here.clone();
                    with_this!(|this, w, cx| this.create(h.clone(), true, w, cx))
                }));
        } else {
            let changed = !tracked.is_empty() || !untracked.is_empty() || !staged.is_empty();
            let (p1, p2, p3) = (path.clone(), path.clone(), path.clone());
            let staged_only = tracked.is_empty() && untracked.is_empty() && !staged.is_empty();
            m = m
                .item(item("Open").icon(icon("file-text")).on_click(with_this!(|this, w, cx| this.open_file(&p1, true, w, cx))))
                .when(changed, |m| {
                    let pj = project.clone();
                    m.item(item("Open diff").icon(icon("file-diff")).on_click(move |_, _, cx| {
                        let p = p2.clone();
                        pj.update(cx, |pr, cx| pr.open(CenterItem::WorkFile { path: p, diff: true, staged: staged_only, line: None, keep: true }, cx))
                    }))
                })
                .item(item("Open with default app").icon(icon("external-link")).on_click({
                    let pj = project.clone();
                    move |_, _, cx| {
                        let p = p3.clone();
                        pj.read(cx).call(cx, move |s| cmd::open_default(s, p)).detach();
                    }
                }));
        }

        // Stage, unstage, discard, resolve.
        let stageable: Vec<String> = tracked.iter().chain(untracked.iter()).cloned().collect();
        if !stageable.is_empty() || !staged.is_empty() || !conflicted.is_empty() {
            m = m.separator();
        }
        if !many && !row.dir && conflicted.len() == 1 {
            let (pj, p) = (project.clone(), conflicted[0].clone());
            m = m.item(item("Resolve the conflict…").icon(icon("git-merge")).on_click(move |_, _, cx| {
                let path = p.clone();
                pj.update(cx, |pr, cx| pr.open(CenterItem::Conflict { path }, cx))
            }));
        }
        if !stageable.is_empty() {
            let (pj, v) = (project.clone(), stageable.clone());
            let label = if row.dir || many { format!("Stage{}", plural(stageable.len())) } else { "Stage".into() };
            m = m.item(item(label).icon(icon("plus")).on_click(move |_, _, cx| {
                let v = v.clone();
                ops::run_msg(&pj, "Stage", cx, move |s| cmd::stage(s, v));
            }));
        }
        if !staged.is_empty() {
            let (pj, v) = (project.clone(), staged.clone());
            let label = if row.dir || many { format!("Unstage{}", plural(staged.len())) } else { "Unstage".into() };
            m = m.item(item(label).icon(icon("minus")).on_click(move |_, _, cx| {
                let v = v.clone();
                ops::run_msg(&pj, "Unstage", cx, move |s| cmd::unstage(s, v));
            }));
        }
        if !tracked.is_empty() {
            let (pj, v) = (project.clone(), tracked.clone());
            let label = if row.dir || many { format!("Discard changes to{}…", plural(tracked.len())) } else { "Discard changes…".into() };
            m = m.item(item(label).icon(icon("rotate-ccw")).danger().on_click(move |_, w, cx| crate::changes::confirm_discard(&pj, v.clone(), w, cx)));
        }

        // Edit.
        m = m.separator();
        if many {
            let (t1, t2, t3) = (targets.clone(), targets.clone(), targets.clone());
            m = m
                .item(item("Cut").icon(icon("scissors")).keys("⌘X").on_click(with_this!(|this, w, cx| this.clip = Some((Clip::Cut, t1.clone())))))
                .item(item("Copy").icon(icon("copy")).keys("⌘C").on_click(with_this!(|this, w, cx| this.clip = Some((Clip::Copy, t2.clone())))))
                .item(item("Copy paths").icon(icon("clipboard-copy")).on_click(move |_, _, cx| copy(cx, t3.join("\n"), "Paths")));
        } else {
            let (p1, p2, p3) = (path.clone(), path.clone(), path.clone());
            let h3 = here.clone();
            let r2 = row.clone();
            m = m
                .item(item("Cut").icon(icon("scissors")).keys("⌘X").on_click(with_this!(|this, w, cx| this.clip = Some((Clip::Cut, vec![p1.clone()])))))
                .item(item("Copy").icon(icon("copy")).keys("⌘C").on_click(with_this!(|this, w, cx| this.clip = Some((Clip::Copy, vec![p2.clone()])))))
                .item(item(format!("Paste into {}", if h3.is_empty() { "the top" } else { h3.rsplit('/').next().unwrap_or(&h3) })).icon(icon("clipboard-paste")).keys("⌘V").disabled(!has_clip).on_click(with_this!(|this, w, cx| this.paste(h3.clone(), w, cx))))
                .item(item("Duplicate").icon(icon("copy-plus")).on_click({
                    let pj = project.clone();
                    move |_, _, cx| {
                        let p = p3.clone();
                        let dir = p.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
                        ops::run_msg(&pj, "Duplicate", cx, move |s| cmd::copy_paths(s, vec![p], dir).map(|_| String::new()));
                    }
                }))
                .item(item("Rename…").icon(icon("pencil")).keys("F2").on_click(with_this!(|this, w, cx| this.rename(&r2, w, cx))));
        }

        // Git: history, blame, ignore, stop tracking.
        let is_new = !untracked.is_empty() && tracked.is_empty() && staged.is_empty();
        let git_targets = targets.clone();
        let (dir, ignored) = (row.dir, row.ignored);
        let git_project = project.clone();
        m = m.separator().submenu_with_icon(Some(icon("git-branch")), "Git", window, cx, move |sm, _, _| {
            let mut sm = shell_menu::menu(sm);
            let project = git_project.clone();
            let path = git_targets.first().cloned().unwrap_or_default();
            if git_targets.len() == 1 {
                let (pj, p) = (project.clone(), path.clone());
                sm = sm.item(item(if dir { "Folder history" } else { "File history" }).icon(icon("history")).on_click(move |_, w, cx| crate::file_tree_history::open(pj.clone(), p.clone(), dir, w, cx)));
                if !dir {
                    let (pj, p) = (project.clone(), path.clone());
                    sm = sm.item(item("Blame").icon(icon("users")).disabled(is_new).on_click(move |_, _, cx| crate::file_tree_history::blame(&pj, p.clone(), cx)));
                }
            }
            if !ignored && git_targets.len() == 1 {
                let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                let ext = name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map(|(_, e)| format!("*.{e}"));
                let pattern = gitnoob_core::refs::ignore_rule(&path, dir);
                let (pj1, pj2, pat1, pat2) = (project.clone(), project.clone(), pattern.clone(), pattern.clone());
                sm = sm
                    .separator()
                    .item(item(format!("Ignore {pattern}")).icon(icon("eye-off")).on_click(move |_, _, cx| {
                        let p = pat1.clone();
                        ops::run_msg(&pj1, "Ignore", cx, move |s| cmd::add_to_gitignore(s, p, Some(false)));
                    }))
                    .item(item("Ignore only on this machine").on_click(move |_, _, cx| {
                        let p = pat2.clone();
                        ops::run_msg(&pj2, "Ignore", cx, move |s| cmd::add_to_gitignore(s, p, Some(true)));
                    }));
                if let Some(ext) = ext.filter(|_| !dir) {
                    let pj = project.clone();
                    sm = sm.item(item(format!("Ignore every {ext}")).on_click(move |_, _, cx| {
                        let p = ext.clone();
                        ops::run_msg(&pj, "Ignore", cx, move |s| cmd::add_to_gitignore(s, p, Some(false)));
                    }));
                }
            }
            if !ignored && !is_new {
                let (pj, v) = (project.clone(), git_targets.clone());
                sm = sm.separator().item(item("Stop tracking (keep on disk)").icon(icon("file-x")).on_click(move |_, _, cx| {
                    let v = v.clone();
                    ops::run_msg(&pj, "Stop tracking", cx, move |s| cmd::untrack_paths(s, v));
                }));
            }
            sm
        });

        // Paths, delete.
        if !many {
            let abs = root.join(&path);
            let (p6, abs2) = (path.clone(), abs.clone());
            m = m
                .separator()
                .item(item("Copy path").icon(icon("copy")).on_click(move |_, _, cx| copy(cx, p6.clone(), "Path")))
                .item(item("Copy full path").on_click(move |_, _, cx| copy(cx, abs2.display().to_string(), "Path")))
                .item(item(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Reveal in file manager" }).icon(icon("folder-open")).on_click(move |_, _, cx| cx.reveal_path(&abs)));
        }
        let t4 = targets.clone();
        m.separator().item(item(if many { format!("Delete {} items…", targets.len()) } else { "Delete…".into() }).icon(icon("trash-2")).keys("⌘⌫").danger().on_click(with_this!(|this, w, cx| this.trash(t4.clone(), w, cx))))
    }

    fn render_row(&self, ix: usize, row: &Row, focused: bool, active: Option<(usize, usize, usize)>, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        // Indent guides under every folder level above this row (centered on its chevron).
        let guides = (0..row.depth).map(move |l| (10. + l as f32 * INDENT + 6., active.is_some_and(|(al, s, e)| al == l && ix >= s && ix < e)));
        let selected = self.selected.contains(&row.path);
        let cursor = self.cursor.as_deref() == Some(row.path.as_str());
        let status = self.status.get(&row.path).copied();
        let cut = self.clip.as_ref().is_some_and(|(k, p)| *k == Clip::Cut && p.contains(&row.path));
        let w = crate::diff_style::work(cx);
        let color = match status {
            Some("added") => w.added,
            Some("deleted") => w.removed,
            Some("renamed") => w.renamed,
            Some("conflict") => w.warning,
            Some(_) => w.modified,
            None if row.ignored => c.placeholder,
            None => c.text,
        };
        let icons = state::config(cx).global.file_icons;
        let mut el = h_flex()
            .id(("ft", ix))
            .relative()
            .h(u(ROW_H))
            .w_full()
            .flex_none()
            .pl(u(10. + row.depth as f32 * INDENT))
            .pr(u(10.))
            .gap(u(6.))
            .text_size(u(13.5))
            .when(cut, |el| el.opacity(0.5))
            .map(|el| if selected && focused { el.bg(c.selected) } else if selected { el.bg(c.elevated) } else { el.hover(|s| s.bg(c.hover)) })
            .when(cursor && focused && !selected, |el| el.border_1().border_color(c.accent_soft))
            .children(crate::shell_widgets::indent_guides(guides, cx));
        if row.dir {
            el = el
                .child(Icon::new(if row.open { IconName::ChevronDown } else { IconName::ChevronRight }).size(u(12.)).text_color(c.placeholder))
                .child(Icon::new(Lucide(if row.path == scratch::ROOT { "folder-pen" } else if row.open { "folder-open" } else { "folder" })).size(u(14.)).text_color(if row.ignored { c.placeholder } else { c.muted }));
        } else {
            el = el.child(div().w(u(12.)).flex_none()).child(crate::file_icons::element(&row.name, 14., icons && !row.ignored, c.placeholder));
        }
        el = el
            .child(div().flex_1().min_w_0().truncate().text_color(color).when(row.deleted, |d| d.line_through()).child(crate::shell_fuzzy::highlighted(row.name.clone(), &row.positions, c.match_fg)))
            .when(row.loading, |el| el.child(div().text_size(u(11.5)).text_color(c.placeholder).child("…")));
        let r = row.clone();
        el = el.on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| this.click(&r, ev, window, cx)));
        let is_scratch = scratch::is_row(&row.path);
        if row.path == scratch::ROOT {
            // On top already when there are no files.
            el = el.when(ix > 0, |el| el.border_t_1().border_color(c.border)).child(
                div()
                    .id("new-scratch")
                    .flex_none()
                    .size(u(20.))
                    .rounded(px(3.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c.placeholder)
                    .hover(|s| s.bg(c.selected).text_color(c.text))
                    .child(Icon::new(IconName::Plus).size(u(13.)))
                    .tooltip(|window, cx| {
                        let keys = crate::shortcuts::hint("scratch.new", cx);
                        gpui_component::tooltip::Tooltip::new(format!("New scratch file ({keys})")).build(window, cx)
                    })
                    .on_click(|_, window, cx| {
                        cx.stop_propagation();
                        window.dispatch_action(Box::new(NewScratch), cx);
                    }),
            );
        }
        // Drag to move; folders (and the root area) take drops.
        let drag_paths = self.targets(row);
        el = if is_scratch {
            // Not part of the work tree: nothing is dragged out, and a drop here is not one on the
            // repository's top folder underneath.
            el.on_drop(|_: &DragPaths, _, cx| cx.stop_propagation()).on_drop(|_: &ExternalPaths, _, cx| cx.stop_propagation())
        } else {
            el.on_drag(DragPaths(drag_paths), |d, _, _, cx| {
            let label = if d.0.len() == 1 { d.0[0].rsplit('/').next().unwrap_or(&d.0[0]).to_string() } else { format!("{} items", d.0.len()) };
            cx.new(|_| crate::sidebar::DragLabel(label.into(), "file"))
            })
        };
        // A file row takes drops for the folder it is in.
        let dest = Self::folder_of(Some(row));
        let dest2 = dest.clone();
        el = el.when(!is_scratch, |el| {
            el.drag_over::<DragPaths>(move |s, _, _, _| s.bg(c.accent_soft))
                .on_drop(cx.listener(move |this, d: &DragPaths, window, cx| this.drop_on(d.0.clone(), dest.clone(), window, cx)))
                .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(c.accent_soft))
                .on_drop(cx.listener(move |this, d: &ExternalPaths, _, cx| {
                    cx.stop_propagation();
                    this.import_external(d.paths().to_vec(), dest2.clone(), cx)
                }))
        });
        let p = row.path.clone();
        el = el.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, _, cx| {
                if !this.selected.contains(&p) {
                    this.selected = [p.clone()].into_iter().collect();
                }
                this.cursor = Some(p.clone());
                cx.notify();
            }),
        );
        let weak = cx.entity().downgrade();
        let row = row.clone();
        el.context_menu(move |menu, window, cx| Self::build_menu(weak.clone(), &row, menu, window, cx))
        .into_any_element()
    }
}

/// How tall a list of `rows` rows is (design px).
fn list_height(rows: usize) -> f32 {
    rows as f32 * ROW_H
}

/// The scratches' share of the height once the edge above them moved by `by`, from the heights
/// both lists had. Neither gets taller than its rows (`all_files`, `all_scratches`) or smaller
/// than `least`; `None` when that leaves nothing to move.
fn share_after(files: f32, scratches: f32, by: f32, all_files: f32, all_scratches: f32, least: f32) -> Option<f32> {
    let total = files + scratches;
    let lo = all_files.min(least).max(total - all_scratches);
    let hi = (total - all_scratches.min(least)).min(all_files);
    (total > 0. && hi - lo > 1.).then(|| 1. - (files + by).clamp(lo, hi) / total)
}

/// The Scratches folder and, when it is open, what is in it.
fn scratch_rows(open: bool, files: &[String], rows: &mut Vec<Row>) {
    let row = |path: String, name: &str, depth: usize, dir: bool| Row {
        path,
        name: name.to_string().into(),
        depth,
        dir,
        open: dir && open,
        ignored: false,
        loading: false,
        deleted: false,
        positions: Vec::new(),
    };
    rows.push(row(scratch::ROOT.into(), "Scratches", 0, true));
    if open {
        rows.extend(files.iter().map(|name| row(scratch::row_path(name), name, 1, false)));
    }
}

/// The rows with `typed` somewhere in their name, whatever the case, and the folders those are in.
/// Only what is on screen is looked at: a folder that is shut answers for its own name.
fn narrow(rows: Vec<Row>, typed: &str) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    // The folders above the row at hand, and whether each is in `out` yet.
    let mut above: Vec<(Row, bool)> = Vec::new();
    for mut row in rows {
        above.truncate(row.depth);
        row.positions = letters(&row.name, typed);
        let shown = !row.positions.is_empty();
        if shown {
            for (folder, there) in above.iter_mut().filter(|(_, there)| !there) {
                out.push(folder.clone());
                *there = true;
            }
            out.push(row.clone());
        }
        above.push((row, shown));
    }
    out
}

/// Where `typed` first is in `name`, as the byte offset of each letter; empty when it is not.
fn letters(name: &str, typed: &str) -> Vec<usize> {
    let wanted: Vec<char> = typed.chars().flat_map(char::to_lowercase).collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    for (start, _) in name.char_indices() {
        let mut found = Vec::new();
        let mut left = wanted.as_slice();
        for (at, c) in name[start..].char_indices() {
            let lower: Vec<char> = c.to_lowercase().collect();
            let Some(rest) = left.strip_prefix(lower.as_slice()) else { break };
            found.push(start + at);
            left = rest;
            if left.is_empty() {
                return found;
            }
        }
    }
    Vec::new()
}

/// The match to put the keyboard on: a name that is what was typed, then one that starts with it,
/// then the first.
fn best_match(rows: &[Row], typed: &str) -> Option<usize> {
    let rank = |r: &Row| if r.positions[0] != 0 { 2 } else if r.name.chars().count() == typed.chars().count() { 0 } else { 1 };
    rows.iter().enumerate().filter(|(_, r)| !r.positions.is_empty()).min_by_key(|(ix, r)| (rank(r), *ix)).map(|(ix, _)| ix)
}

/// The menu on the Scratches folder, a scratch file, or several of them.
fn scratch_row_menu(tree: Entity<FileTree>, row: &Row, menu: PopupMenu, cx: &mut Context<PopupMenu>) -> PopupMenu {
    use shell_menu::item;
    let icon = |n: &'static str| Icon::new(Lucide(n));
    let menu = shell_menu::menu(menu);
    let new = |menu: PopupMenu, keys: String| menu.item(item("New scratch file…").icon(icon("file-plus")).keys(keys).on_click(|_, window, cx| window.dispatch_action(Box::new(NewScratch), cx)));
    let keys = crate::shortcuts::hint("scratch.new", cx);
    let Some(name) = scratch::name_of(&row.path).map(str::to_string) else {
        let folder = gitnoob_core::scratch::folder(&state::core(cx));
        return new(menu, keys).separator().item(item(if cfg!(target_os = "macos") { "Open in Finder" } else { "Open in file manager" }).icon(icon("folder-open")).on_click(move |_, _, cx| {
            let _ = std::fs::create_dir_all(&folder);
            cx.open_with_system(&folder);
        }));
    };
    let many = tree.read(cx).selected_scratches();
    if many.len() > 1 && many.contains(&name) {
        let n = many.len();
        return menu.label(format!("{n} scratch files")).item(item(format!("Delete {n} files…")).icon(icon("trash-2")).keys("⌘⌫").danger().on_click(move |_, window, cx| scratch::delete_dialog(many.clone(), window, cx)));
    }
    let project = tree.read(cx).project.clone();
    let open = name.clone();
    let menu = menu.item(item("Open").icon(icon("file-text")).on_click(move |_, _, cx| {
        let name = open.clone();
        project.update(cx, |p, cx| p.open(CenterItem::Scratch { name, keep: true }, cx));
    }));
    crate::file_tab::scratch_menu(new(menu, keys).separator(), &name, false)
}

/// Writes every open editor's edits before the tree moves or deletes files under them.
fn flush_editors(project: &Entity<Project>, cx: &mut App) {
    if let Some(c) = center_of(project, cx) {
        c.update(cx, |c, cx| c.flush_all(cx));
    }
}

/// The center pane showing `project`'s files.
fn center_of(project: &Entity<Project>, cx: &App) -> Option<Entity<crate::center::Center>> {
    let app = crate::app::shell(cx)?;
    app.read(cx).tabs.iter().find(|t| t.project == *project).map(|t| t.center.clone())
}

/// Open tabs follow paths the tree moved (or close for deleted ones).
fn follow_moves(project: &Entity<Project>, moves: Vec<(String, Option<String>)>, window: &mut Window, cx: &mut App) {
    if let Some(c) = center_of(project, cx) {
        c.update(cx, |c, cx| c.follow_moves(&moves, window, cx));
    }
}

/// Moves paths into `dest` (drag onto a folder, Cut and Paste), and the tabs of what moved.
fn move_paths(project: &Entity<Project>, paths: Vec<String>, dest: String, window: &mut Window, cx: &mut App) {
    flush_editors(project, cx);
    let handle = window.window_handle();
    project.update(cx, |p, cx| {
        p.op("Moving…", move |s| cmd::move_paths(s, paths, dest), move |p, res, cx| {
            let Ok(m) = res else { return };
            if let Some(e) = m.error {
                p.notify(crate::views::Notice::error("Some items were not moved", e), cx);
            }
            let moves: Vec<(String, Option<String>)> = m.from.into_iter().zip(m.to.into_iter().map(Some)).collect();
            let project = cx.entity();
            handle.update(cx, |_, window, cx| follow_moves(&project, moves, window, cx)).ok();
        }, cx)
    });
}

/// Debug (memory checks): `GITNOOB_STRESS_TABS=<files>x<rounds>` opens that many files of the
/// repository as tabs, closes them all again, and prints the process's RSS after every round.
#[cfg(debug_assertions)]
fn stress_tabs(project: Entity<Project>, window: &mut Window, cx: &mut Context<FileTree>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let Ok(spec) = std::env::var("GITNOOB_STRESS_TABS") else { return };
    if ONCE.is_completed() {
        return;
    }
    ONCE.call_once(|| {});
    let (n, rounds) = spec.split_once('x').map(|(a, b)| (a.parse().unwrap_or(50), b.parse().unwrap_or(5))).unwrap_or((50usize, 5usize));
    let rss = || {
        let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok();
        out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
    };
    let list = project.read(cx).call(cx, |s| gitnoob_core::files::all_files(&s.path()?));
    cx.spawn_in(window, async move |_, cx| {
        let exec = cx.background_executor().clone();
        let wait = |ms: u64| exec.timer(std::time::Duration::from_millis(ms));
        let Ok(all) = list.await else { return };
        let files: Vec<String> = all.iter().filter(|p| !crate::editor_lang::is_image(p)).take(n).cloned().collect();
        wait(2000).await;
        eprintln!("stress: start rss {} KB, {} files", rss(), files.len());
        for round in 0..rounds {
            for f in &files {
                let item = CenterItem::WorkFile { path: f.clone(), diff: false, staged: false, line: None, keep: true };
                cx.update(|_, cx| project.update(cx, |p, cx| p.open(item, cx))).ok();
                wait(120).await;
            }
            wait(1500).await;
            eprintln!("stress: round {} open rss {} KB", round + 1, rss());
            cx.update(|window, cx| {
                let Some(app) = crate::app::shell(cx) else { return };
                let centers: Vec<_> = app.read(cx).tabs.iter().map(|t| t.center.clone()).collect();
                for c in centers {
                    c.update(cx, |c, cx| while c.close_active(window, cx) {});
                }
            })
            .ok();
            wait(2500).await;
            eprintln!("stress: round {} rss {} KB", round + 1, rss());
        }
    })
    .detach();
}

/// The colour a folder takes from the changes inside it: the one they share, "modified" once
/// they differ, and a conflict before anything else.
fn shared_status(kinds: impl Iterator<Item = &'static str>) -> Option<&'static str> {
    let mut shared: Option<&'static str> = None;
    for k in kinds {
        if k == "conflict" {
            return Some("conflict");
        }
        shared = Some(match shared {
            Some(s) if s != k => "modified",
            _ => k,
        });
    }
    shared
}

impl Focusable for FileTree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FileTree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let lists = self.render_lists(window, cx);
        let show_ignored = shell_store::get(cx).tree_show_ignored;
        let empty = self.rows.is_empty();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px(u(10.))
                    .pb(u(10.))
                    .gap(u(4.))
                    .flex_none()
                    .border_b_1()
                    .border_color(c.border_strong)
                    .child(div().flex_1().child(Input::new(&self.filter).h(u(30.)).cleanable(true).prefix(Icon::new(IconName::Search).size(u(14.)).text_color(c.placeholder))))
                    .child(icon_button("ft-new-file", Icon::new(Lucide("file-plus"))).tooltip("New file").on_click(cx.listener(|this, _, w, cx| {
                        if this.cursor.as_deref().is_some_and(scratch::is_row) {
                            w.dispatch_action(Box::new(NewScratch), cx);
                            return;
                        }
                        let dir = Self::folder_of(this.cursor_row().as_ref());
                        this.create(dir, false, w, cx)
                    })))
                    .child(icon_button("ft-new-folder", Icon::new(Lucide("folder-plus"))).tooltip("New folder").on_click(cx.listener(|this, _, w, cx| {
                        let dir = Self::folder_of(this.cursor_row().as_ref());
                        this.create(dir, true, w, cx)
                    })))
                    .child(
                        icon_button("ft-ignored", Icon::new(Lucide(if show_ignored { "eye" } else { "eye-off" })))
                            .tooltip(if show_ignored { "Hide ignored files" } else { "Show ignored files" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                shell_store::update(cx, |s| s.tree_show_ignored = !s.tree_show_ignored);
                                this.rebuild(cx);
                                cx.notify();
                            })),
                    )
                    .child(icon_button("ft-collapse", Icon::new(Lucide("chevrons-down-up"))).tooltip("Close every folder").on_click(cx.listener(|this, _, _, cx| {
                        this.open.clear();
                        this.children.retain(|dir, _| dir.is_empty());
                        this.rebuild(cx);
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .id("file-tree-wrap")
                    .key_context(if self.typed.is_empty() { "FileTree" } else { "FileTree FileTreeFilter" })
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        if this.type_over(ev, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .track_focus(&self.focus_handle)
                    .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_cursor(-1, cx)))
                    .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_cursor(1, cx)))
                    .on_action(cx.listener(|this, _: &OpenSelected, window, cx| {
                        if let Some(r) = this.cursor_row() {
                            if r.dir {
                                this.toggle(&r.path, cx);
                            } else {
                                this.open_file(&r.path, true, window, cx);
                            }
                            if !this.typed.is_empty() {
                                this.end_search(cx);
                            }
                        }
                    }))
                    .on_action(cx.listener(|this, _: &CollapseSelected, _, cx| {
                        if let Some(r) = this.cursor_row() {
                            if r.dir && r.open {
                                this.toggle(&r.path, cx);
                            } else if let Some((parent, _)) = r.path.rsplit_once('/') {
                                let parent = parent.to_string();
                                this.cursor = Some(parent.clone());
                                this.selected = [parent].into_iter().collect();
                                cx.notify();
                            }
                        }
                    }))
                    .on_action(cx.listener(|this, _: &ExpandSelected, _, cx| {
                        if let Some(r) = this.cursor_row()
                            && r.dir
                            && !r.open
                        {
                            this.toggle(&r.path, cx);
                            if !this.typed.is_empty() {
                                this.end_search(cx);
                            }
                        }
                    }))
                    .on_action(cx.listener(|this, _: &FilterSidebar, window, cx| this.filter.update(cx, |i, cx| i.focus(window, cx))))
                    .on_action(cx.listener(|this, _: &RenameSelected, window, cx| {
                        if let Some(r) = this.cursor_row() {
                            match scratch::name_of(&r.path) {
                                Some(name) => scratch::rename_dialog(name.to_string(), window, cx),
                                None if r.path == scratch::ROOT => {}
                                None => this.rename(&r, window, cx),
                            }
                        }
                    }))
                    .on_action(cx.listener(|this, _: &TrashSelected, window, cx| {
                        // One kind at a time: files of the repository and scratches do not go together.
                        let v = this.selected_files();
                        if v.is_empty() {
                            scratch::delete_dialog(this.selected_scratches(), window, cx);
                        } else {
                            this.trash(v, window, cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &gpui_component::input::Copy, _, cx| {
                        let v = this.selected_files();
                        if !v.is_empty() {
                            this.clip = Some((Clip::Copy, v));
                            cx.notify();
                        }
                    }))
                    .on_action(cx.listener(|this, _: &gpui_component::input::Cut, _, cx| {
                        let v = this.selected_files();
                        if !v.is_empty() {
                            this.clip = Some((Clip::Cut, v));
                            cx.notify();
                        }
                    }))
                    .on_action(cx.listener(|this, _: &gpui_component::input::Paste, window, cx| {
                        if this.cursor.as_deref().is_some_and(scratch::is_row) {
                            return;
                        }
                        let dest = Self::folder_of(this.cursor_row().as_ref());
                        this.paste(dest, window, cx);
                    }))
                    // A press anywhere else, an item of a row's menu included, ends the search too.
                    .when(!self.typed.is_empty(), |el| el.on_mouse_down_out(cx.listener(|this, _, _, cx| this.end_search(cx))))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .relative()
                    .drag_over::<DragPaths>(move |s, _, _, _| s.bg(c.accent_soft.opacity(0.4)))
                    .on_drop(cx.listener(|this, d: &DragPaths, window, cx| this.drop_on(d.0.clone(), String::new(), window, cx)))
                    .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(c.accent_soft.opacity(0.4)))
                    .on_drop(cx.listener(|this, d: &ExternalPaths, _, cx| this.import_external(d.paths().to_vec(), String::new(), cx)))
                    .children(lists)
                    .when(empty, |el| {
                        el.child(div().absolute().top(u(8.)).left(u(20.)).text_size(u(13.)).text_color(c.placeholder).child(if !self.typed.is_empty() { "Nothing on screen has that in its name" } else if self.query.is_empty() { "Loading…" } else { "No matching files" }))
                    })
                    // What was typed over the tree, clear of the rows it left.
                    .when(!self.typed.is_empty(), |el| {
                        el.child(
                            h_flex()
                                .absolute()
                                .bottom(u(8.))
                                .left(u(10.))
                                .max_w(relative(0.9))
                                .h(u(26.))
                                .pl(u(8.))
                                .pr(u(4.))
                                .gap(u(6.))
                                .rounded(px(4.))
                                .bg(c.popover)
                                .border_1()
                                .border_color(if empty { crate::diff_style::work(cx).warning } else { c.accent })
                                .shadow_md()
                                .text_size(u(13.))
                                .occlude()
                                .child(Icon::new(IconName::Search).size(u(12.)).flex_none().text_color(c.placeholder))
                                .child(div().min_w_0().truncate().child(self.typed.clone()))
                                .child(
                                    div()
                                        .id("ft-typed-clear")
                                        .flex_none()
                                        .size(u(18.))
                                        .rounded(px(3.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(c.muted)
                                        .hover(|s| s.bg(c.hover))
                                        .child(Icon::new(IconName::Close).size(u(12.)))
                                        .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Show everything (Esc)").build(window, cx))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.end_search(cx);
                                            window.focus(&this.focus_handle, cx);
                                        })),
                                ),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Row, best_match, letters, narrow, scratch_rows, share_after, shared_status};

    fn row(path: &str, open: Option<bool>) -> Row {
        Row {
            path: path.into(),
            name: path.rsplit('/').next().unwrap().to_string().into(),
            depth: path.matches('/').count(),
            dir: open.is_some(),
            open: open == Some(true),
            ignored: false,
            loading: false,
            deleted: false,
            positions: Vec::new(),
        }
    }

    /// The tree in the request this came from, `database` open.
    fn tree() -> Vec<Row> {
        vec![
            row("app", Some(false)),
            row("database", Some(true)),
            row("database/factories", Some(false)),
            row("database/seeders", Some(true)),
            row("database/seeders/SystemSeeder.php", None),
            row("database/schema", Some(false)),
            row("storage", Some(false)),
            row("system", Some(false)),
            row("artisan", None),
        ]
    }

    fn paths(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.path.as_str()).collect()
    }

    #[test]
    fn typing_leaves_the_rows_on_screen_that_have_it_and_their_folders() {
        let rows = narrow(tree(), "sys");
        assert_eq!(paths(&rows), ["database", "database/seeders", "database/seeders/SystemSeeder.php", "system"]);
        // The best match is the one that starts with it, and the folders on the way are not matches.
        assert!(rows[0].positions.is_empty());
        assert_eq!(best_match(&rows, "sys"), Some(2));
        assert_eq!(paths(&narrow(tree(), "system")).last(), Some(&"system"));
        assert_eq!(best_match(&narrow(tree(), "system"), "system"), Some(3));
        assert_eq!(paths(&narrow(tree(), "stor")), ["storage"]);
        assert!(narrow(tree(), "nothing").is_empty());
        // An open folder that matches does not bring what is in it.
        assert_eq!(paths(&narrow(tree(), "database")), ["database"]);
    }

    #[test]
    fn letters_ignore_case_and_count_bytes() {
        assert_eq!(letters("README.md", "me"), [4, 5]);
        assert_eq!(letters("énorme.txt", "nor"), [2, 3, 4]);
        assert_eq!(letters("aab", "ab"), [1, 2]);
        assert!(letters("abc", "abcd").is_empty());
    }

    #[test]
    fn the_edge_above_the_scratches_stops_at_three_rows_and_at_the_last_one() {
        // 100 files and 50 scratches in 1000px, the edge at 700.
        let after = |by| share_after(700., 300., by, 3000., 1500., 90.).unwrap();
        assert!((after(-200.) - 0.5).abs() < 0.001);
        assert!((after(900.) - 0.09).abs() < 0.001);
        assert!((after(-900.) - 0.91).abs() < 0.001);
        // Four scratches never get more room than they fill.
        assert!((share_after(900., 100., -500., 3000., 120., 90.).unwrap() - 0.12).abs() < 0.001);
        // Everything fits: nothing to divide.
        assert_eq!(share_after(300., 120., 50., 300., 120., 90.), None);
    }

    #[test]
    fn scratches_come_after_the_files() {
        let files = ["a.json".to_string(), "b.md".to_string()];
        let mut rows = tree();
        scratch_rows(false, &files, &mut rows);
        assert_eq!(rows.last().unwrap().name.as_ref(), "Scratches");
        let mut rows = tree();
        scratch_rows(true, &files, &mut rows);
        assert_eq!(rows.len(), tree().len() + 3);
        assert_eq!(rows.last().unwrap().depth, 1);
        // They narrow like the rest.
        assert_eq!(narrow(rows, "b.md").len(), 2);
    }

    #[test]
    fn a_folder_takes_the_colour_its_changes_share() {
        assert_eq!(shared_status([].into_iter()), None);
        assert_eq!(shared_status(["added", "added"].into_iter()), Some("added"));
        assert_eq!(shared_status(["deleted"].into_iter()), Some("deleted"));
        assert_eq!(shared_status(["added", "deleted"].into_iter()), Some("modified"));
        assert_eq!(shared_status(["added", "conflict", "deleted"].into_iter()), Some("conflict"));
    }
}
