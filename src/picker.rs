//! Small pickers over the window: the repository switcher (⌘P, ProjectSwitcher.vue: open tabs +
//! recents, open / clone / create), recent files (⌘E), "check out a branch" (Repository menu)
//! and the ⌘K finder (settings, repositories, branches, a few actions; ranking in `finder.rs`).
//! OWNER: shell agent.
use crate::actions::*;
use crate::assets::Lucide;
use crate::finder::{self, Candidate, Kind};
use crate::ops;
use crate::project::Project;
use crate::shell_fuzzy;
use crate::shell_widgets::keycap;
use crate::state;
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use std::path::PathBuf;

const MAX: usize = 80;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickerMode {
    Projects,
    RecentFiles,
    Branches,
    /// "New scratch file": what kind, or a name.
    Scratch,
    Find,
}

pub enum PickerEvent {
    Dismiss,
    OpenRepo(PathBuf),
}

#[derive(Clone)]
enum Item {
    /// Open, clone or create a repository.
    Action(&'static str),
    Repo(PathBuf),
    File(String),
    Checkout(String),
    /// A new scratch file by this name.
    Scratch(String),
    /// ⌘K: a setting (opens settings there) or one of `finder::ACTIONS`.
    Setting(&'static str),
    Run(&'static str),
}

struct Entry {
    item: Item,
    icon: &'static str,
    label: SharedString,
    positions: Vec<usize>,
    hint: Option<SharedString>,
    /// Shortcut keys, right-aligned (⌘K actions).
    keys: Option<SharedString>,
    score: i64,
}

pub struct Picker {
    pub mode: PickerMode,
    open_roots: Vec<PathBuf>,
    project: Option<Entity<Project>>,
    input: Entity<InputState>,
    entries: Vec<Entry>,
    selected: usize,
    scroll: ScrollHandle,
    _sub: Subscription,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    pub fn new(mode: PickerMode, project: Option<Entity<Project>>, open_roots: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = match mode {
            PickerMode::Projects => "Go to a repository…",
            PickerMode::RecentFiles => "Recent files…",
            PickerMode::Branches => "Check out a branch…",
            PickerMode::Scratch => "A kind of file, or a name like orders.json",
            PickerMode::Find => "Find settings, repositories, branches…",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                let q = input.read(cx).value().to_string();
                this.update_query(&q, cx);
            }
            InputEvent::PressEnter { secondary, .. } => this.confirm(*secondary, window, cx),
            _ => {}
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        let mut this = Picker { mode, open_roots, project, input, entries: Vec::new(), selected: 0, scroll: ScrollHandle::new(), _sub: sub };
        this.update_query("", cx);
        this
    }

    #[cfg(debug_assertions)]
    pub fn set_query(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        let q = q.to_string();
        self.input.update(cx, |i, cx| i.set_value(q.clone(), window, cx));
        self.update_query(&q, cx);
    }

    fn repos(&self, q: &str, cx: &App, out: &mut Vec<Entry>, bias: i64) {
        let config = state::config(cx);
        let Some(profile) = config.active() else { return };
        let open = &self.open_roots;
        let mut seen = std::collections::HashSet::new();
        let list = profile.projects.iter().map(|p| (p, true)).chain(profile.recents.iter().map(|p| (p, false)));
        for (i, (p, tab)) in list.enumerate() {
            if !seen.insert(p.path.clone()) {
                continue;
            }
            let path = PathBuf::from(&p.path);
            let is_open = open.contains(&path);
            let name = crate::shell_store::project_name(cx, &p.path);
            let text = format!("{name} {}", p.path);
            let Some((score, positions)) = shell_fuzzy::score(q, &name).or_else(|| shell_fuzzy::score(q, &text).map(|(s, _)| (s - 50, Vec::new()))) else { continue };
            let home = std::env::var("HOME").unwrap_or_default();
            let shown = if !home.is_empty() && p.path.starts_with(&home) { format!("~{}", &p.path[home.len()..]) } else { p.path.clone() };
            out.push(Entry {
                item: Item::Repo(path),
                icon: if is_open || tab { "folder-git-2" } else { "folder" },
                label: name.into(),
                positions,
                hint: Some(if is_open { format!("{shown} · open").into() } else { shown.into() }),
                keys: None,
                score: if q.is_empty() { 10_000 - i as i64 } else { score } + bias,
            });
        }
    }

    fn branches(&self, q: &str, cx: &App, out: &mut Vec<Entry>, bias: i64) {
        let Some(p) = &self.project else { return };
        let p = p.read(cx);
        let Some(refs) = &p.refs else { return };
        let head = p.head_branch();
        for b in &refs.locals {
            if head.as_deref() == Some(b.name.as_str()) {
                continue;
            }
            if let Some((score, positions)) = shell_fuzzy::score(q, &b.name) {
                out.push(Entry {
                    item: Item::Checkout(b.name.clone()),
                    icon: "git-branch",
                    label: b.name.clone().into(),
                    positions,
                    hint: Some(b.upstream.clone().unwrap_or_default().into()),
                    keys: None,
                        score: score + bias,
                });
            }
        }
        {
            for b in &refs.remotes {
                if refs.locals.iter().any(|l| l.name == b.name) {
                    continue;
                }
                let full = format!("{}/{}", b.remote, b.name);
                if let Some((score, positions)) = shell_fuzzy::score(q, &full) {
                    out.push(Entry { item: Item::Checkout(full.clone()), icon: "cloud", label: full.into(), positions, hint: Some("remote branch".into()), keys: None, score: score + bias - 20 });
                }
            }
        }
    }

    /// ⌘K: settings, repositories (open tabs, then recents, as in ⌘P), the open repository's
    /// branches (as in the branch picker) and a few actions, ranked together by `finder::rank`.
    fn find(&self, q: &str, cx: &App) -> Vec<Entry> {
        let mut repos: Vec<Entry> = Vec::new();
        self.repos("", cx, &mut repos, 0);
        let mut branches: Vec<Entry> = Vec::new();
        if !q.is_empty() {
            self.branches("", cx, &mut branches, 0);
            // Next to settings and repositories, say what a local branch row is.
            for e in branches.iter_mut().filter(|e| e.icon == "git-branch") {
                let up = e.hint.take().unwrap_or_default();
                e.hint = Some(if up.is_empty() { "branch".into() } else { format!("branch · {up}").into() });
            }
        }
        let has_repo = self.project.is_some();
        let actions: Vec<&finder::FindAction> = finder::ACTIONS.iter().filter(|a| has_repo || !a.repo).collect();
        let extras: Vec<String> = crate::settings_view::SETTINGS.iter().map(crate::settings_view::haystack).collect();
        let repo_paths: Vec<String> = repos.iter().map(|e| match &e.item {
            Item::Repo(p) => p.to_string_lossy().into_owned(),
            _ => String::new(),
        }).collect();
        let mut cands: Vec<Candidate> = Vec::new();
        for (s, extra) in crate::settings_view::SETTINGS.iter().zip(&extras) {
            cands.push(Candidate { kind: Kind::Setting, label: s.label, extra });
        }
        for (e, path) in repos.iter().zip(&repo_paths) {
            cands.push(Candidate { kind: Kind::Repo, label: &e.label, extra: path });
        }
        for e in &branches {
            cands.push(Candidate { kind: Kind::Branch, label: &e.label, extra: "" });
        }
        for a in &actions {
            cands.push(Candidate { kind: Kind::Action, label: a.label, extra: a.keywords });
        }
        let n_settings = crate::settings_view::SETTINGS.len();
        let n_repos = repos.len();
        let n_branches = branches.len();
        let hits = finder::rank(q, &cands);
        let len = hits.len() as i64;
        hits.into_iter()
            .enumerate()
            .map(|(rank, h)| {
                let score = len - rank as i64;
                if h.ix < n_settings {
                    let s = &crate::settings_view::SETTINGS[h.ix];
                    let section = crate::settings_view::section_name(s.section);
                    let hint = match s.group {
                        // A section itself ("Profiles"): its name again would say nothing.
                        _ if section == s.label => "Settings".to_string(),
                        "" => section.to_string(),
                        group => format!("{section} · {group}"),
                    };
                    Entry { item: Item::Setting(s.id), icon: "settings", label: s.label.into(), positions: h.positions, hint: Some(hint.into()), keys: None, score }
                } else if h.ix < n_settings + n_repos {
                    let e = &repos[h.ix - n_settings];
                    Entry { item: e.item.clone(), icon: e.icon, label: e.label.clone(), positions: h.positions, hint: e.hint.clone(), keys: None, score }
                } else if h.ix < n_settings + n_repos + n_branches {
                    let e = &branches[h.ix - n_settings - n_repos];
                    Entry { item: e.item.clone(), icon: e.icon, label: e.label.clone(), positions: h.positions, hint: e.hint.clone(), keys: None, score }
                } else {
                    let a = actions[h.ix - n_settings - n_repos - n_branches];
                    let keys = Some(crate::shortcuts::hint(a.shortcut, cx)).filter(|k| !a.shortcut.is_empty() && !k.is_empty()).map(SharedString::from);
                    Entry { item: Item::Run(a.id), icon: a.icon, label: a.label.into(), positions: h.positions, hint: None, keys, score }
                }
            })
            .collect()
    }

    fn update_query(&mut self, q: &str, cx: &mut Context<Self>) {
        let q = q.trim();
        let mut out = Vec::new();
        match self.mode {
            PickerMode::Projects => {
                self.repos(q, cx, &mut out, 0);
                for (id, label, icon) in [("open-repo", "Open a folder…", "folder-open"), ("clone", "Clone a repository…", "cloud-download"), ("init", "New repository…", "folder-plus")] {
                    if let Some((score, positions)) = shell_fuzzy::score(q, label) {
                        out.push(Entry { item: Item::Action(id), icon, label: label.into(), positions, hint: None, keys: None, score: if q.is_empty() { -1 } else { score - 300 } });
                    }
                }
            }
            PickerMode::RecentFiles => {
                if let Some(p) = &self.project {
                    let root = p.read(cx).root.to_string_lossy().into_owned();
                    let files = crate::shell_store::get(cx).recent_files.get(&root).cloned().unwrap_or_default();
                    for (i, f) in files.iter().enumerate() {
                        if let Some((score, positions)) = shell_fuzzy::score(q, f) {
                            out.push(Entry { item: Item::File(f.clone()), icon: "file-text", label: f.clone().into(), positions, hint: None, keys: None, score: if q.is_empty() { 1000 - i as i64 } else { score } });
                        }
                    }
                }
            }
            PickerMode::Branches => self.branches(q, cx, &mut out, 0),
            PickerMode::Scratch => {
                let last = crate::shell_store::get(cx).scratch_ext.clone();
                for (i, (label, file, positions)) in crate::scratch::offers(q, &last).into_iter().enumerate() {
                    let hint = if label.ends_with(&file) { "scratch file".to_string() } else { format!(".{}", file.rsplit('.').next().unwrap_or_default()) };
                    out.push(Entry { item: Item::Scratch(file), icon: "file-pen", label: label.into(), positions, hint: Some(hint.into()), keys: None, score: -(i as i64) });
                }
            }
            PickerMode::Find => out = self.find(q, cx),
        }
        out.sort_by(|a, b| b.score.cmp(&a.score));
        out.truncate(MAX);
        self.entries = out;
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.entries.get(self.selected) else {
            cx.emit(PickerEvent::Dismiss);
            return;
        };
        let item = e.item.clone();
        let project = self.project.clone();
        match item {
            Item::Repo(path) => cx.emit(PickerEvent::OpenRepo(path)),
            Item::Action(id) => {
                cx.emit(PickerEvent::Dismiss);
                let action: Box<dyn Action> = match id {
                    "clone" => Box::new(CloneRepository),
                    "init" => Box::new(InitRepository),
                    _ => Box::new(OpenRepository),
                };
                window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
            }
            Item::File(path) => {
                cx.emit(PickerEvent::Dismiss);
                if let Some(p) = project {
                    p.update(cx, |p, cx| p.open(CenterItem::WorkFile { path, diff: false, staged: false, line: None, keep: true }, cx));
                }
            }
            Item::Checkout(name) => {
                cx.emit(PickerEvent::Dismiss);
                if let Some(p) = project {
                    ops::checkout(&p, name, cx);
                }
            }
            Item::Scratch(name) => {
                cx.emit(PickerEvent::Dismiss);
                if let Some(p) = project {
                    crate::scratch::create(p, name, cx);
                }
            }
            Item::Setting(id) => {
                cx.emit(PickerEvent::Dismiss);
                crate::settings_view::open_at(id, window, cx);
            }
            Item::Run("theme") => {
                cx.emit(PickerEvent::Dismiss);
                let dark = crate::theme::wants_dark(cx);
                let next = if dark { "light" } else { "dark" };
                let _ = state::update_config(cx, |c| c.global.ui_theme = next.to_string());
            }
            Item::Run(id) => {
                cx.emit(PickerEvent::Dismiss);
                let action: Box<dyn Action> = match id {
                    "settings" => Box::new(OpenSettings),
                    "fetch" => Box::new(Fetch),
                    "pull" => Box::new(Pull),
                    "push" => Box::new(Push),
                    "branch" => Box::new(NewBranch),
                    "checkout" => Box::new(CheckoutBranch),
                    "stash" => Box::new(StashAll),
                    "search" => Box::new(SearchText),
                    "file" => Box::new(SearchFiles),
                    "scratch" => Box::new(NewScratch),
                    "open" => Box::new(OpenRepository),
                    "clone" => Box::new(CloneRepository),
                    _ => Box::new(ToggleActivityLog),
                };
                window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
            }
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            return;
        }
        let len = self.entries.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }
}

impl Focusable for Picker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for Picker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        // ⌘K is smaller and quieter than the other pickers: no title, no key legend.
        let find = self.mode == PickerMode::Find;
        let row_h = if find { 32. } else { 34. };
        let rows: Vec<AnyElement> = self
            .entries
            .iter()
            .enumerate()
            .map(|(ix, e)| {
                let selected = ix == self.selected;
                h_flex()
                    .id(ix)
                    .h(u(row_h))
                    .flex_none()
                    .px(u(12.))
                    .gap(u(10.))
                    .rounded(px(4.))
                    .text_size(u(14.))
                    .when(selected, |el| el.bg(c.selected))
                    .when(!selected, |el| el.hover(|s| s.bg(c.hover)))
                    .child(Icon::new(Lucide(e.icon)).size(u(15.)).text_color(c.muted))
                    .child(div().flex_none().max_w(u(380.)).truncate().text_color(c.text).child(shell_fuzzy::highlighted(e.label.clone(), &e.positions, c.match_fg)))
                    .child(div().flex_1().min_w_0().truncate().text_size(u(13.)).text_color(c.placeholder).children(e.hint.clone()))
                    .when_some(e.keys.clone(), |el, k| el.child(div().flex_none().text_size(u(12.5)).text_color(c.placeholder).child(k)))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        this.selected = ix;
                        this.confirm(ev.modifiers().platform, window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty();
        let title = match self.mode {
            PickerMode::Projects => Some("Repositories"),
            PickerMode::RecentFiles => Some("Recent files"),
            PickerMode::Branches => Some("Check out"),
            PickerMode::Scratch => Some("New scratch file"),
            PickerMode::Find => None,
        };
        v_flex()
            // Clicks stop here, not in the editor under it.
            .occlude()
            .w(u(if find { 560. } else { 680. }))
            // ⌘K: the input and ten rows.
            .max_h(u(if find { 44. + 10. * row_h + 13. } else { 520. }))
            .bg(c.popover)
            .border_1()
            .border_color(c.border)
            .rounded(px(8.))
            .shadow_lg()
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_selection(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.move_selection(1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|_, _: &Escape, _, cx| cx.emit(PickerEvent::Dismiss)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PickerEvent::Dismiss)))
            .child(
                h_flex()
                    .flex_none()
                    .h(u(if find { 44. } else { 48. }))
                    .px(u(14.))
                    .gap(u(8.))
                    .border_b_1()
                    .border_color(c.border)
                    .child(Icon::new(IconName::Search).size(u(16.)).text_color(c.placeholder))
                    .when_some(title, |el, t| el.child(div().text_size(u(13.)).text_color(c.muted).child(t)))
                    .child(div().flex_1().child(Input::new(&self.input).when(!find, |i| i.large()).h(u(32.)).appearance(false))),
            )
            .child(
                v_flex()
                    .id("picker-results")
                    .flex_shrink(1.)
                    .min_h_0()
                    .p(u(6.))
                    .relative()
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .children(rows)
                    .when(empty, |el| el.child(div().px(u(12.)).py(u(10.)).text_size(u(14.)).text_color(c.placeholder).child("No matches")))
                    .vertical_scrollbar(&self.scroll),
            )
            .when(!find, |el| el.child(
                h_flex()
                    .flex_none()
                    .h(u(34.))
                    .px(u(14.))
                    .gap(u(14.))
                    .border_t_1()
                    .border_color(c.border)
                    .text_size(u(12.5))
                    .text_color(c.placeholder)
                    .child(h_flex().gap(u(4.)).child(keycap("↵", cx)).child("open"))
                    .child(h_flex().gap(u(4.)).child(keycap("↑↓", cx)).child("move"))
                    .child(h_flex().gap(u(4.)).child(keycap("esc", cx)).child("close")),
            ))
    }
}
