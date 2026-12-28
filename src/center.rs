//! The center pane: the tab strip (Graph | files | review | conflict | rebase), back/forward
//! history and preview tabs, following docs/development.md "Tabs and history". OWNER: work agent.
//!
//! - A single click previews (italic tab, replaced by the next preview); a double click keeps.
//! - A jump (⌘-click, search result: `CenterItem::Jump`) opens a preview marked `jumped`; Back
//!   closes it again while it is untouched.
//! - History holds tab switches, showing the graph, opening files and jumps; both stacks stop at
//!   100. ⌘[ / ⌘], the arrows in the strip and the mouse's side buttons walk it.
use crate::conflict_view::ConflictView;
use crate::diff_style::icon;
use crate::file_tab::{FileSpec, FileTab, FileTabEvent, OpenOpts};
use crate::graph::GraphView;
use crate::project::{Project, ProjectEvent};
use crate::rebase_view::RebaseView;
use crate::review_view::ReviewView;
use crate::theme::{u, ui};
use crate::views::{CenterItem, ViewEvent};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{Icon, IconName, h_flex, tooltip::Tooltip};

use crate::actions::{GoBack, GoForward};

actions!(center, [NextTab, PreviousTab, ShowGraph]);

const HISTORY: usize = 100;

fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([
            // Esc in a file tab (when nothing inside it wants Esc): back to the graph.
            KeyBinding::new("escape", ShowGraph, Some("FileTab")),
            KeyBinding::new("ctrl-tab", NextTab, Some("GitnoobCenter")),
            KeyBinding::new("ctrl-shift-tab", PreviousTab, Some("GitnoobCenter")),
            #[cfg(not(target_os = "macos"))]
            KeyBinding::new("alt-left", GoBack, Some("GitnoobCenter")),
            #[cfg(not(target_os = "macos"))]
            KeyBinding::new("alt-right", GoForward, Some("GitnoobCenter")),
        ]);
    });
}

enum TabView {
    File(Entity<FileTab>),
    Review(Entity<ReviewView>),
    Conflict(Entity<ConflictView>),
    Rebase(Entity<RebaseView>),
}

struct Tab {
    key: String,
    item: CenterItem,
    view: TabView,
    preview: bool,
    jumped: bool,
    _subs: Vec<Subscription>,
}

impl Tab {
    fn dirty(&self, cx: &App) -> bool {
        match &self.view {
            TabView::File(f) => f.read(cx).has_unsaved(cx),
            _ => false,
        }
    }
    fn closes_on_back(&self, cx: &App) -> bool {
        self.preview && self.jumped && !self.dirty(cx)
    }
    fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = match &self.view {
            TabView::File(v) => v.read(cx).focus_handle(cx),
            TabView::Review(v) => v.focus_handle(cx),
            TabView::Conflict(v) => v.focus_handle(cx),
            TabView::Rebase(v) => v.focus_handle(cx),
        };
        window.focus(&handle, cx);
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Place {
    Graph,
    Tab { key: String, item: CenterItem, jumped: bool },
}

pub struct Center {
    project: Entity<Project>,
    focus: FocusHandle,
    graph: Entity<GraphView>,
    tabs: Vec<Tab>,
    /// `None` = the graph.
    active: Option<usize>,
    back: Vec<Place>,
    forward: Vec<Place>,
    strip_scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl Center {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        crate::editor_lang::init();
        let graph = cx.new(|cx| GraphView::new(project.clone(), window, cx));
        let subs = vec![
            cx.observe(&project, |_, _, cx| cx.notify()),
            cx.subscribe_in(&project, window, |this, _, ev: &ProjectEvent, window, cx| match ev {
                ProjectEvent::Open(item) => this.open(item.clone(), window, cx),
                ProjectEvent::RevealCommit(_) => {
                    if this.active.is_some() {
                        this.show_graph(window, cx);
                    }
                }
                _ => {}
            }),
        ];
        let mut this = Self {
            project,
            focus: cx.focus_handle(),
            graph,
            tabs: Vec::new(),
            active: None,
            back: Vec::new(),
            forward: Vec::new(),
            strip_scroll: ScrollHandle::new(),
            _subs: subs,
        };
        this.debug_open(window, cx);
        this
    }

    /// `GITNOOB_OPEN=work:path|staged:path|file:path|jump:path|commit:oid:path|conflict:path|
    /// review:n|rebase:onto` (comma separated, debug builds) opens tabs at start, for screenshots.
    fn debug_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(debug_assertions) {
            return;
        }
        if let Ok(oid) = std::env::var("GITNOOB_SELECT") {
            self.project.update(cx, |p, cx| p.select_commit(Some(oid), cx));
        }
        if std::env::var("GITNOOB_SPLIT").is_ok() {
            crate::diff_view::set_split_default(true);
        }
        let Ok(spec) = std::env::var("GITNOOB_OPEN") else { return };
        for one in spec.split(',') {
            let parts: Vec<&str> = one.splitn(3, ':').collect();
            let item = match parts.as_slice() {
                ["work", path] => CenterItem::WorkFile { path: path.to_string(), diff: true, staged: false, line: None, keep: true },
                ["staged", path] => CenterItem::WorkFile { path: path.to_string(), diff: true, staged: true, line: None, keep: true },
                ["file", path] => CenterItem::WorkFile { path: path.to_string(), diff: false, staged: false, line: None, keep: true },
                ["jump", path] => CenterItem::Jump { path: path.to_string(), line: Some(3) },
                ["commit", oid, path] => CenterItem::CommitFile { oid: oid.to_string(), path: path.to_string(), diff: true, keep: true },
                ["conflict", path] => CenterItem::Conflict { path: path.to_string() },
                ["review", n] => CenterItem::Review { number: n.parse().unwrap_or(0) },
                ["rebase", onto] => CenterItem::Rebase { onto: onto.to_string() },
                _ => continue,
            };
            self.open(item, window, cx);
        }
    }

    /// The graph view (for the window: inline branch naming from the title bar or palette).
    #[cfg(debug_assertions)]
    pub fn graph(&self) -> &Entity<GraphView> {
        &self.graph
    }

    /// A pull or merge request is the open tab: the window hides the changes panel for it.
    pub fn showing_review(&self) -> bool {
        matches!(self.active.and_then(|i| self.tabs.get(i)).map(|t| &t.item), Some(CenterItem::Review { .. }))
    }

    fn current_place(&self) -> Place {
        match self.active.and_then(|i| self.tabs.get(i)) {
            None => Place::Graph,
            Some(t) => Place::Tab { key: t.key.clone(), item: t.item.clone(), jumped: t.jumped },
        }
    }

    fn push_history(&mut self) {
        let place = self.current_place();
        if self.back.last() != Some(&place) {
            self.back.push(place);
            if self.back.len() > HISTORY {
                self.back.remove(0);
            }
        }
        self.forward.clear();
    }

    fn find(&self, key: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.key == key)
    }

    fn activate(&mut self, ix: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.active = ix;
        match ix.and_then(|i| self.tabs.get(i)) {
            Some(t) => t.focus(window, cx),
            None => {
                let f = self.graph.read(cx).focus_handle();
                window.focus(&f, cx);
            }
        }
        if let Some(i) = ix {
            self.strip_scroll.scroll_to_item(i + 1);
        }
        cx.notify();
    }

    pub fn show_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.is_some() {
            self.push_history();
        }
        self.activate(None, window, cx);
    }

    pub fn open(&mut self, item: CenterItem, window: &mut Window, cx: &mut Context<Self>) {
        match item.clone() {
            CenterItem::Graph => self.show_graph(window, cx),
            CenterItem::Jump { path, line } => {
                self.open_file(FileSpec::Work { path }, OpenOpts { diff: false, staged: false, line, keep: false, jump: true }, item, window, cx)
            }
            CenterItem::WorkFile { path, diff, staged, line, keep } => {
                let item = CenterItem::WorkFile { path: path.clone(), diff, staged, line: None, keep: false };
                self.open_file(FileSpec::Work { path }, OpenOpts { diff, staged, line, keep, jump: false }, item, window, cx)
            }
            CenterItem::CommitFile { oid, path, diff, keep } => {
                let item = CenterItem::CommitFile { oid: oid.clone(), path: path.clone(), diff, keep: false };
                self.open_file(FileSpec::Commit { oid, path }, OpenOpts { diff, staged: false, line: None, keep, jump: false }, item, window, cx)
            }
            CenterItem::Scratch { name, keep } => {
                let item = CenterItem::Scratch { name: name.clone(), keep: false };
                self.open_file(FileSpec::Scratch { path: name }, OpenOpts { keep, ..Default::default() }, item, window, cx)
            }
            CenterItem::Conflict { path } => {
                let project = self.project.clone();
                self.open_other(format!("conflict:{path}"), item, window, cx, move |window, cx| {
                    TabView::Conflict(cx.new(|cx| ConflictView::new(project, path, window, cx)))
                })
            }
            CenterItem::Review { number } => {
                let project = self.project.clone();
                self.open_other(format!("review:{number}"), item, window, cx, move |window, cx| {
                    TabView::Review(cx.new(|cx| ReviewView::new(project, number, window, cx)))
                })
            }
            CenterItem::Rebase { onto } => {
                let project = self.project.clone();
                self.open_other("rebase".into(), item, window, cx, move |window, cx| {
                    TabView::Rebase(cx.new(|cx| RebaseView::new(project, onto, window, cx)))
                })
            }
        }
    }

    fn subscribe_view(&mut self, view: &TabView, key: String, window: &mut Window, cx: &mut Context<Self>) -> Vec<Subscription> {
        match view {
            TabView::File(v) => vec![cx.subscribe_in(v, window, move |this, _, ev: &FileTabEvent, window, cx| match ev {
                FileTabEvent::Edited => {
                    if let Some(i) = this.find(&key) {
                        this.tabs[i].preview = false;
                        this.tabs[i].jumped = false;
                    }
                    cx.notify();
                }
                FileTabEvent::Changed => cx.notify(),
                FileTabEvent::Close => {
                    if let Some(i) = this.find(&key) {
                        this.close_quietly(i, window, cx);
                    }
                }
                FileTabEvent::Open(item) => this.open(item.clone(), window, cx),
                FileTabEvent::StagedAway { next } => {
                    let Some(i) = this.find(&key) else { return };
                    if this.tabs[i].preview && this.active == Some(i) {
                        let item = CenterItem::WorkFile { path: next.clone(), diff: true, staged: false, line: None, keep: false };
                        this.project.update(cx, |p, cx| p.open(item, cx));
                    } else if let TabView::File(v) = &this.tabs[i].view {
                        v.update(cx, |v, cx| v.follow_staged(cx));
                    }
                }
            })],
            TabView::Review(v) => vec![cx.subscribe_in(v, window, on_view::<ReviewView>(key))],
            TabView::Conflict(v) => vec![cx.subscribe_in(v, window, on_view::<ConflictView>(key))],
            TabView::Rebase(v) => vec![cx.subscribe_in(v, window, on_view::<RebaseView>(key))],
        }
    }

    fn open_other(&mut self, key: String, item: CenterItem, window: &mut Window, cx: &mut Context<Self>, make: impl FnOnce(&mut Window, &mut Context<Self>) -> TabView) {
        if let Some(i) = self.find(&key) {
            if self.active != Some(i) {
                self.push_history();
            }
            self.activate(Some(i), window, cx);
            return;
        }
        self.push_history();
        let view = make(window, cx);
        let subs = self.subscribe_view(&view, key.clone(), window, cx);
        let at = self.active.map(|i| i + 1).unwrap_or(self.tabs.len());
        self.tabs.insert(at, Tab { key, item, view, preview: false, jumped: false, _subs: subs });
        self.activate(Some(at), window, cx);
    }

    fn open_file(&mut self, spec: FileSpec, opts: OpenOpts, item: CenterItem, window: &mut Window, cx: &mut Context<Self>) {
        let key = spec.key();
        if let Some(i) = self.find(&key) {
            if self.active != Some(i) {
                self.push_history();
                if opts.jump {
                    // A jump onto a tab that was already open: back never closes it.
                    self.tabs[i].jumped = false;
                }
            }
            if opts.keep {
                self.tabs[i].preview = false;
                self.tabs[i].jumped = false;
            }
            if let TabView::File(v) = &self.tabs[i].view {
                v.update(cx, |v, cx| v.retarget(&opts, window, cx));
            }
            self.activate(Some(i), window, cx);
            return;
        }
        // Which preview this one replaces.
        let replace = if opts.keep {
            None
        } else if opts.jump {
            self.tabs.iter().position(|t| t.preview && t.jumped && !t.dirty(cx)).or_else(|| self.tabs.iter().position(|t| t.preview && !t.jumped))
        } else {
            self.tabs.iter().position(|t| t.preview && !t.jumped).or_else(|| self.tabs.iter().position(|t| t.preview && t.jumped && !t.dirty(cx)))
        };
        let from_preview = self.active.and_then(|i| self.tabs.get(i)).is_some_and(|t| t.preview);
        let quiet = replace.is_some() && replace == self.active && from_preview && !opts.jump && !self.tabs[replace.unwrap()].jumped;
        if !quiet {
            self.push_history();
        }
        let project = self.project.clone();
        let view = cx.new(|cx| FileTab::new(project, spec, opts.clone(), window, cx));
        let tv = TabView::File(view);
        let subs = self.subscribe_view(&tv, key.clone(), window, cx);
        let tab = Tab { key, item, view: tv, preview: !opts.keep, jumped: opts.jump, _subs: subs };
        let at = match replace {
            Some(r) => {
                self.tabs[r] = tab;
                r
            }
            None => {
                let at = self.active.map(|i| i + 1).unwrap_or(self.tabs.len());
                self.tabs.insert(at, tab);
                at
            }
        };
        self.activate(Some(at), window, cx);
    }

    /// Reopens a place from history (as a jump's preview when it was one).
    fn go_to(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        match place {
            Place::Graph => self.activate(None, window, cx),
            Place::Tab { key, item, jumped } => {
                if let Some(i) = self.find(&key) {
                    self.activate(Some(i), window, cx);
                    return;
                }
                // Closed since: open it again without touching history.
                let (back, forward) = (std::mem::take(&mut self.back), std::mem::take(&mut self.forward));
                let item = match item {
                    CenterItem::WorkFile { path, diff, staged, line, .. } if jumped => {
                        let _ = (diff, staged);
                        CenterItem::Jump { path, line }
                    }
                    other => other,
                };
                self.open(item, window, cx);
                self.back = back;
                self.forward = forward;
            }
        }
    }

    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = self.back.pop() else { return };
        let here = self.current_place();
        self.forward.push(here.clone());
        // A jump's untouched preview closes on the way back to somewhere else.
        if let Some(i) = self.active {
            if self.tabs[i].closes_on_back(cx) && place != here {
                self.tabs.remove(i);
                self.active = None;
            }
        }
        self.go_to(place, window, cx);
    }

    pub fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = self.forward.pop() else { return };
        let here = self.current_place();
        self.back.push(here);
        self.go_to(place, window, cx);
    }

    /// Closes tab `i` (asks first when it has edits that could not be saved).
    pub fn close(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let TabView::File(v) = &self.tabs[i].view {
            if v.read(cx).unsafe_to_close_cx(cx) {
                let v = v.clone();
                let key = self.tabs[i].key.clone();
                let answer = window.prompt(
                    PromptLevel::Warning,
                    "Close without saving?",
                    Some("This file has edits that could not be written to disk."),
                    &["Close", "Cancel"],
                    cx,
                );
                cx.spawn_in(window, async move |this, cx| {
                    if answer.await.ok() == Some(0) {
                        this.update_in(cx, |this, window, cx| {
                            v.update(cx, |v, cx| v.forget_edits_cx(cx));
                            if let Some(i) = this.find(&key) {
                                this.close_tab_now(i, true, window, cx);
                            }
                        })
                        .ok();
                    }
                })
                .detach();
                return;
            }
            v.update(cx, |v, cx| v.flush(cx));
        }
        self.close_tab_now(i, true, window, cx);
    }

    /// Quit: writes every editor's pending edits now.
    pub fn flush_all(&mut self, cx: &mut Context<Self>) {
        for t in &self.tabs {
            if let TabView::File(v) = &t.view {
                v.update(cx, |v, cx| v.flush(cx));
            }
        }
    }

    /// The Files tree renamed, moved (`Some(new path)`) or deleted (`None`) these paths: the
    /// work-file tabs at or under them follow to the new path or close. A tab holding edits that
    /// are not on disk stays as it is, with its own "Deleted on disk" bar.
    pub fn follow_moves(&mut self, moves: &[(String, Option<String>)], window: &mut Window, cx: &mut Context<Self>) {
        for i in (0..self.tabs.len()).rev() {
            let TabView::File(v) = &self.tabs[i].view else { continue };
            let FileSpec::Work { path } = v.read(cx).spec().clone() else { continue };
            let Some((from, to)) = moves.iter().find(|(f, _)| path == *f || path.starts_with(&format!("{f}/"))) else { continue };
            if v.read(cx).has_unsaved(cx) {
                continue;
            }
            let Some(to) = to else {
                self.close_quietly(i, window, cx);
                continue;
            };
            let moved = format!("{to}{}", &path[from.len()..]);
            let spec = FileSpec::Work { path: moved.clone() };
            let key = spec.key();
            if self.find(&key).is_some() {
                self.close_quietly(i, window, cx);
                continue;
            }
            let project = self.project.clone();
            let view = cx.new(|cx| FileTab::new(project, spec, OpenOpts { keep: true, ..Default::default() }, window, cx));
            let view = TabView::File(view);
            let subs = self.subscribe_view(&view, key.clone(), window, cx);
            let item = CenterItem::WorkFile { path: moved, diff: false, staged: false, line: None, keep: false };
            let preview = self.tabs[i].preview;
            self.tabs[i] = Tab { key, item, view, preview, jumped: false, _subs: subs };
            if self.active == Some(i) {
                self.activate(Some(i), window, cx);
            }
        }
        cx.notify();
    }

    /// Scratch files renamed (`Some(new name)`) or deleted (`None`): their tabs follow or close, and
    /// back and forward stop leading to the old name. One holding edits that are not on disk stays.
    /// `front`: this is the project on screen, so a tab replaced while showing takes the keys.
    pub fn follow_scratches(&mut self, moves: &[(String, Option<String>)], front: bool, window: &mut Window, cx: &mut Context<Self>) {
        for (from, to) in moves {
            let old = FileSpec::Scratch { path: from.clone() }.key();
            if let Some(i) = self.find(&old) {
                if self.tabs[i].dirty(cx) {
                    continue;
                }
                match to {
                    None => self.close_quietly(i, window, cx),
                    Some(to) => {
                        let spec = FileSpec::Scratch { path: to.clone() };
                        let key = spec.key();
                        let project = self.project.clone();
                        let view = TabView::File(cx.new(|cx| FileTab::new(project, spec, OpenOpts { keep: true, ..Default::default() }, window, cx)));
                        let subs = self.subscribe_view(&view, key.clone(), window, cx);
                        let item = CenterItem::Scratch { name: to.clone(), keep: false };
                        let preview = self.tabs[i].preview;
                        self.tabs[i] = Tab { key, item, view, preview, jumped: false, _subs: subs };
                        if front && self.active == Some(i) {
                            self.activate(Some(i), window, cx);
                        }
                    }
                }
            }
            let gone = |p: &Place| matches!(p, Place::Tab { key, .. } if *key == old);
            self.back.retain(|p| !gone(p));
            self.forward.retain(|p| !gone(p));
        }
        cx.notify();
    }

    /// A save started by `flush_all` is still running.
    pub fn saving(&self, cx: &App) -> bool {
        self.tabs.iter().any(|t| matches!(&t.view, TabView::File(v) if v.read(cx).is_saving(cx)))
    }

    /// Files whose last save failed or met a change on disk: closing loses those edits.
    pub fn stuck_paths(&self, cx: &App) -> Vec<String> {
        self.tabs
            .iter()
            .filter_map(|t| match &t.view {
                TabView::File(v) if v.read(cx).unsafe_to_close_cx(cx) => Some(v.read(cx).path().to_string()),
                _ => None,
            })
            .collect()
    }

    /// Files whose edits could not be written (failed, or changed on disk meanwhile).
    pub fn unsaved_paths(&self, cx: &App) -> Vec<String> {
        self.tabs
            .iter()
            .filter_map(|t| match &t.view {
                TabView::File(v) if v.read(cx).unsafe_to_close_cx(cx) || v.read(cx).has_unsaved(cx) => Some(v.read(cx).path().to_string()),
                _ => None,
            })
            .collect()
    }

    /// ⌘W: closes the tab in front; false when the graph is in front (the window then closes
    /// the project).
    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.active {
            Some(i) => {
                self.close(i, window, cx);
                true
            }
            None => false,
        }
    }

    /// Tab outside the file: the open file between Diff and File, keys on the file afterwards.
    pub fn switch_file_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(TabView::File(v)) = self.active.and_then(|i| self.tabs.get(i)).map(|t| &t.view) {
            v.update(cx, |v, cx| v.tab_switch(window, cx));
        }
    }

    /// ⌘⌥↓ / ⌘⌥↑: the next / previous changed file, from the open diff or from the first one.
    /// ↑ ↓ for the open file, when a file tab is in front. False when it is not, so the keys go on
    /// to whatever has the focus (the graph, a list).
    pub fn arrow(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Some(TabView::File(v)) = self.active.and_then(|i| self.tabs.get(i)).map(|t| &t.view) else { return false };
        if v.read(cx).is_scratch() {
            return false;
        }
        v.clone().update(cx, |v, cx| v.arrow(by, cx));
        true
    }

    pub fn walk_changed(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(TabView::File(v)) = self.active.and_then(|i| self.tabs.get(i)).map(|t| &t.view) {
            if matches!(v.read(cx).spec(), FileSpec::Work { .. }) {
                v.update(cx, |v, cx| v.walk(by, cx));
                return;
            }
        }
        let Some(s) = self.project.read(cx).status.clone() else { return };
        let order = crate::changes_list::walk_order(&s);
        let pick = if by > 0 { order.first() } else { order.last() };
        if let Some((path, staged)) = pick.cloned() {
            // Through the project, so the changes panel moves its highlight along.
            let item = CenterItem::WorkFile { path, diff: true, staged, line: None, keep: false };
            self.project.update(cx, |p, cx| p.open(item, cx));
        }
    }

    /// Closes without asking and without a history entry (the file's last change went away).
    fn close_quietly(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab_now(i, false, window, cx);
    }

    fn close_tab_now(&mut self, i: usize, record: bool, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        let was_active = self.active == Some(i);
        if was_active && record {
            self.push_history();
        }
        self.tabs.remove(i);
        let next = match self.active {
            Some(a) if a == i => {
                if i > 0 {
                    Some(i - 1)
                } else if !self.tabs.is_empty() {
                    Some(0)
                } else {
                    None
                }
            }
            Some(a) if a > i => Some(a - 1),
            other => other,
        };
        if was_active {
            self.activate(next, window, cx);
        } else {
            self.active = next;
            cx.notify();
        }
    }

    fn close_others(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.tabs[keep].key.clone();
        let doomed: Vec<String> = self.tabs.iter().filter(|t| t.key != key).map(|t| t.key.clone()).collect();
        for k in doomed {
            if let Some(i) = self.find(&k) {
                self.close(i, window, cx);
            }
        }
    }

    fn close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.tabs.iter().map(|t| t.key.clone()).collect();
        for k in keys {
            if let Some(i) = self.find(&k) {
                self.close(i, window, cx);
            }
        }
    }

    fn cycle(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize + 1;
        let cur = self.active.map(|i| i as isize + 1).unwrap_or(0);
        let next = (cur + by).rem_euclid(n);
        self.push_history();
        self.activate(if next == 0 { None } else { Some(next as usize - 1) }, window, cx);
    }

    fn title_of(&self, tab: &Tab, cx: &App) -> (SharedString, Option<SharedString>) {
        match &tab.view {
            TabView::File(v) => {
                let v = v.read(cx);
                (v.title(), v.commit_short())
            }
            TabView::Review(v) => (v.read(cx).title(cx), None),
            TabView::Conflict(v) => (v.read(cx).title(cx), None),
            TabView::Rebase(v) => (v.read(cx).title(cx), None),
        }
    }

    fn render_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = crate::diff_style::work(cx);
        let graph_active = self.active.is_none();
        let tab_el = |ix: usize, tab: &Tab, cx: &mut Context<Self>| {
            let active = self.active == Some(ix);
            let (title, at) = self.title_of(tab, cx);
            let dirty = tab.dirty(cx);
            let (letter, letter_color, dependency, tip_path) = match &tab.view {
                TabView::File(v) => {
                    let v = v.read(cx);
                    let (l, col) = v.status_letter(cx).unwrap_or(("", c.muted));
                    (l, col, v.is_dependency(), v.path().to_string())
                }
                TabView::Conflict(_) => ("", w.warning, false, title.to_string()),
                _ => ("", c.muted, false, title.to_string()),
            };
            let tab_icon = match &tab.view {
                TabView::File(v) => v.read(cx).icon_name(),
                TabView::Review(_) => "git-pull-request",
                TabView::Conflict(_) => "git-merge",
                TabView::Rebase(_) => "list-tree",
            };
            let mut tip = tip_path.clone();
            if let Some(a) = &at {
                tip.push_str(&format!(" at {a}"));
            }
            if matches!(tab.item, CenterItem::Scratch { .. }) {
                tip.push_str(" (scratch file, in every project)");
            }
            if dependency {
                tip.push_str(" (dependency, read-only)");
            }
            if tab.preview {
                tip.push_str(if tab.jumped { " — opened by a jump; ⌘[ closes it again" } else { " — preview, double-click to keep it" });
            }
            tip.push_str("\nMiddle-click or ⇧-click to close");
            let tip: SharedString = tip.into();
            let preview = tab.preview;
            let key = tab.key.clone();
            let weak = cx.entity().downgrade();
            h_flex()
                .id(SharedString::from(format!("tab-{key}")))
                .group("tab")
                .h_full()
                .flex_none()
                .max_w(u(240.))
                .pl(u(12.))
                .pr(u(6.))
                .gap(u(6.))
                .border_r_1()
                .border_color(c.border)
                .text_size(u(13.))
                .cursor_pointer()
                .when(active, |d| d.bg(c.bg).text_color(c.text))
                .when(!active, |d| d.text_color(c.muted).hover(|s| s.bg(c.hover).text_color(c.text)))
                .when(dependency, |d| d.bg(with_alpha(w.warning, 0.06)))
                .when(!letter.is_empty(), |d| d.child(div().flex_none().text_size(u(11.5)).font_weight(FontWeight::BOLD).text_color(letter_color).child(letter)))
                .child(icon(tab_icon).size(u(14.)).flex_none().text_color(if dependency { w.warning } else { c.muted }))
                .child(div().min_w_0().truncate().when(preview, |d| d.italic()).when(dependency, |d| d.text_color(w.warning)).child(title))
                .when_some(at, |d, a| d.child(div().flex_none().text_size(u(11.5)).text_color(c.placeholder).child(format!("@ {a}"))))
                .child(
                    div()
                        .id(SharedString::from(format!("close-{key}")))
                        .flex_none()
                        .size(u(18.))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(c.selected))
                        .map(|d| {
                            if dirty {
                                d.child(div().size(px(7.)).rounded_full().bg(c.text).group_hover("tab", |s| s.invisible()))
                                    .child(div().absolute().invisible().group_hover("tab", |s| s.visible()).child(Icon::new(IconName::Close).size(u(12.))))
                            } else {
                                d.child(div().when(!active, |i| i.invisible()).group_hover("tab", |s| s.visible()).child(Icon::new(IconName::Close).size(u(12.))))
                            }
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close(ix, window, cx);
                        })),
                )
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close(ix, window, cx)))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    if ev.modifiers().shift {
                        this.close(ix, window, cx);
                        return;
                    }
                    if ev.click_count() == 2 {
                        this.tabs[ix].preview = false;
                        this.tabs[ix].jumped = false;
                    }
                    if this.active != Some(ix) {
                        this.push_history();
                    }
                    this.activate(Some(ix), window, cx);
                }))
                .context_menu(move |menu, _, cx| {
                    use crate::shell_menu::item;
                    let Some(this) = weak.upgrade() else { return menu };
                    let (n, preview, path, is_file, scratch) = {
                        let t = this.read(cx);
                        let tab = &t.tabs[ix.min(t.tabs.len().saturating_sub(1))];
                        let path = match &tab.view {
                            TabView::File(v) => Some(v.read(cx).path().to_string()),
                            _ => None,
                        };
                        (t.tabs.len(), tab.preview, path.clone(), path.is_some(), matches!(tab.item, CenterItem::Scratch { .. }))
                    };
                    let (w1, w2, w3, w4, w5) = (weak.clone(), weak.clone(), weak.clone(), weak.clone(), weak.clone());
                    let mut menu = crate::shell_menu::menu(menu)
                        .item(item("Close").keys("⌘W").on_click(move |_, window, cx| {
                            w1.update(cx, |t, cx| t.close(ix, window, cx)).ok();
                        }))
                        .item(item("Close others").disabled(n < 2).on_click(move |_, window, cx| {
                            w2.update(cx, |t, cx| t.close_others(ix, window, cx)).ok();
                        }))
                        .item(item("Close all").on_click(move |_, window, cx| {
                            w3.update(cx, |t, cx| t.close_all(window, cx)).ok();
                        }));
                    if preview {
                        menu = menu.item(item("Keep open").icon(icon("pin")).on_click(move |_, _, cx| {
                            w4.update(cx, |t, cx| {
                                if let Some(tab) = t.tabs.get_mut(ix) {
                                    tab.preview = false;
                                    tab.jumped = false;
                                }
                                cx.notify();
                            })
                            .ok();
                        }));
                    }
                    if scratch {
                        menu = crate::file_tab::scratch_menu(menu.separator(), &path.unwrap_or_default(), true);
                    } else if is_file {
                        let path = path.unwrap_or_default();
                        let p2 = path.clone();
                        menu = menu
                            .separator()
                            .item(item("Copy path").icon(IconName::Copy).on_click(move |_, _, cx| crate::graph_util::copy(path.clone(), cx)))
                            .item(item("Reveal in Files").icon(icon("folder-tree")).on_click(move |_, _, cx| {
                                let p = p2.clone();
                                w5.update(cx, |t, cx| t.project.update(cx, |_, cx| cx.emit(ProjectEvent::RevealInFiles(p)))).ok();
                                let _ = cx;
                            }));
                    }
                    menu
                })
        };
        let tabs: Vec<AnyElement> = (0..self.tabs.len()).map(|i| tab_el(i, &self.tabs[i], cx).into_any_element()).collect();
        h_flex()
            .h(u(40.))
            .flex_none()
            .w_full()
            .bg(c.title_bar)
            .border_b_1()
            .border_color(c.border)
            .child(
                h_flex()
                    .id("tab-strip")
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(&self.strip_scroll)
                    .child(
                        h_flex()
                            .id("tab-graph")
                            .h_full()
                            .flex_none()
                            .px(u(14.))
                            .gap(u(6.))
                            .border_r_1()
                            .border_color(c.border)
                            .text_size(u(13.))
                            .cursor_pointer()
                            .when(graph_active, |d| d.bg(c.bg).text_color(c.text))
                            .when(!graph_active, |d| d.text_color(c.muted).hover(|s| s.bg(c.hover).text_color(c.text)))
                            .child(icon("git-commit-horizontal").size(u(14.)))
                            .child("Graph")
                            .on_click(cx.listener(|this, _, window, cx| this.show_graph(window, cx))),
                    )
                    .children(tabs),
            )
    }
}

/// Handles a core agent view's events for the tab `key`.
fn on_view<V: 'static>(key: String) -> impl Fn(&mut Center, &Entity<V>, &ViewEvent, &mut Window, &mut Context<Center>) + 'static {
    move |this, _, ev, window, cx| match ev {
        ViewEvent::TitleChanged => cx.notify(),
        ViewEvent::Close => {
            if let Some(i) = this.find(&key) {
                this.close(i, window, cx);
            }
        }
    }
}

fn with_alpha(c: Hsla, a: f32) -> Hsla {
    Hsla { a, ..c }
}

impl Focusable for Center {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Center {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let body: AnyElement = match self.active.and_then(|i| self.tabs.get(i)) {
            None => self.graph.clone().into_any_element(),
            Some(t) => match &t.view {
                TabView::File(v) => v.clone().into_any_element(),
                TabView::Review(v) => v.clone().into_any_element(),
                TabView::Conflict(v) => v.clone().into_any_element(),
                TabView::Rebase(v) => v.clone().into_any_element(),
            },
        };
        div()
            .id("center")
            .key_context("GitnoobCenter")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(c.bg)
            .text_color(c.text)
            .on_action(cx.listener(|this, _: &GoBack, window, cx| this.go_back(window, cx)))
            .on_action(cx.listener(|this, _: &GoForward, window, cx| this.go_forward(window, cx)))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.cycle(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| this.cycle(-1, window, cx)))
            .on_action(cx.listener(|this, _: &ShowGraph, window, cx| this.show_graph(window, cx)))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), cx.listener(|this, _, window, cx| this.go_back(window, cx)))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), cx.listener(|this, _, window, cx| this.go_forward(window, cx)))
            .when(!self.tabs.is_empty(), |d| d.child(self.render_strip(cx)))
            .child(div().flex_1().min_h_0().w_full().child(body))
    }
}
