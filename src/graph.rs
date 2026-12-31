//! The commit graph: a virtualized list of 32px rows with custom-painted lanes, ref chips, an
//! uncommitted-changes row on top, ⌘F search, solo, inline branch naming, drag & drop and the
//! commit context menu. OWNER: work agent.
use crate::avatar;
use crate::diff_find::{FindBar, FindEvent};
use crate::diff_style::icon;
use crate::graph_util::{self, copy, lane_bright, lane_color, with_alpha};
use crate::ops;
use crate::project::{Project, ProjectEvent, Refresh};
use crate::theme::{u, ui};
use crate::rewrite_dialogs::Rewrite;
use crate::views::{CenterItem, DragBranch, DragCommit};
use gitnoob_core::graph::{GraphPage, GraphRow, Segment};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Icon, IconName, Sizable as _, h_flex, tooltip::Tooltip};
use std::ops::Range;
use std::sync::Arc;

pub const ROW: f32 = 32.;
const LANE: f32 = 22.;
const NODE: f32 = 16.;
const MAX_LANES: usize = 28;

actions!(
    graph,
    [SelectUp, SelectDown, PageUpRows, PageDownRows, SelectFirst, SelectLast, Escape, Find, FindNextHit, FindPreviousHit]
);

fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([
            KeyBinding::new("up", SelectUp, Some("GraphView")),
            KeyBinding::new("down", SelectDown, Some("GraphView")),
            KeyBinding::new("pageup", PageUpRows, Some("GraphView")),
            KeyBinding::new("pagedown", PageDownRows, Some("GraphView")),
            KeyBinding::new("home", SelectFirst, Some("GraphView")),
            KeyBinding::new("end", SelectLast, Some("GraphView")),
            KeyBinding::new("escape", Escape, Some("GraphView")),
            KeyBinding::new("cmd-f", Find, Some("GraphView")),
            KeyBinding::new("cmd-g", FindNextHit, Some("GraphView")),
            KeyBinding::new("cmd-shift-g", FindPreviousHit, Some("GraphView")),
        ]);
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ChipKind {
    Head,
    Local,
    Remote,
    Tag,
}

#[derive(Clone, Debug)]
struct Chip {
    kind: ChipKind,
    name: String,
    /// The local branch is checked out.
    current: bool,
    /// Remote copies merged into a local chip ("origin/main" on "main").
    remotes: Vec<String>,
}

impl Chip {
    fn hint(&self) -> &'static str {
        match self.kind {
            _ if self.current => "checked out",
            ChipKind::Remote => "creates a local branch",
            ChipKind::Tag | ChipKind::Head => "detaches HEAD",
            ChipKind::Local if !self.remotes.is_empty() => "pushed",
            ChipKind::Local => "",
        }
    }
}

/// What is worked out once per graph page.
struct Layout {
    page: Arc<GraphPage>,
    chips: Vec<Vec<Chip>>,
    /// Row index (in `page.rows`) of the commit HEAD is on.
    head_row: Option<usize>,
    head_lane: usize,
    head_color: usize,
    lanes: usize,
    /// For rows with no chip: the branch the line leads to (nearest chip above in the colour).
    ghost: Vec<Option<String>>,
}

impl Layout {
    fn new(page: Arc<GraphPage>) -> Self {
        let mut chips = Vec::with_capacity(page.rows.len());
        let mut head_row = None;
        for (ix, row) in page.rows.iter().enumerate() {
            let mut list: Vec<Chip> = Vec::new();
            let locals: Vec<&str> = row.labels.iter().filter(|l| l.kind == "local").map(|l| l.name.as_str()).collect();
            for l in &row.labels {
                if l.head {
                    head_row = Some(ix);
                }
                match l.kind.as_str() {
                    "head" => list.push(Chip { kind: ChipKind::Head, name: "HEAD".into(), current: true, remotes: vec![] }),
                    "local" => list.push(Chip { kind: ChipKind::Local, name: l.name.clone(), current: l.head, remotes: vec![] }),
                    "remote" => {
                        let short = l.name.split_once('/').map(|(_, b)| b).unwrap_or(&l.name);
                        if locals.contains(&short) {
                            continue;
                        }
                        list.push(Chip { kind: ChipKind::Remote, name: l.name.clone(), current: false, remotes: vec![] })
                    }
                    "tag" => list.push(Chip { kind: ChipKind::Tag, name: l.name.clone(), current: false, remotes: vec![] }),
                    _ => {}
                }
            }
            for chip in list.iter_mut().filter(|c| c.kind == ChipKind::Local) {
                chip.remotes = row
                    .labels
                    .iter()
                    .filter(|l| l.kind == "remote" && l.name.split_once('/').map(|(_, b)| b) == Some(chip.name.as_str()))
                    .map(|l| l.name.clone())
                    .collect();
            }
            let rank = |c: &Chip| match c.kind {
                ChipKind::Head => 0,
                ChipKind::Local if c.current => 1,
                ChipKind::Local => 2,
                ChipKind::Remote => 3,
                ChipKind::Tag => 4,
            };
            list.sort_by_key(rank);
            chips.push(list);
        }
        let (head_lane, head_color) = head_row.map(|r| (page.rows[r].lane, page.rows[r].color)).unwrap_or((0, 0));
        let lanes = page.rows.iter().map(|r| r.width).max().unwrap_or(1).clamp(2, MAX_LANES);
        // The branch a chip-less row's line leads to: the nearest chip above in the same colour.
        let mut ghost = Vec::with_capacity(page.rows.len());
        let mut by_color: std::collections::HashMap<usize, String> = Default::default();
        for (ix, row) in page.rows.iter().enumerate() {
            if let Some(first) = chips[ix].iter().find(|c| matches!(c.kind, ChipKind::Local | ChipKind::Remote)) {
                by_color.insert(row.color, first.name.clone());
                ghost.push(None);
            } else {
                ghost.push(by_color.get(&row.color).cloned());
            }
        }
        Layout { page, chips, head_row, head_lane, head_color, lanes, ghost }
    }

    fn graph_width(&self) -> f32 {
        self.lanes as f32 * LANE + 10.
    }
}

fn lane_x(lane: usize) -> f32 {
    5. + LANE / 2. + lane.min(MAX_LANES - 1) as f32 * LANE
}

fn level_y(level: u8) -> f32 {
    level as f32 * ROW / 2.
}

/// The message column's least width (design px) before other columns give way.
const MESSAGE_MIN: f32 = 240.;
/// Lanes the graph keeps before the author and date columns go.
const GRAPH_SOFT: usize = 8;
/// Lanes the graph keeps at the very least.
const GRAPH_HARD: usize = 3;

fn lanes_w(lanes: usize) -> f32 {
    lanes as f32 * LANE + 10.
}

/// Fits the saved columns into a pane `width` wide (design px) for a graph `full` wide with
/// every lane. `graph` on the way out is the width to draw.
fn fit_columns(saved: Columns, full: f32, width: f32) -> Columns {
    let mut c = saved;
    c.graph = if c.graph > 0. { c.graph.min(full) } else { full };
    let need = |c: &Columns| {
        let mut n = c.graph + 36. + MESSAGE_MIN + 8.;
        if c.show_refs {
            n += c.refs;
        }
        if c.show_author {
            n += c.author;
        }
        if c.show_date {
            n += c.date;
        }
        n
    };
    let shrink_graph = |c: &mut Columns, floor: f32| {
        let over = need(c) - width;
        if over > 0. {
            c.graph = (c.graph - over).max(floor.min(c.graph));
        }
    };
    shrink_graph(&mut c, lanes_w(GRAPH_SOFT));
    if need(&c) > width {
        c.show_author = false;
    }
    if need(&c) > width {
        c.show_date = false;
    }
    if c.show_refs && need(&c) > width {
        c.refs = (c.refs - (need(&c) - width)).max(90.);
    }
    shrink_graph(&mut c, lanes_w(GRAPH_HARD));
    c
}

/// Column widths (design px) and visibility, kept in `ui-state.json`.
type Columns = crate::shell_store::GraphColumns;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Col {
    Refs,
    Graph,
    Author,
    Date,
}

struct Naming {
    /// Commit the branch starts at.
    oid: String,
    input: Entity<InputState>,
    problem: Option<String>,
    _sub: Subscription,
}

struct Resize {
    col: Col,
    start_x: Pixels,
    start_w: f32,
}

#[derive(Clone)]
struct ResizeDrag;
impl Render for ResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The drag preview: a small chip.
struct DragLabel {
    label: SharedString,
    icon: &'static str,
}
impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        h_flex()
            .gap(u(6.))
            .px(u(10.))
            .h(u(28.))
            .rounded(px(6.))
            .bg(c.popover)
            .border_1()
            .border_color(c.border)
            .shadow_md()
            .text_size(u(13.))
            .text_color(c.text)
            .child(icon(self.icon).size(u(14.)).text_color(c.muted))
            .child(div().max_w(u(260.)).truncate().child(self.label.clone()))
    }
}

pub struct GraphView {
    project: Entity<Project>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    layout: Option<Layout>,
    cols: Columns,
    /// The view's width in design px (zoom taken out), measured each frame: narrow panes drop
    /// the author, then the date column so the message keeps room.
    width: f32,
    /// The UI zoom (rem / BASE_FONT), measured with `width`: the lanes are drawn in px.
    zoom: f32,
    /// Marked commits (⌘-click / ⇧-click) for multi-commit actions.
    marks: Vec<String>,
    anchor: Option<usize>,
    /// The list row (0 = uncommitted changes) the context menu was opened on.
    menu_row: Option<usize>,
    find: Option<Entity<FindBar>>,
    query: String,
    hits: Vec<usize>,
    hit: usize,
    naming: Option<Naming>,
    reveal: Option<String>,
    loading_more: bool,
    resize: Option<Resize>,
    viewport_rows: usize,
    /// The list rows drawn last frame (for the pill back to HEAD).
    visible: Range<usize>,
    /// Signature verdicts per commit (only while Settings → verify signatures is on).
    signs: std::collections::HashMap<String, gitnoob_core::sign::Mark>,
    /// Debug (screenshots): `GITNOOB_NAME_BRANCH` starts naming a branch on HEAD once loaded;
    /// `GITNOOB_FIND=<query>` opens the find bar with it.
    debug_name: bool,
    debug_find: Option<String>,
    _subs: Vec<Subscription>,
}

impl GraphView {
    pub fn new(project: Entity<Project>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let subs = vec![
            cx.observe(&project, |this, _, cx| {
                this.sync(cx);
                cx.notify();
            }),
            cx.subscribe(&project, |this, _, ev: &ProjectEvent, cx| match ev {
                ProjectEvent::RevealCommit(oid) => this.reveal(oid.clone(), cx),
                ProjectEvent::Refreshed(r) if r.graph => this.loading_more = false,
                _ => {}
            }),
        ];
        let mut this = Self {
            project,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            layout: None,
            cols: crate::shell_store::get(cx).graph_columns,
            marks: Vec::new(),
            anchor: None,
            menu_row: None,
            find: None,
            query: String::new(),
            hits: Vec::new(),
            hit: 0,
            naming: None,
            reveal: None,
            loading_more: false,
            resize: None,
            viewport_rows: 20,
            visible: 0..0,
            signs: Default::default(),
            debug_name: cfg!(debug_assertions) && std::env::var("GITNOOB_NAME_BRANCH").is_ok(),
            width: 2000.,
            zoom: 1.,
            debug_find: std::env::var("GITNOOB_FIND").ok().filter(|_| cfg!(debug_assertions)),
            _subs: subs,
        };
        this.sync(cx);
        this
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Rebuilds the layout when the project has a new graph page.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let page = self.project.read(cx).graph.clone();
        let Some(page) = page else { return };
        if self.layout.as_ref().is_some_and(|l| Arc::ptr_eq(&l.page, &page)) {
            return;
        }
        let n = page.rows.len();
        let weak_page = Arc::downgrade(&page);
        self.layout = Some(Layout::new(page));
        if crate::state::config(cx).global.verify_signatures {
            let task = self.project.read(cx).call(cx, move |s| gitnoob_core::sign::marks(s, n));
            let page = weak_page;
            cx.spawn(async move |this, cx| {
                if let Ok(m) = task.await {
                    this.update(cx, |this, cx| {
                        // A newer page came in meanwhile: its own read lands instead.
                        if !this.layout.as_ref().is_some_and(|l| std::ptr::eq(Arc::as_ptr(&l.page), page.as_ptr())) {
                            return;
                        }
                        this.signs = m;
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
        }
        if !self.query.is_empty() {
            self.recompute_hits(false, cx);
        }
        // A naming row whose commit left the page closes.
        if let Some(n) = &self.naming {
            if self.row_of(&n.oid).is_none() {
                self.naming = None;
            }
        }
        if let Some(oid) = self.reveal.clone() {
            if let Some(ix) = self.row_of(&oid) {
                self.reveal = None;
                self.scroll.scroll_to_item(ix + 1, ScrollStrategy::Center);
            }
        }
    }

    fn rows(&self) -> &[GraphRow] {
        self.layout.as_ref().map(|l| l.page.rows.as_slice()).unwrap_or(&[])
    }

    fn row_of(&self, oid: &str) -> Option<usize> {
        self.rows().iter().position(|r| r.oid == oid || (oid.len() >= 7 && r.oid.starts_with(oid)))
    }

    fn has_more(&self) -> bool {
        self.layout.as_ref().is_some_and(|l| l.page.has_more)
    }

    /// List index of the selection (0 = uncommitted changes).
    fn selected_index(&self, cx: &App) -> usize {
        match &self.project.read(cx).selected_commit {
            None => 0,
            Some(oid) => self.row_of(oid).map(|i| i + 1).unwrap_or(0),
        }
    }

    fn select_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        let oid = if ix == 0 { None } else { self.rows().get(ix - 1).map(|r| r.oid.clone()) };
        if ix > 0 && oid.is_none() {
            return;
        }
        self.project.update(cx, |p, cx| p.select_commit(oid, cx));
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn reveal(&mut self, oid: String, cx: &mut Context<Self>) {
        if let Some(ix) = self.row_of(&oid) {
            self.scroll.scroll_to_item(ix + 1, ScrollStrategy::Center);
            cx.notify();
            return;
        }
        // Not on the page yet: ask how deep it is and load a page that holds it.
        self.reveal = Some(oid.clone());
        let solo = self.project.read(cx).solo.clone();
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::graph::depth(s, &oid, &solo));
        cx.spawn(async move |this, cx| {
            if let Ok(Some(depth)) = task.await {
                this.update(cx, |this, cx| {
                    this.project.update(cx, |p, cx| {
                        if depth + 50 > p.graph_limit {
                            p.graph_limit = depth + 100;
                            p.refresh(Refresh { info: false, refs: false, status: false, graph: true }, cx);
                        }
                    });
                })
                .ok();
            }
        })
        .detach();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading_more || !self.has_more() {
            return;
        }
        self.loading_more = true;
        self.project.update(cx, |p, cx| {
            let page = crate::state::config(cx).global.graph_page_size.max(100);
            p.graph_limit += page;
            p.refresh(Refresh { info: false, refs: false, status: false, graph: true }, cx);
        });
    }

    // --- search -----------------------------------------------------------------------------

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let bar = cx.new(|cx| FindBar::new("Search messages, authors, hashes", window, cx));
            let sub = cx.subscribe_in(&bar, window, |this, _, ev: &FindEvent, window, cx| match ev {
                FindEvent::Query(q) => {
                    this.query = q.clone();
                    this.recompute_hits(true, cx);
                }
                FindEvent::Next => this.step_hit(1, cx),
                FindEvent::Previous => this.step_hit(-1, cx),
                FindEvent::Close => this.close_find(window, cx),
            });
            self._subs.push(sub);
            self.find = Some(bar);
        }
        if let Some(bar) = &self.find {
            let input = bar.read(cx).input.clone();
            input.update(cx, |s, cx| {
                s.focus(window, cx);
                s.select_all(window, cx);
            });
        }
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.query.clear();
        self.hits.clear();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn recompute_hits(&mut self, jump: bool, cx: &mut Context<Self>) {
        let q = self.query.trim().to_lowercase();
        self.hits = if q.is_empty() {
            Vec::new()
        } else {
            self.rows()
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    r.summary.to_lowercase().contains(&q)
                        || r.author.to_lowercase().contains(&q)
                        || r.email.to_lowercase().contains(&q)
                        || r.oid.starts_with(&q)
                        || r.labels.iter().any(|l| l.name.to_lowercase().contains(&q))
                })
                .map(|(i, _)| i)
                .collect()
        };
        if self.hit >= self.hits.len() {
            self.hit = 0;
        }
        if jump && !self.hits.is_empty() {
            self.hit = 0;
            self.select_index(self.hits[0] + 1, cx);
            self.scroll.scroll_to_item(self.hits[0] + 1, ScrollStrategy::Center);
        }
        let count = (!q.is_empty()).then_some((self.hit, self.hits.len()));
        if let Some(bar) = &self.find {
            bar.update(cx, |b, cx| b.set_count(count, cx));
        }
        cx.notify();
    }

    fn step_hit(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.hits.is_empty() {
            return;
        }
        let n = self.hits.len() as isize;
        self.hit = ((self.hit as isize + by).rem_euclid(n)) as usize;
        let ix = self.hits[self.hit] + 1;
        self.select_index(ix, cx);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        let count = Some((self.hit, self.hits.len()));
        if let Some(bar) = &self.find {
            bar.update(cx, |b, cx| b.set_count(count, cx));
        }
    }

    // --- inline branch naming ---------------------------------------------------------------

    /// Starts naming a new branch on `oid`'s row (HEAD's when `None`). Returns false when there is
    /// no such row (the caller falls back to the dialog).
    pub fn begin_naming(&mut self, oid: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let oid = match oid {
            Some(o) => o,
            None => match self.layout.as_ref().and_then(|l| l.head_row).and_then(|r| self.rows().get(r)) {
                Some(r) => r.oid.clone(),
                None => return false,
            },
        };
        let Some(ix) = self.row_of(&oid) else { return false };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("new branch name"));
        let sub = cx.subscribe_in(&input, window, |this: &mut Self, input, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                let name = input.read(cx).value().to_string();
                let problem = this.branch_problem(&name, cx);
                if let Some(n) = this.naming.as_mut() {
                    n.problem = problem;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.commit_naming(window, cx),
            InputEvent::Blur => {
                this.naming = None;
                cx.notify();
            }
            _ => {}
        });
        self.naming = Some(Naming { oid, input: input.clone(), problem: None, _sub: sub });
        self.scroll.scroll_to_item(ix + 1, ScrollStrategy::Nearest);
        // Focus after the first draw, so the box exists when it takes the caret.
        cx.on_next_frame(window, move |_, window, cx| {
            input.update(cx, |s, cx| s.focus(window, cx));
        });
        cx.notify();
        true
    }

    fn branch_problem(&self, name: &str, cx: &App) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if name.contains(char::is_whitespace) {
            return Some("No spaces in a branch name".into());
        }
        if name.starts_with('-') || name.starts_with('/') || name.ends_with('/') || name.ends_with(".lock") || name.ends_with('.') {
            return Some("Git does not allow that name".into());
        }
        if name.contains("..") || name.contains("@{") || name.chars().any(|c| "~^:?*[\\".contains(c) || c.is_control()) {
            return Some("Git does not allow that name".into());
        }
        let taken = self.project.read(cx).refs.as_ref().is_some_and(|r| r.locals.iter().any(|b| b.name == name));
        taken.then(|| format!("{name} already exists"))
    }

    fn commit_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.naming.as_ref() else { return };
        let name = n.input.read(cx).value().trim().to_string();
        if name.is_empty() || self.branch_problem(&name, cx).is_some() {
            return;
        }
        let start = n.oid.clone();
        self.naming = None;
        window.focus(&self.focus, cx);
        self.project.update(cx, |p, cx| {
            p.op(
                format!("Creating {name}…"),
                move |s| gitnoob_core::refs::create_branch(s, &name, Some(&start), true),
                |p, r, cx| {
                    if let Ok(msg) = r {
                        p.notify(crate::views::Notice::success(msg), cx);
                    }
                },
                cx,
            )
        });
        cx.notify();
    }

    // --- columns ----------------------------------------------------------------------------

    /// The columns as drawn: the saved ones, fitted to the pane so the message keeps
    /// `MESSAGE_MIN`. `graph` comes out as the graph column's drawn width (design px). A narrow
    /// pane first cuts the graph down to `GRAPH_SOFT` lanes, then drops the author and the date,
    /// narrows the branch column, and last cuts the graph to `GRAPH_HARD` lanes.
    fn view_cols(&self) -> Columns {
        let full = self.layout.as_ref().map(|l| l.graph_width()).unwrap_or(60.) / self.zoom;
        fit_columns(self.cols, full, self.width)
    }

    fn save_columns(&self, cx: &mut App) {
        let cols = self.cols;
        if crate::shell_store::get(cx).graph_columns != cols {
            crate::shell_store::update(cx, |s| s.graph_columns = cols);
        }
    }

    fn start_resize(&mut self, col: Col, x: Pixels) {
        let start_w = match col {
            // What is drawn, so the edge does not jump when the pane had already cut it down.
            Col::Graph => self.view_cols().graph,
            Col::Refs => self.cols.refs,
            Col::Author => self.cols.author,
            Col::Date => self.cols.date,
        };
        self.resize = Some(Resize { col, start_x: x, start_w });
    }

    fn drag_resize(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(r) = &self.resize else { return };
        let dx = f32::from(x - r.start_x);
        let dx = dx / self.zoom;
        let (w, min, max) = match r.col {
            Col::Graph => (r.start_w + dx, lanes_w(GRAPH_HARD), self.layout.as_ref().map(|l| l.graph_width()).unwrap_or(60.) / self.zoom),
            Col::Refs => (r.start_w + dx, 40., 420.),
            Col::Author => (r.start_w - dx, 60., 400.),
            Col::Date => (r.start_w - dx, 60., 240.),
        };
        let w = w.clamp(min, max.max(min));
        match r.col {
            // At the full width again: back to fitting every lane, also when more turn up.
            Col::Graph => self.cols.graph = if w >= max - 1. { 0. } else { w },
            Col::Refs => self.cols.refs = w,
            Col::Author => self.cols.author = w,
            Col::Date => self.cols.date = w,
        }
        cx.notify();
    }

    // --- rendering --------------------------------------------------------------------------

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let cols = self.view_cols();
        let solo = self.project.read(cx).solo.clone();
        let marked = self.marks.len();
        let grip = |id: &'static str, col: Col, cx: &mut Context<Self>| {
            div()
                .id(id)
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(7.))
                .cursor_col_resize()
                .hover(|s| s.bg(ui_border_hover()))
                .on_drag(ResizeDrag, |_, _, _, cx| cx.new(|_| ResizeDrag))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, _| this.start_resize(col, ev.position.x)))
                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    if ev.click_count() == 2 {
                        let d = Columns::default();
                        match col {
                            Col::Graph => this.cols.graph = d.graph,
                            Col::Refs => this.cols.refs = d.refs,
                            Col::Author => this.cols.author = d.author,
                            Col::Date => this.cols.date = d.date,
                        }
                        this.save_columns(cx);
                        cx.notify();
                    }
                }))
                .tooltip(|window, cx| Tooltip::new("Drag to resize, double-click to reset").build(window, cx))
        };
        let label = |text: &'static str| div().text_size(u(12.)).font_weight(FontWeight::MEDIUM).text_color(c.muted).child(text);
        h_flex()
            .id("graph-header")
            .h(u(30.))
            .flex_none()
            .border_b_1()
            .border_color(c.border)
            .bg(c.bg)
            .when(cols.show_refs, |d| {
                d.child(div().relative().h_full().w(u(cols.refs)).flex_none().pl(u(12.)).flex().items_center().child(label("Branch / tag")).child(grip("grip-refs", Col::Refs, cx).right(px(-3.))))
            })
            .child(div().relative().h_full().w(u(cols.graph)).flex_none().flex().items_center().pl(u(6.)).child(div().min_w_0().truncate().child(label("Graph"))).child(grip("grip-graph", Col::Graph, cx).right(px(-3.))))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(u(8.))
                    .pl(u(8.))
                    .child(label("Commit message"))
                    .when(marked > 1, |d| {
                        d.child(
                            div()
                                .id("marks")
                                .px(u(8.))
                                .h(u(22.))
                                .flex()
                                .items_center()
                                .gap(u(4.))
                                .rounded(px(4.))
                                .bg(c.accent_soft)
                                .text_size(u(12.))
                                .text_color(c.accent)
                                .cursor_pointer()
                                .child(format!("{marked} selected"))
                                .child(Icon::new(IconName::Close).size(u(12.)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.marks.clear();
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!solo.is_empty(), |d| {
                        let names = solo.iter().map(|s| s.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/").to_string()).collect::<Vec<_>>().join(", ");
                        d.child(
                            div()
                                .id("solo")
                                .px(u(8.))
                                .h(u(22.))
                                .flex()
                                .items_center()
                                .gap(u(5.))
                                .rounded(px(4.))
                                .bg(c.accent_soft)
                                .text_size(u(12.))
                                .text_color(c.accent)
                                .cursor_pointer()
                                .child(icon("focus").size(u(12.)))
                                .child(div().max_w(u(220.)).truncate().child(format!("Soloing {names}")))
                                .child(Icon::new(IconName::Close).size(u(12.)))
                                .tooltip(|window, cx| Tooltip::new("Show every branch (Esc)").build(window, cx))
                                .on_click(cx.listener(|this, _, _, cx| this.solo(Vec::new(), cx))),
                        )
                    }),
            )
            .when(cols.show_author, |d| {
                d.child(div().relative().h_full().w(u(cols.author)).flex_none().pl(u(8.)).flex().items_center().child(grip("grip-author", Col::Author, cx).left(px(-3.))).child(label("Author")))
            })
            .when(cols.show_date, |d| {
                d.child(div().relative().h_full().w(u(cols.date)).flex_none().pl(u(8.)).flex().items_center().child(grip("grip-date", Col::Date, cx).left(px(-3.))).child(label("Date")))
            })
            .child(
                div().w(u(36.)).flex_none().flex().items_center().justify_center().child(
                    crate::shell_widgets::icon_button("graph-search", IconName::Search)
                        .tooltip("Search commits (⌘F)")
                        .on_click(cx.listener(|this, _, window, cx| this.open_find(window, cx))),
                ),
            )
            .context_menu({
                let weak = cx.entity().downgrade();
                move |menu, _, cx| {
                    let Some(this) = weak.upgrade() else { return menu };
                    let cols = this.read(cx).cols;
                    let toggle = |label: &'static str, on: bool, col: Col| {
                        let weak = weak.clone();
                        crate::shell_menu::item(label).checked(on).on_click(move |_, _, cx| {
                            weak.update(cx, |this, cx| {
                                match col {
                                    Col::Graph => {}
                                    Col::Refs => this.cols.show_refs = !this.cols.show_refs,
                                    Col::Author => this.cols.show_author = !this.cols.show_author,
                                    Col::Date => this.cols.show_date = !this.cols.show_date,
                                }
                                this.save_columns(cx);
                                cx.notify();
                            })
                            .ok();
                        })
                    };
                    let weak2 = weak.clone();
                    crate::shell_menu::menu(menu)
                        .label("Columns")
                        .item(toggle("Branch / tag", cols.show_refs, Col::Refs))
                        .item(toggle("Author", cols.show_author, Col::Author))
                        .item(toggle("Date", cols.show_date, Col::Date))
                        .separator()
                        .item(crate::shell_menu::item("Reset the widths").on_click(move |_, _, cx| {
                            weak2
                                .update(cx, |this, cx| {
                                    let d = Columns::default();
                                    this.cols.refs = d.refs;
                                    this.cols.graph = d.graph;
                                    this.cols.author = d.author;
                                    this.cols.date = d.date;
                                    this.save_columns(cx);
                                    cx.notify();
                                })
                                .ok();
                        }))
                }
            })
    }

    fn solo(&mut self, refs: Vec<String>, cx: &mut Context<Self>) {
        self.project.update(cx, |p, cx| {
            p.solo = refs;
            p.refresh(Refresh { info: false, refs: false, status: false, graph: true }, cx);
        });
    }

    fn render_rows(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(layout) = self.layout.as_ref() else { return Vec::new() };
        let n = layout.page.rows.len();
        if range.end + 30 >= n && layout.page.has_more && !self.loading_more {
            cx.defer_in(window, |this, _, cx| this.load_more(cx));
        }
        // `uniform_list` also calls this with `0..1` to measure the first row; that is not
        // what is on screen, and taking it as such flipped the HEAD pill every frame (a redraw
        // loop that kept the CPU busy while idle).
        let measuring = range == (0..1) && n > 0;
        if !measuring {
            self.viewport_rows = range.len().max(5);
        }
        if !measuring && self.visible != range {
            let head = self.layout.as_ref().and_then(|l| l.head_row).map(|r| r + 1);
            let was = head.is_some_and(|h| self.visible.contains(&h));
            let now = head.is_some_and(|h| range.contains(&h));
            self.visible = range.clone();
            if was != now {
                cx.defer_in(window, |_, _, cx| cx.notify());
            }
        }
        let selected = self.selected_index(cx);
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            if ix == 0 {
                out.push(self.render_wip(selected == 0, cx).into_any_element());
            } else if ix <= n {
                out.push(self.render_commit(ix, selected == ix, window, cx).into_any_element());
            } else {
                out.push(self.render_more(cx).into_any_element());
            }
        }
        out
    }

    fn render_more(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        h_flex()
            .id("load-more")
            .h(px(ROW))
            .w_full()
            .justify_center()
            .text_size(u(13.))
            .text_color(c.muted)
            .cursor_pointer()
            .hover(|s| s.text_color(c.text))
            .child(if self.loading_more { "Loading older commits…" } else { "Load older commits" })
            .on_click(cx.listener(|this, _, _, cx| this.load_more(cx)))
    }

    fn render_wip(&self, selected: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = crate::diff_style::work(cx);
        let project = self.project.read(cx);
        let status = project.status.clone();
        let author = project.info.as_ref().map(|i| i.author.clone()).filter(|a| !a.is_empty());
        let (changes, conflicts) = status.as_ref().map(|s| (s.staged.len() + s.unstaged.len(), s.conflicted.len())).unwrap_or((0, 0));
        let layout = self.layout.as_ref();
        let head_lane = layout.map(|l| l.head_lane).unwrap_or(0);
        let head_color = layout.map(|l| l.head_color).unwrap_or(0);
        let has_head = layout.is_some_and(|l| l.head_row.is_some());
        let ring = if changes + conflicts > 0 { w.warning } else { c.placeholder };
        let line = lane_bright(head_color, cx);
        let bg = c.bg;
        let message: AnyElement = if conflicts > 0 {
            h_flex().gap(u(6.)).text_color(w.warning).child(icon("triangle-alert").size(u(14.))).child(format!("{conflicts} conflicted — resolve before committing")).into_any_element()
        } else if changes > 0 {
            div().text_color(c.text).child(format!("{changes} uncommitted change{}", if changes == 1 { "" } else { "s" })).into_any_element()
        } else {
            div().text_color(c.muted).child("No local changes").into_any_element()
        };
        let cols = self.view_cols();
        let weak = cx.entity().downgrade();
        h_flex()
            .id("wip")
            .h(px(ROW))
            .w_full()
            .text_size(u(13.5))
            .cursor_pointer()
            .when(selected, |d| d.bg(c.selected))
            .when(!selected, |d| d.hover(|s| s.bg(c.hover)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, _| this.menu_row = Some(0)))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.marks.clear();
                this.select_index(0, cx);
            }))
            .when(cols.show_refs, |d| d.child(div().w(u(cols.refs)).flex_none()))
            .child(
                div().relative().h_full().w(u(cols.graph)).flex_none().overflow_hidden().child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            if !has_head {
                                return;
                            }
                            let x = bounds.origin.x + px(lane_x(head_lane));
                            let mut pb = PathBuilder::stroke(px(2.)).dash_array(&[px(2.), px(3.)]);
                            pb.move_to(point(x, bounds.origin.y + px(ROW / 2. + 5.)));
                            pb.line_to(point(x, bounds.origin.y + px(ROW)));
                            if let Ok(p) = pb.build() {
                                window.paint_path(p, line);
                            }
                            let r = px(5.);
                            let center = point(x, bounds.origin.y + px(ROW / 2.));
                            window.paint_quad(
                                quad(Bounds::new(point(center.x - r, center.y - r), size(r * 2., r * 2.)), r, bg, px(1.8), ring, BorderStyle::Dashed),
                            );
                        },
                    )
                    .size_full(),
                ),
            )
            .child(div().flex_1().min_w_0().pl(u(8.)).truncate().child(message))
            .when(cols.show_author, |d| d.child(div().w(u(cols.author)).flex_none().pl(u(8.)).truncate().text_color(c.muted).child(author.unwrap_or_else(|| "no author set".into()))))
            .when(cols.show_date, |d| d.child(div().w(u(cols.date)).flex_none().pl(u(8.)).text_color(c.muted).child("now")))
            .child(div().w(u(36.)).flex_none())
            .context_menu(move |menu, window, cx| wip_menu(weak.clone(), menu, window, cx))
    }

    fn render_commit(&self, ix: usize, selected: bool, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let layout = self.layout.as_ref().unwrap();
        let ri = ix - 1;
        let row = &layout.page.rows[ri];
        let chips = layout.chips[ri].clone();
        let ghost = layout.ghost[ri].clone();
        let cols = self.view_cols();
        // The lanes cut off at the column's edge (px, as the lanes are drawn).
        let edge = cols.graph * self.zoom;
        let is_head_commit = layout.head_row == Some(ri);
        let above_head = layout.head_row.is_some_and(|h| ri < h);
        let head_lane = layout.head_lane;
        let head_line = lane_bright(layout.head_color, cx);
        let marked = self.marks.contains(&row.oid);
        let is_hit = !self.query.is_empty() && self.hits.binary_search(&ri).is_ok();
        let current_hit = is_hit && self.hits.get(self.hit) == Some(&ri);
        let dim = !self.query.is_empty() && !is_hit;
        let naming = self.naming.as_ref().filter(|n| n.oid == row.oid);
        let color = lane_color(row.color, cx);
        let bright = lane_bright(row.color, cx);
        let segs: Vec<(Segment, Hsla)> = row.segments.iter().map(|s| (s.clone(), if s.current { lane_bright(s.color, cx) } else { lane_color(s.color, cx) })).collect();
        let lane = row.lane;
        let has_chips = !chips.is_empty();
        let oid = row.oid.clone();
        let summary = row.summary.clone();
        let stash = row.stash;
        let merge = row.parents.len() > 1;
        let unpushed = row.unpushed;
        let unpulled = row.unpulled;
        let bg = c.bg;

        // Lanes, the dotted line back to HEAD and the leader to the chips.
        let lanes = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let o = bounds.origin;
                let p = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
                if above_head || is_head_commit {
                    let x = lane_x(head_lane);
                    let mut pb = PathBuilder::stroke(px(2.)).dash_array(&[px(2.), px(3.)]);
                    pb.move_to(p(x, 0.));
                    pb.line_to(p(x, if is_head_commit { ROW / 2. } else { ROW }));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, with_alpha(head_line, 0.55));
                    }
                }
                if has_chips {
                    let mut pb = PathBuilder::stroke(px(1.2));
                    pb.move_to(p(0., ROW / 2.));
                    pb.line_to(p(lane_x(lane) - NODE / 2., ROW / 2.));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, with_alpha(color, 0.45));
                    }
                }
                for (s, col) in &segs {
                    let width = if s.current { 2.6 } else { 2. };
                    let mut pb = PathBuilder::stroke(px(width));
                    if s.dashed {
                        pb = pb.dash_array(&[px(3.), px(3.)]);
                    }
                    let (x1, y1, x2, y2) = (lane_x(s.x1), level_y(s.y1), lane_x(s.x2), level_y(s.y2));
                    pb.move_to(p(x1, y1));
                    if (x1 - x2).abs() < 0.5 {
                        pb.line_to(p(x2, y2));
                    } else {
                        let sx = if x2 > x1 { 1. } else { -1. };
                        let dx = (x2 - x1).abs();
                        if s.y2 == 1 {
                            let r = 7f32.min(dx / 2.).min(y2 - y1);
                            pb.line_to(p(x1, y2 - r));
                            pb.curve_to(p(x1 + sx * r, y2), p(x1, y2));
                            pb.line_to(p(x2, y2));
                        } else if s.y1 == 1 {
                            let r = 7f32.min(dx / 2.).min(y2 - y1);
                            pb.line_to(p(x2 - sx * r, y1));
                            pb.curve_to(p(x2, y1 + r), p(x2, y1));
                            pb.line_to(p(x2, y2));
                        } else {
                            let ym = (y1 + y2) / 2.;
                            let r = 7f32.min(dx / 2.).min(ym - y1);
                            pb.line_to(p(x1, ym - r));
                            pb.curve_to(p(x1 + sx * r, ym), p(x1, ym));
                            pb.line_to(p(x2 - sx * r, ym));
                            pb.curve_to(p(x2, ym + r), p(x2, ym));
                            pb.line_to(p(x2, y2));
                        }
                    }
                    let alpha = if s.faint { 0.42 } else if s.dashed { 0.75 } else { 1. };
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, with_alpha(*col, alpha));
                    }
                }
                // The ring round a commit not pushed yet.
                if unpushed && !merge && stash.is_none() {
                    let r = px(NODE / 2. + 3.);
                    let c = p(lane_x(lane), ROW / 2.);
                    window.paint_quad(quad(Bounds::new(point(c.x - r, c.y - r), size(r * 2., r * 2.)), r, transparent_black(), px(1.5), with_alpha(color, 0.55), BorderStyle::Solid));
                }
            },
        )
        .absolute()
        .size_full();

        // The node: a merge dot, a stash disc, or the author's face in a ring.
        let ring = if is_head_commit { bright } else { color };
        let node: AnyElement = if let Some(_) = stash {
            div()
                .absolute()
                .left(px(lane_x(lane) - NODE / 2.))
                .top(px(ROW / 2. - NODE / 2.))
                .size(px(NODE))
                .rounded_full()
                .bg(bg)
                .border_2()
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .child(icon("archive").size(px(9.)).text_color(color))
                .into_any_element()
        } else if merge {
            let d = 10.;
            div()
                .absolute()
                .left(px(lane_x(lane) - d / 2.))
                .top(px(ROW / 2. - d / 2.))
                .size(px(d))
                .rounded_full()
                .when(unpushed || unpulled, |e| e.bg(bg))
                .when(!(unpushed || unpulled), |e| e.bg(color))
                .border_2()
                .border_color(ring)
                .when(unpulled, |e| e.border_dashed().opacity(0.8))
                .into_any_element()
        } else {
            let face = avatar::face(&row.author, &row.email, NODE - 2., cx);
            div()
                .absolute()
                .left(px(lane_x(lane) - NODE / 2.))
                .top(px(ROW / 2. - NODE / 2.))
                .size(px(NODE))
                .rounded_full()
                .border_2()
                .border_color(ring)
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .when(unpulled, |e| e.border_dashed().opacity(0.75))
                .child(face.size(px(NODE - 4.)).text_size(px(6.5)))
                .into_any_element()
        };
        let tip = node_tip(row, &layout.page);

        let refs_cell: AnyElement = if let Some(n) = naming {
            let tint = with_alpha(color, 0.18);
            h_flex()
                .w(u(cols.refs + cols.graph))
                .flex_none()
                .h_full()
                .pl(u(8.))
                .child(
                    h_flex()
                        .w_full()
                        .h(u(26.))
                        .gap(u(6.))
                        .px(u(6.))
                        .rounded(px(4.))
                        .bg(tint)
                        .border_1()
                        .border_color(with_alpha(color, 0.6))
                        .child(icon("git-branch-plus").size(u(14.)).text_color(color))
                        .child(div().flex_1().min_w_0().child(Input::new(&n.input).appearance(false).small()))
                        .when_some(n.problem.clone(), |d, p| d.child(div().flex_none().text_size(u(12.)).text_color(c.danger).child(p))),
                )
                .into_any_element()
        } else {
            div().into_any_element()
        };

        let message = h_flex()
            .flex_1()
            .min_w_0()
            .pl(u(8.))
            .gap(u(6.))
            .when(stash.is_some(), |d| d.child(icon("archive").size(u(13.)).text_color(c.muted)))
            .children(self.sign_icon(&row.oid, ix, cx))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(if current_hit {
                        c.match_fg
                    } else if quiet_message(merge, stash.is_some(), selected || marked || is_hit) {
                        c.muted
                    } else {
                        c.text
                    })
                    .when(current_hit, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(summary.clone()),
            );

        let drag = DragCommit { oid: oid.clone(), summary: summary.clone() };
        let oid_click = oid.clone();
        let oid_drop = oid.clone();
        let weak = cx.entity().downgrade();
        let project = self.project.clone();
        h_flex()
            .id(("commit", ix))
            .h(px(ROW))
            .w_full()
            .text_size(u(13.5))
            .cursor_pointer()
            .when(dim, |d| d.opacity(0.36))
            .when(selected, |d| d.bg(c.selected))
            .when(marked && !selected, |d| d.bg(with_alpha(c.accent, 0.12)))
            .when(!selected && !marked, |d| d.hover(|s| s.bg(c.hover)))
            .when(naming.is_none(), |d| {
                d.on_drag(drag, |d, _, _, cx| cx.new(|_| DragLabel { label: d.summary.clone().into(), icon: "git-commit-horizontal" }))
            })
            .drag_over::<DragBranch>(move |s, _, _, cx| s.bg(with_alpha(ui(cx).accent, 0.15)))
            .on_drop(cx.listener(move |this, d: &DragBranch, window, cx| this.drop_branch_on_row(d, &oid_drop, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, _| this.menu_row = Some(ix)))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.click_row(ix, &oid_click, ev.modifiers(), cx);
            }))
            .map(|d| {
                if naming.is_some() {
                    d.child(refs_cell)
                } else {
                    d.when(cols.show_refs, |d| d.child(render_chips(&chips, ghost, row.color, &project, ix, cols.refs, cx)))
                        .child(
                            div()
                                .id(("lanes", ix))
                                .relative()
                                .h_full()
                                .w(u(cols.graph))
                                .flex_none()
                                .overflow_hidden()
                                .child(lanes)
                                .child(node.into_any_element())
                                // A node past the cut-off edge: a half dot on the edge in its colour,
                                // so the row still shows it has a commit out there.
                                .when(lane_x(lane) + 2. > edge, |d| {
                                    d.child(div().absolute().left(px(edge - 4.)).top(px(ROW / 2. - 4.)).size(px(8.)).rounded_full().bg(color))
                                })
                                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
                }
            })
            .child(message)
            .when(cols.show_author, |d| d.child(div().w(u(cols.author)).flex_none().pl(u(8.)).truncate().text_color(c.muted).child(row.author.clone())))
            .when(cols.show_date, |d| {
                let full = graph_util::full_time(row.time);
                d.child(
                    div()
                        .id(("date", ix))
                        .w(u(cols.date))
                        .flex_none()
                        .pl(u(8.))
                        .truncate()
                        .text_color(c.muted)
                        .child(graph_util::relative_time(row.time))
                        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx)),
                )
            })
            .child(div().w(u(36.)).flex_none())
            .context_menu(move |menu, window, cx| commit_menu(weak.clone(), ix, menu, window, cx))
    }

    /// A pill at the bottom right while the commit you are on is scrolled out of view.
    fn head_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.layout.as_ref()?;
        let row = l.head_row? + 1;
        if self.visible.is_empty() || self.visible.contains(&row) {
            return None;
        }
        let up = row < self.visible.start;
        let color = lane_color(l.head_color, cx);
        let name = self.project.read(cx).info.as_ref().filter(|i| !i.detached).map(|i| i.head.clone()).unwrap_or_else(|| "HEAD".into());
        let short = l.page.rows[row - 1].short.clone();
        Some(
            div()
                .absolute()
                .bottom(u(16.))
                .right(u(52.))
                .child(
                    h_flex()
                        .id("head-pill")
                        .h(u(28.))
                        .px(u(10.))
                        .gap(u(6.))
                        .max_w(u(220.))
                        .rounded(px(14.))
                        .bg(with_alpha(color, 0.18))
                        .border_1()
                        .border_color(with_alpha(color, 0.5))
                        .text_size(u(12.5))
                        .text_color(color)
                        .cursor_pointer()
                        .shadow_md()
                        .child(icon(if up { "chevron-up" } else { "chevron-down" }).size(u(13.)))
                        .child(div().truncate().child(name))
                        .tooltip(move |window, cx| Tooltip::new(format!("Scroll to {short} — the commit you are on")).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.scroll.scroll_to_item(row, ScrollStrategy::Center);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    fn sign_icon(&self, oid: &str, ix: usize, cx: &App) -> Option<AnyElement> {
        use gitnoob_core::sign::Verdict;
        let m = self.signs.get(oid)?;
        let w = crate::diff_style::work(cx);
        let (ic, color, what) = match m.verdict {
            Verdict::Good => ("shield-check", w.added, "Signed"),
            Verdict::Untrusted => ("shield", w.warning, "Signed with a key nothing here vouches for"),
            Verdict::Bad => ("shield-x", w.removed, "Bad signature"),
            Verdict::Unchecked => ("shield-alert", ui(cx).muted, "Signed, but the key is not on this machine"),
            Verdict::None => return None,
        };
        let tip: SharedString = match &m.signer {
            Some(s) => format!("{what} by {s}").into(),
            None => what.into(),
        };
        Some(div().id(("sign", ix)).flex_none().child(icon(ic).size(u(13.)).text_color(color)).tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)).into_any_element())
    }

    fn click_row(&mut self, ix: usize, oid: &str, m: Modifiers, cx: &mut Context<Self>) {
        if m.platform || m.control {
            if let Some(at) = self.marks.iter().position(|o| o == oid) {
                self.marks.remove(at);
            } else {
                if self.marks.is_empty() {
                    if let Some(sel) = self.project.read(cx).selected_commit.clone() {
                        self.marks.push(sel);
                    }
                }
                if !self.marks.iter().any(|o| o == oid) {
                    self.marks.push(oid.to_string());
                }
            }
            self.anchor = Some(ix);
            cx.notify();
            return;
        }
        if m.shift {
            if let Some(a) = self.anchor.or(Some(self.selected_index(cx))) {
                let (lo, hi) = (a.min(ix).max(1), a.max(ix));
                self.marks = (lo..=hi).filter_map(|i| self.rows().get(i - 1).map(|r| r.oid.clone())).collect();
                cx.notify();
                return;
            }
        }
        self.marks.clear();
        self.anchor = Some(ix);
        self.select_index(ix, cx);
    }

    fn drop_branch_on_row(&mut self, d: &DragBranch, oid: &str, window: &mut Window, cx: &mut Context<Self>) {
        if d.remote {
            return;
        }
        let project = self.project.read(cx);
        let head = project.refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.is_head).map(|b| b.name.clone()));
        let busy = project.info.as_ref().is_some_and(|i| !i.state.is_empty() && i.state != "clean");
        if head.as_deref() != Some(d.name.as_str()) {
            let name = d.name.clone();
            self.project.update(cx, |p, cx| p.notify(crate::views::Notice::warning(format!("Check out {name} first — this moves the branch you are on")), cx));
            return;
        }
        if busy {
            self.project.update(cx, |p, cx| p.notify(crate::views::Notice::warning("Finish or abort what is running before moving the branch"), cx));
            return;
        }
        reset(&self.project, oid, gitnoob_core::work::ResetMode::Mixed, window, cx);
    }

    fn move_selection(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.rows().len() as isize;
        let ix = (self.selected_index(cx) as isize + by).clamp(0, n);
        self.marks.clear();
        self.select_index(ix as usize, cx);
    }
}

fn ui_border_hover() -> Hsla {
    hsla(0.6, 0.5, 0.6, 0.35)
}

fn node_tip(row: &GraphRow, page: &GraphPage) -> SharedString {
    let mut s = format!("{} · {}", row.author, graph_util::full_time(row.time));
    if row.stash.is_some() {
        s = format!("{} · a stash, not a commit", row.summary);
    } else if row.parents.len() > 1 {
        s.push_str(" · a branch joins here");
    }
    if row.unpushed {
        s.push_str(" · not pushed yet");
    }
    if row.unpulled {
        s.push_str(" · not pulled yet");
    }
    if !row.carries.is_empty() {
        let names: Vec<String> = row
            .carries
            .iter()
            .map(|o| page.rows.iter().find(|r| &r.oid == o).and_then(|r| r.labels.first().map(|l| l.name.clone())).unwrap_or_else(|| o[..7.min(o.len())].to_string()))
            .collect();
        s.push_str(&format!(" · carries {}: squashed or rebased in, not merged", names.join(", ")));
    }
    if let Some(carrier) = page.rows.iter().find(|r| r.carries.contains(&row.oid)) {
        s.push_str(&format!(" · folded into {} without a merge", carrier.short));
    }
    s.into()
}

fn render_chips(chips: &[Chip], ghost: Option<String>, color: usize, project: &Entity<Project>, ix: usize, width: f32, cx: &mut Context<GraphView>) -> AnyElement {
    let c = ui(cx);
    let lane = lane_color(color, cx);
    let Some(first) = chips.first().cloned() else {
        // A chip-less row: a faint chip of the branch the line leads to, on hover.
        return h_flex()
            .id(("ghost", ix))
            .group("ghost")
            .w(u(width))
            .flex_none()
            .h_full()
            .pl(u(10.))
            .when_some(ghost, |d, name| {
                let tip: SharedString = format!("On {name}\nDouble-click to check it out").into();
                let project = project.clone();
                let name2 = name.clone();
                d.child(
                    div()
                        .opacity(0.)
                        .group_hover("ghost", |s| s.opacity(0.62))
                        .max_w_full()
                        .h(u(20.))
                        .px(u(6.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .text_size(u(12.))
                        .text_color(lane)
                        .border_1()
                        .border_dashed()
                        .border_color(with_alpha(lane, 0.5))
                        .child(div().truncate().child(name.clone())),
                )
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(move |ev, window, cx| {
                    if ev.click_count() == 2 {
                        { let _ = window; ops::checkout(&project, name2.clone(), cx); }
                    }
                })
            })
            .into_any_element();
    };
    let more = chips.len() - 1;
    let all: SharedString = chips.iter().map(|c| format!("{}{}", c.name, if c.hint().is_empty() { String::new() } else { format!(" — {}", c.hint()) })).collect::<Vec<_>>().join("\n").into();
    let (bg, fg, border) = match first.kind {
        ChipKind::Head => (lane, c.bg, lane),
        _ if first.current => (lane, c.bg, lane),
        ChipKind::Local => (with_alpha(lane, 0.14), lane, with_alpha(lane, 0.0)),
        ChipKind::Remote => (transparent_black(), lane, with_alpha(lane, 0.55)),
        ChipKind::Tag => {
            let gold = crate::diff_style::work(cx).warning;
            (with_alpha(gold, 0.14), gold, with_alpha(gold, 0.0))
        }
    };
    let chip_icon = match first.kind {
        ChipKind::Head => "check",
        _ if first.current => "check",
        ChipKind::Local => "git-branch",
        ChipKind::Remote => "cloud",
        ChipKind::Tag => "tag",
    };
    let name = first.name.clone();
    let drag = DragBranch { name: first.name.clone(), remote: first.kind == ChipKind::Remote };
    let project_drop = project.clone();
    let project_dbl = project.clone();
    let target = first.name.clone();
    let is_branch = matches!(first.kind, ChipKind::Local);
    let current = first.current;
    h_flex()
        .w(u(width))
        .flex_none()
        .h_full()
        .pl(u(8.))
        .pr(u(4.))
        .gap(u(4.))
        .overflow_hidden()
        .child(
            h_flex()
                .id(("chip", ix))
                .min_w_0()
                .max_w(u(180.))
                .h(u(20.))
                .px(u(6.))
                .gap(u(4.))
                .rounded(px(4.))
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_size(u(12.))
                .font_weight(if current { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .text_color(fg)
                .child(icon(chip_icon).size(u(12.)).flex_none())
                .child(avatar::mid_truncate(&name, 6))
                // A narrow column keeps the name rather than the "also on the remote" cloud.
                .when(!first.remotes.is_empty() && width >= 150., |d| d.child(icon("cloud").size(u(11.)).flex_none().opacity(0.8)))
                .tooltip(move |window, cx| Tooltip::new(all.clone()).build(window, cx))
                .on_drag(drag, |d, _, _, cx| cx.new(|_| DragLabel { label: d.name.clone().into(), icon: if d.remote { "cloud" } else { "git-branch" } }))
                .when(is_branch, |d| {
                    d.drag_over::<DragBranch>(move |s, _, _, cx| s.border_color(ui(cx).accent).bg(with_alpha(ui(cx).accent, 0.2)))
                        .drag_over::<DragCommit>(move |s, _, _, cx| s.border_color(ui(cx).accent).bg(with_alpha(ui(cx).accent, 0.2)))
                        .on_drop({
                            let project = project_drop.clone();
                            let target = target.clone();
                            move |d: &DragBranch, window, cx| {
                                if d.name != target {
                                    ops::drop_on_branch(&project, ops::Dropped::Branch(d.clone()), &target, window, cx)
                                }
                            }
                        })
                        .on_drop({
                            let project = project_drop.clone();
                            let target = target.clone();
                            move |d: &DragCommit, window, cx| ops::drop_on_branch(&project, ops::Dropped::Commit(d.clone()), &target, window, cx)
                        })
                })
                .on_click(move |ev, window, cx| {
                    if ev.click_count() == 2 && !current {
                        { let _ = window; ops::checkout(&project_dbl, name.clone(), cx); }
                    }
                }),
        )
        .when_some(review_badge(&first, project, ix, cx), |d, b| d.child(b))
        .when(more > 0, |d| d.child(div().flex_none().text_size(u(11.5)).text_color(c.muted).child(format!("+{more}"))))
        .into_any_element()
}

/// "#12" (GitHub) / "!12" (GitLab) after a branch chip whose branch has an open review, tinted by
/// its checks; a click opens the review.
fn review_badge(chip: &Chip, project: &Entity<Project>, ix: usize, cx: &App) -> Option<AnyElement> {
    if chip.kind == ChipKind::Tag {
        return None;
    }
    let p = project.read(cx);
    let r = p.review_for(&chip.name)?;
    let c = ui(cx);
    let w = crate::diff_style::work(cx);
    let tint = match r.checks.as_deref() {
        Some("failure") => w.removed,
        Some("pending") => w.warning,
        Some("success") => w.added,
        _ => c.muted,
    };
    let num = r.number as u64;
    let project = project.clone();
    let tip: SharedString = format!("{} {}", p.review_ref(r.number), r.title).into();
    Some(
        div()
            .id(("chip-review", ix))
            .flex_none()
            .px(u(3.))
            .rounded(px(3.))
            .text_size(u(11.5))
            .text_color(tint)
            .cursor_pointer()
            .hover(|s| s.bg(c.hover))
            .child(p.review_ref(r.number))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(move |_, _, cx| project.update(cx, |p, cx| p.open(CenterItem::Review { number: num }, cx)))
            .into_any_element(),
    )
}

fn wip_menu(weak: WeakEntity<GraphView>, menu: PopupMenu, _window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    use crate::shell_menu::item;
    let Some(this) = weak.upgrade() else { return menu };
    let project = this.read(cx).project.clone();
    let p = project.read(cx);
    let status = p.status.clone();
    let detached = p.info.as_ref().is_some_and(|i| i.detached);
    let unstaged: Vec<String> = status.as_ref().map(|s| s.unstaged.iter().filter(|e| e.kind != "untracked").map(|e| e.path.clone()).collect()).unwrap_or_default();
    let staged = status.as_ref().is_some_and(|s| !s.staged.is_empty());
    let (p1, p2, p3, p4) = (project.clone(), project.clone(), project.clone(), project.clone());
    crate::shell_menu::menu(menu)
        .label("Uncommitted changes")
        .item(item("Stage everything").icon(IconName::Plus).on_click(move |_, _, cx| {
            p1.update(cx, |p, cx| p.op_index("Staging…", |s| gitnoob_core::work::stage_all(s), |_, _, _| {}, cx));
        }))
        .item(item("Stash everything").icon(icon("archive")).on_click(move |_, _, cx| ops::stash_push(&p2, None, cx)))
        .item(item("Absorb staged changes into their commits…").icon(icon("git-merge")).disabled(detached || !staged).on_click(move |_, window, cx| crate::rewrite_dialogs::open(&p4, Rewrite::Absorb, window, cx)))
        .separator()
        .item(item("Discard all unstaged changes").icon(icon("undo-2")).danger().disabled(unstaged.is_empty()).on_click(move |_, window, cx| {
            crate::changes::confirm_discard(&p3, unstaged.clone(), window, cx);
        }))
}

fn commit_menu(weak: WeakEntity<GraphView>, ix: usize, menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    use crate::shell_menu::item;
    let Some(this) = weak.upgrade() else { return menu };
    let (project, row, chips, marks, head_tip, solo) = {
        let g = this.read(cx);
        let Some(layout) = g.layout.as_ref() else { return menu };
        let Some(row) = layout.page.rows.get(ix - 1) else { return menu };
        let marks: Vec<String> = if g.marks.len() > 1 && g.marks.contains(&row.oid) { g.marks.clone() } else { vec![row.oid.clone()] };
        let head_tip = layout.head_row == Some(ix - 1);
        (g.project.clone(), row_clone(row), layout.chips[ix - 1].clone(), marks, head_tip, g.project.read(cx).solo.clone())
    };
    let p = project.read(cx);
    let detached = p.info.as_ref().is_some_and(|i| i.detached);
    let head_name = p.info.as_ref().map(|i| i.head.clone()).unwrap_or_default();
    let staged = p.status.as_ref().is_some_and(|s| !s.staged.is_empty());
    let oid = row.oid.clone();
    let short = row.short.clone();
    let many = marks.len() > 1;

    if let Some(index) = row.stash {
        let (p1, p2, p3) = (project.clone(), project.clone(), project.clone());
        let summary_for_drop = row.summary.clone();
        return crate::shell_menu::menu(menu)
            .label(SharedString::from(row.summary.clone()))
            .item(item("Apply and keep").icon(icon("archive")).on_click(move |_, _, cx| ops::stash_apply(&p1, index, false, cx)))
            .item(item("Pop (apply and remove)").on_click(move |_, _, cx| ops::stash_apply(&p2, index, true, cx)))
            .separator()
            .item(item("Drop this stash…").icon(IconName::Delete).danger().on_click(move |_, window, cx| crate::dialogs::drop_stash_dialog(&p3, index, summary_for_drop.clone(), window, cx)));
    }

    let title: SharedString = if many { format!("{} commits selected", marks.len()).into() } else { format!("{short} · {}", row.summary.chars().take(44).collect::<String>()).into() };
    let mut menu = crate::shell_menu::menu(menu).label(title);
    let mut any_checkout = false;
    for chip in chips.iter().filter(|c| !c.current && c.kind != ChipKind::Head) {
        let project = project.clone();
        let name = chip.name.clone();
        let label = format!("Checkout {}", chip.name);
        menu = menu.item(item(label).icon(icon(if chip.kind == ChipKind::Remote { "cloud" } else { "git-branch" })).keys(chip.hint()).on_click(move |_, _, cx| ops::checkout(&project, name.clone(), cx)));
        any_checkout = true;
    }
    if any_checkout {
        menu = menu.separator();
    }
    let w1 = weak.clone();
    let o1 = oid.clone();
    let (pa, pb, pc, pd, pe, pf, pg, ph) = (project.clone(), project.clone(), project.clone(), project.clone(), project.clone(), project.clone(), project.clone(), project.clone());
    menu = menu
        .item(item("Branch from here").icon(icon("git-branch-plus")).keys("type a name").on_click(move |_, window, cx| {
            let o = o1.clone();
            w1.update(cx, |g, cx| {
                g.begin_naming(Some(o), window, cx);
            })
            .ok();
        }))
        .item(item("Checkout this commit").keys("detaches HEAD").on_click({
            let o = oid.clone();
            move |_, _, cx| ops::checkout(&pa, o.clone(), cx)
        }))
        .item(item("Tag this commit…").icon(icon("tag")).on_click({
            let o = oid.clone();
            move |_, window, cx| crate::dialogs::tag_dialog(&pb, o.clone(), window, cx)
        }))
        .separator()
        .item(
            item("Rebase the commits above this…")
                .icon(icon("list-tree"))
                .keys(if head_tip { "nothing above it" } else if detached { "not on a branch" } else { "reorder, squash, drop" })
                .disabled(head_tip || detached)
                .on_click({
                    let o = oid.clone();
                    move |_, _, cx| pc.update(cx, |p, cx| p.open(CenterItem::Rebase { onto: o.clone() }, cx))
                }),
        );
    let parent = row.parents.first().cloned();
    menu = if many {
        let m = marks.clone();
        menu.item(item(format!("Squash {} commits into one…", marks.len())).keys("one commit, one message").on_click(move |_, window, cx| crate::rewrite_dialogs::open(&pd, Rewrite::Squash { oids: m.clone() }, window, cx)))
    } else {
        let o = oid.clone();
        let par = parent.clone();
        menu.item(
            item("Squash into the commit below…")
                .keys(par.as_ref().map(|p| format!("with {}", &p[..7.min(p.len())])).unwrap_or_else(|| "nothing below it".into()))
                .disabled(par.is_none() || detached)
                .on_click(move |_, window, cx| {
                    if let Some(par) = par.clone() {
                        crate::rewrite_dialogs::open(&pd, Rewrite::Squash { oids: vec![par, o.clone()] }, window, cx)
                    }
                }),
        )
    };
    let single_parent = row.parents.len() == 1;
    menu = menu
        .item(item("Fix up this commit with the staged changes…").disabled(detached || !staged).on_click({
            let o = oid.clone();
            move |_, window, cx| crate::rewrite_dialogs::open(&pe, Rewrite::Fixup { oid: o.clone() }, window, cx)
        }))
        .item(item("Amend this commit's message…").icon(icon("pencil-line")).disabled(detached).on_click({
            let o = oid.clone();
            move |_, window, cx| crate::rewrite_dialogs::open(&pf, Rewrite::Reword { oid: o.clone() }, window, cx)
        }))
        .item(item("Split this commit…").keys(if single_parent { "commit it in pieces" } else { "not here" }).disabled(detached || !single_parent).on_click({
            let o = oid.clone();
            move |_, window, cx| crate::rewrite_dialogs::open(&pg, Rewrite::Split { oid: o.clone() }, window, cx)
        }))
        .separator();
    let cp_label = if many { format!("Cherry-pick {} commits onto {head_name}", marks.len()) } else { "Cherry-pick onto current branch".into() };
    let (m1, m2, m3) = (marks.clone(), marks.clone(), marks.clone());
    let (q1, q2, q3, q4) = (project.clone(), project.clone(), project.clone(), project.clone());
    let wclear = weak.clone();
    menu = menu
        .item(item(cp_label).icon(icon("git-pull-request")).keys(if many { "oldest first" } else { "" }).on_click(move |_, window, cx| {
            { let _ = window; ops::cherry_pick(&q1, m1.clone(), cx); }
            wclear.update(cx, |g, cx| {
                g.marks.clear();
                cx.notify();
            })
            .ok();
        }))
        .item(item(if many { format!("Cherry-pick {} without committing", marks.len()) } else { "Cherry-pick without committing".into() }).keys("stages the changes").on_click(move |_, _, cx| cherry(&q2, m2.clone(), true, false, cx)))
        .item(item("Cherry-pick, recording the origin").keys("adds \"cherry picked from\"").on_click(move |_, _, cx| cherry(&q3, m3.clone(), false, true, cx)))
        .item(item("Revert this commit").icon(icon("undo-2")).keys("adds a commit").disabled(many).on_click({
            let o = oid.clone();
            move |_, _, cx| ops::revert(&q4, o.clone(), cx)
        }));
    let o_reset = oid.clone();
    let p_reset = ph.clone();
    menu = menu.submenu(format!("Reset {head_name} to this commit"), window, cx, move |sub, _, _| {
        use gitnoob_core::work::ResetMode;
        let (a, b, c) = (p_reset.clone(), p_reset.clone(), p_reset.clone());
        let (o1, o2, o3) = (o_reset.clone(), o_reset.clone(), o_reset.clone());
        crate::shell_menu::menu(sub)
            .item(item("Soft").keys("keep all changes, staged").on_click(move |_, window, cx| reset(&a, &o1, ResetMode::Soft, window, cx)))
            .item(item("Mixed").keys("keep all changes, unstaged").on_click(move |_, window, cx| reset(&b, &o2, ResetMode::Mixed, window, cx)))
            .item(item("Hard").keys("discard all changes").danger().on_click(move |_, window, cx| reset(&c, &o3, ResetMode::Hard, window, cx)))
    });
    let (full, sh) = (oid.clone(), short.clone());
    let (r1, r2) = (project.clone(), project.clone());
    let (o_msg, o_patch) = (oid.clone(), oid.clone());
    menu = menu
        .separator()
        .item(item("Copy full hash").icon(IconName::Copy).on_click(move |_, _, cx| copy(full.clone(), cx)))
        .item(item("Copy short hash").keys(short.clone()).on_click(move |_, _, cx| copy(sh.clone(), cx)));
    let branches: Vec<String> = chips.iter().filter(|c| matches!(c.kind, ChipKind::Local | ChipKind::Remote)).flat_map(|c| std::iter::once(c.name.clone()).chain(c.remotes.clone())).collect();
    if branches.len() == 1 {
        let b = branches[0].clone();
        menu = menu.item(item("Copy branch name").on_click(move |_, _, cx| copy(b.clone(), cx)));
    } else if branches.len() > 1 {
        let list = branches.clone();
        menu = menu.submenu("Copy branch name", window, cx, move |sub, _, _| {
            let mut sub = crate::shell_menu::menu(sub);
            for b in &list {
                let b2 = b.clone();
                sub = sub.item(item(b.clone()).on_click(move |_, _, cx| copy(b2.clone(), cx)));
            }
            sub
        });
    }
    menu = menu
        .item(item("Copy message").on_click(move |_, _, cx| {
            let o = o_msg.clone();
            copy_from_core(&r1, move |s| gitnoob_core::work::commit_message_text(s, &o), cx);
        }))
        .item(item("Copy patch").on_click(move |_, _, cx| {
            let o = o_patch.clone();
            copy_from_core(&r2, move |s| gitnoob_core::work::commit_patch(s, &o), cx);
        }));
    // Solo.
    let solo_ref = chips.iter().find(|c| matches!(c.kind, ChipKind::Local | ChipKind::Remote)).map(|c| match c.kind {
        ChipKind::Local => format!("refs/heads/{}", c.name),
        _ => format!("refs/remotes/{}", c.name),
    });
    let show_solo = solo_ref.as_ref().is_some_and(|r| solo != vec![r.clone()]);
    if show_solo || !solo.is_empty() {
        menu = menu.separator();
    }
    if show_solo {
        let r = solo_ref.unwrap();
        let label = format!("Solo {}", r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/"));
        let w = weak.clone();
        menu = menu.item(item(label).icon(icon("focus")).keys("hides the other branches").on_click(move |_, _, cx| {
            let r = r.clone();
            w.update(cx, |g, cx| g.solo(vec![r], cx)).ok();
        }));
    }
    if !solo.is_empty() {
        let w = weak.clone();
        menu = menu.item(item("Show every branch").keys("stop soloing").on_click(move |_, _, cx| {
            w.update(cx, |g, cx| g.solo(Vec::new(), cx)).ok();
        }));
    }
    let w = weak.clone();
    menu.separator().item(item("Search for this hash").icon(IconName::Search).on_click(move |_, window, cx| {
        let s = short.clone();
        w.update(cx, |g, cx| {
            g.open_find(window, cx);
            if let Some(bar) = g.find.clone() {
                bar.update(cx, |b, cx| b.set_query(&s, window, cx));
            }
        })
        .ok();
    }))
}

/// Moves the current branch to `oid`: soft and mixed straight away, hard through the shell's
/// reset dialog (it shows what would be lost first).
fn reset(project: &Entity<Project>, oid: &str, mode: gitnoob_core::work::ResetMode, window: &mut Window, cx: &mut App) {
    use gitnoob_core::work::ResetMode;
    if mode == ResetMode::Hard {
        crate::dialogs::reset_dialog(project, oid.to_string(), window, cx);
        return;
    }
    let oid = oid.to_string();
    project.update(cx, |p, cx| p.op("Resetting…", move |s| gitnoob_core::work::reset(s, &oid, mode), |_, _, _| {}, cx));
}

/// Cherry-picks with options (the shell's `ops::cherry_pick` is the plain one).
fn cherry(project: &Entity<Project>, oids: Vec<String>, no_commit: bool, record_origin: bool, cx: &mut App) {
    let options = gitnoob_core::work::CherryPickOptions { no_commit, record_origin };
    project.update(cx, |p, cx| p.op("Cherry-picking…", move |s| gitnoob_core::work::cherry_pick(s, &oids, options), |_, _, _| {}, cx));
}

fn row_clone(r: &GraphRow) -> GraphRow {
    GraphRow {
        oid: r.oid.clone(),
        short: r.short.clone(),
        summary: r.summary.clone(),
        author: r.author.clone(),
        email: r.email.clone(),
        time: r.time,
        parents: r.parents.clone(),
        lane: r.lane,
        color: r.color,
        width: r.width,
        segments: Vec::new(),
        labels: Vec::new(),
        unpushed: r.unpushed,
        unpulled: r.unpulled,
        carries: r.carries.clone(),
        stash: r.stash,
    }
}

fn copy_from_core(project: &Entity<Project>, f: impl FnOnce(&gitnoob_core::state::AppState) -> Result<String, String> + Send + 'static, cx: &mut App) {
    let task = project.read(cx).call(cx, f);
    let project = project.clone();
    cx.spawn(async move |cx| {
        let r = task.await;
        cx.update(|cx| match r {
            Ok(text) => copy(text, cx),
            Err(e) => project.update(cx, |p, cx| p.notify(crate::views::Notice::error("Could not copy", e), cx)),
        });
    })
    .detach();
}

impl Focusable for GraphView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for GraphView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let n = self.rows().len();
        let count = 1 + n + usize::from(self.has_more());
        let loaded = self.layout.is_some();
        if loaded && self.debug_name {
            self.debug_name = false;
            cx.defer_in(window, |this, window, cx| {
                this.begin_naming(None, window, cx);
            });
        }
        if loaded {
            if let Some(q) = self.debug_find.take() {
                cx.defer_in(window, move |this, window, cx| {
                    this.open_find(window, cx);
                    if let Some(bar) = this.find.clone() {
                        bar.update(cx, |b, cx| b.set_query(&q, window, cx));
                    }
                    this.query = q.clone();
                    this.recompute_hits(true, cx);
                });
            }
        }
        let error = self.project.read(cx).error.clone();
        let list = uniform_list("graph-rows", count, cx.processor(|this, range, window, cx| this.render_rows(range, window, cx)))
            .track_scroll(&self.scroll)
            .size_full();
        let list = div().id("graph-body").relative().flex_1().min_h_0().w_full().child(list).vertical_scrollbar(&self.scroll);
        let _ = window;
        div()
            .id("graph")
            .relative()
            .key_context("GraphView")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(c.bg)
            .text_color(c.text)
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &PageUpRows, _, cx| this.move_selection(-(this.viewport_rows as isize - 1), cx)))
            .on_action(cx.listener(|this, _: &PageDownRows, _, cx| this.move_selection(this.viewport_rows as isize - 1, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.select_index(0, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                let n = this.rows().len();
                this.select_index(n, cx)
            }))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.find.is_some() {
                    this.close_find(window, cx);
                } else if !this.project.read(cx).solo.is_empty() {
                    this.solo(Vec::new(), cx);
                } else if !this.marks.is_empty() {
                    this.marks.clear();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &FindNextHit, _, cx| this.step_hit(1, cx)))
            .on_action(cx.listener(|this, _: &FindPreviousHit, _, cx| this.step_hit(-1, cx)))
            .on_drag_move(cx.listener(|this, ev: &DragMoveEvent<ResizeDrag>, _, cx| this.drag_resize(ev.event.position.x, cx)))
            .on_drop(cx.listener(|this, _: &ResizeDrag, _, cx| {
                this.resize = None;
                this.save_columns(cx);
            }))
            .child({
                let weak = cx.entity().downgrade();
                canvas(
                    move |bounds, window, cx| {
                        let zoom = f32::from(window.rem_size()) / crate::theme::BASE_FONT;
                        let w = f32::from(bounds.size.width) / zoom;
                        weak.update(cx, |this, cx| {
                            if (this.width - w).abs() > 2. || (this.zoom - zoom).abs() > 0.001 {
                                this.width = w;
                                this.zoom = zoom;
                                cx.notify();
                            }
                        })
                        .ok();
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
            })
            .children(self.find.clone())
            .child(self.render_header(cx))
            .children(self.head_pill(cx))
            .map(|d| {
                if let Some(e) = error.filter(|_| !loaded) {
                    d.child(div().p(u(24.)).text_color(c.danger).child(e))
                } else if !loaded {
                    d.child(skeleton(cx))
                } else if n == 0 {
                    // Under the working-tree row, not below the (full height) list.
                    d.child(list).child(div().absolute().left_0().top(u(ROW * 2.)).p(u(24.)).text_color(c.muted).child("No commits yet"))
                } else {
                    d.child(list)
                }
            })
    }
}

/// A quiet static placeholder while the first page loads (no spinner).
fn skeleton(cx: &App) -> impl IntoElement {
    let c = ui(cx);
    div().flex_1().w_full().flex().flex_col().children((0..14).map(|i| {
        h_flex()
            .h(px(ROW))
            .px(u(12.))
            .gap(u(12.))
            .child(div().w(u(110.)).h(u(10.)).rounded(px(3.)).bg(c.elevated).opacity(0.5))
            .child(div().size(px(10.)).rounded_full().bg(c.elevated))
            .child(div().w(u(180. + (i * 37 % 160) as f32)).h(u(10.)).rounded(px(3.)).bg(c.elevated).opacity(0.6))
    }))
}

/// Whether a row's message steps back to the muted colour: merges do, so the commits that carry
/// the work stand out. Not while the row is selected, marked or a search hit. A stash also has
/// more than one parent, but it is not a merge.
fn quiet_message(merge: bool, stash: bool, picked: bool) -> bool {
    merge && !stash && !picked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols() -> Columns {
        Columns::default()
    }

    #[::core::prelude::v1::test]
    fn only_merges_nobody_picked_are_muted() {
        assert!(quiet_message(true, false, false));
        assert!(!quiet_message(false, false, false));
        assert!(!quiet_message(true, true, false));
        assert!(!quiet_message(true, false, true));
    }

    #[::core::prelude::v1::test]
    fn a_wide_pane_keeps_every_column_and_lane() {
        let c = fit_columns(cols(), lanes_w(28), 2400.);
        assert_eq!(c.graph, lanes_w(28));
        assert!(c.show_author && c.show_date && c.show_refs);
        assert_eq!(c.refs, 150.);
    }

    #[::core::prelude::v1::test]
    fn a_laptop_pane_cuts_the_graph_before_the_author_goes() {
        // 28 lanes in a 900px center: the graph gives way to 8 lanes, author and date stay.
        let c = fit_columns(cols(), lanes_w(28), 900.);
        assert!(c.show_author && c.show_date);
        assert!(c.graph >= lanes_w(GRAPH_SOFT) && c.graph < lanes_w(28));
        assert!(c.refs + c.graph + 36. + MESSAGE_MIN + 8. + c.author + c.date <= 900.);
    }

    #[::core::prelude::v1::test]
    fn a_narrow_pane_keeps_the_message_readable() {
        let c = fit_columns(cols(), lanes_w(28), 400.);
        assert!(!c.show_author && !c.show_date);
        assert_eq!(c.refs, 90.);
        assert_eq!(c.graph, lanes_w(GRAPH_HARD));
    }

    #[::core::prelude::v1::test]
    fn a_saved_cap_holds_and_a_small_graph_is_left_alone() {
        let saved = Columns { graph: 120., ..cols() };
        assert_eq!(fit_columns(saved, lanes_w(28), 2400.).graph, 120.);
        // Fewer lanes than the cap: drawn at their own width, never wider, never cut below it.
        assert_eq!(fit_columns(saved, lanes_w(2), 2400.).graph, lanes_w(2));
        assert_eq!(fit_columns(cols(), lanes_w(2), 500.).graph, lanes_w(2));
    }
}
