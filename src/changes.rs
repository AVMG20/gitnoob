//! Working changes: the right panel when the working tree is selected. Unstaged (conflicts first)
//! and staged lists with stage / unstage / discard per file and folder, drag between them, and
//! the commit box: ticket prefix, amend, AI message, commit guard, hook failures, commit & push,
//! stash. OWNER: work agent.
use crate::changes_list::{self, Entry, Row};
use crate::diff_style::{code_font, icon, work};
use crate::project::{Project, ProjectEvent};
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gitnoob_core::guard::Finding;
use gitnoob_core::refs::WorkingStatus;
use gitnoob_core::work::HookStop;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Disableable as _, IconName, Sizable as _, h_flex, tooltip::Tooltip, v_flex};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use crate::actions::{CommitAndPush, GenerateCommitMessage, StageAll, ToggleAmend, UnstageAll};

actions!(changes, [Commit]);

/// ⌘↵ is fixed; the other commit-box keys are the app's rebindable shortcuts (`shortcuts.rs`),
/// handled here when the panel has focus and routed here by the window otherwise.
fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([KeyBinding::new("cmd-enter", Commit, Some("WorkingChanges"))]);
    });
}

/// A changed file being dragged between the unstaged and staged lists.
#[derive(Clone, Debug)]
pub struct DragFile {
    pub paths: Vec<String>,
    pub staged: bool,
}

struct DragFileView(SharedString);
impl Render for DragFileView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        h_flex().gap(u(6.)).px(u(10.)).h(u(28.)).rounded(px(6.)).bg(c.popover).border_1().border_color(c.border).shadow_md().text_size(u(13.)).text_color(c.text).child(icon("file").size(u(14.)).text_color(c.muted)).child(self.0.clone())
    }
}

/// Drafts by repository and branch; written to `ui-state.json` shortly after typing stops and
/// on quit, so they survive a restart.
struct Drafts(HashMap<String, String>);
impl Global for Drafts {}

/// Writes every draft of the session to `ui-state.json` (quit).
pub fn persist_drafts(cx: &mut App) {
    let Some(d) = cx.try_global::<Drafts>() else { return };
    let all: Vec<(String, String)> = d.0.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (k, v) in all {
        if crate::shell_store::draft(cx, &k).unwrap_or_default() != v {
            crate::shell_store::set_draft(cx, &k, &v);
        }
    }
}

/// What stopped the last commit attempt.
enum Stop {
    Findings { list: Vec<Finding>, swept: Vec<String>, push: bool },
    Hook { stop: HookStop, output: String, push: bool },
}

/// What a right-click in the lists was on.
#[derive(Clone)]
struct MenuTarget {
    paths: Vec<String>,
    staged: bool,
    /// The folder, for a click on a folder row (`paths` is what changed in it).
    folder: Option<String>,
}

/// One list worked out into rows, kept until the status or the way it is shown changes: the panel
/// draws again for every letter typed in the commit box.
struct ListRows {
    status: Arc<WorkingStatus>,
    tree: bool,
    folds: usize,
    entries: Rc<Vec<Entry>>,
    rows: Rc<Vec<Row>>,
}

pub struct WorkingChanges {
    project: Entity<Project>,
    /// Scroll positions of the unstaged and staged lists (for their scrollbars).
    list_scroll: [UniformListScrollHandle; 2],
    list_rows: [Option<ListRows>; 2],
    /// Counts the folds and unfolds, for `list_rows`.
    folds: usize,
    /// The highlight moved to another file: its row scrolls into view on the next draw.
    follow: bool,
    /// Set by the shell while the activity log takes room under the panel.
    pub short_panel: bool,
    focus: FocusHandle,
    message: Entity<TextareaState>,
    amend: bool,
    /// What was typed before amend filled the box in.
    before_amend: Option<String>,
    amend_pushed: bool,
    draft_key: String,
    prefix: Option<String>,
    ai_configured: bool,
    generating: bool,
    /// The text before the model wrote, while the box still holds exactly what it wrote.
    generated: Option<(String, String)>,
    committing: bool,
    stop: Option<Stop>,
    collapsed: HashSet<String>,
    selected: Option<(String, bool)>,
    menu_target: Option<MenuTarget>,
    /// Which list the last right-click was in (the menu of its empty space).
    menu_list_staged: bool,
    suppress: bool,
    /// A commit just went in: re-prefill on the next draw, then push when asked.
    after_commit: Option<bool>,
    /// The pending write of the draft (replaced, and so cancelled, by the next keystroke).
    _save_draft: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

/// The ticket the branch is named after: `ABC-123` on `feature/ABC-123-thing`.
pub fn ticket_of(branch: &str) -> Option<String> {
    let b = branch.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let boundary = i == 0 || matches!(b[i - 1], b'/' | b'_' | b'-');
        if boundary && b[i].is_ascii_uppercase() {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_uppercase() || b[j].is_ascii_digit()) && j - i < 10 {
                j += 1;
            }
            if j - i >= 2 && j < b.len() && b[j] == b'-' {
                let mut k = j + 1;
                while k < b.len() && b[k].is_ascii_digit() {
                    k += 1;
                }
                if k > j + 1 && (k == b.len() || matches!(b[k], b'/' | b'_' | b'.' | b'-')) {
                    return Some(branch[i..k].to_string());
                }
            }
        }
        i += 1;
    }
    None
}

/// Subject + one blank line + body, trimmed.
pub fn compose(text: &str) -> String {
    let mut lines = text.lines();
    let subject = lines.next().unwrap_or("").trim().to_string();
    let body: Vec<&str> = lines.skip_while(|l| l.trim().is_empty()).collect();
    let body = body.join("\n").trim_end().to_string();
    if body.is_empty() { subject } else { format!("{subject}\n\n{body}") }
}

impl WorkingChanges {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        if !cx.has_global::<Drafts>() {
            cx.set_global(Drafts(HashMap::new()));
        }
        let message = cx.new(|cx| TextareaState::new(window, cx).placeholder("Summary on the first line, why it changed below"));
        let subs = vec![
            cx.observe_in(&project, window, |this, _, window, cx| {
                this.sync_draft(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&message, window, |this, msg, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    if this.suppress {
                        return;
                    }
                    let text = msg.read(cx).value().to_string();
                    if this.generated.as_ref().is_some_and(|(_, g)| *g != text) {
                        this.generated = None;
                    }
                    if !this.amend {
                        let key = this.draft_key.clone();
                        cx.global_mut::<Drafts>().0.insert(key.clone(), text.clone());
                        this._save_draft = Some(cx.spawn(async move |_, cx| {
                            cx.background_executor().timer(std::time::Duration::from_millis(1000)).await;
                            cx.update(|cx| crate::shell_store::set_draft(cx, &key, &text));
                        }));
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { secondary: true, shift } => this.commit(*shift, window, cx),
                _ => {}
            }),
            cx.subscribe(&project, |this, _, ev: &ProjectEvent, cx| match ev {
                ProjectEvent::Refreshed(r) if r.info => this.check_ai(cx),
                // The highlight follows the open diff, however it was opened (a click here, ↑ ↓ or
                // ⌘⌥↑ ↓ from the file tab).
                ProjectEvent::Open(CenterItem::WorkFile { path, diff: true, staged, .. }) => {
                    this.select(path, *staged);
                    cx.notify();
                }
                ProjectEvent::Open(CenterItem::Conflict { path }) => {
                    this.select(path, false);
                    cx.notify();
                }
                _ => {}
            }),
        ];
        let mut this = Self {
            project,
            focus: cx.focus_handle(),
            message,
            amend: false,
            before_amend: None,
            amend_pushed: false,
            draft_key: String::new(),
            prefix: None,
            ai_configured: false,
            generating: false,
            generated: None,
            committing: false,
            stop: None,
            collapsed: HashSet::new(),
            list_scroll: [UniformListScrollHandle::new(), UniformListScrollHandle::new()],
            list_rows: [None, None],
            folds: 0,
            follow: false,
            short_panel: false,
            selected: None,
            menu_target: None,
            menu_list_staged: false,
            suppress: false,
            after_commit: None,
            _save_draft: None,
            _subs: subs,
        };
        this.sync_draft(window, cx);
        this.check_ai(cx);
        this
    }

    fn select(&mut self, path: &str, staged: bool) {
        let now = (path.to_string(), staged);
        if self.selected.as_ref() != Some(&now) {
            self.selected = Some(now);
            self.follow = true;
        }
    }

    /// The commit message box (⇧⌘M focuses it).
    pub fn message(&self) -> Entity<TextareaState> {
        self.message.clone()
    }

    fn check_ai(&mut self, cx: &mut Context<Self>) {
        let task = crate::state::run(cx, |s| gitnoob_core::ai::status(s).configured);
        cx.spawn(async move |this, cx| {
            let on = task.await;
            this.update(cx, |this, cx| {
                this.ai_configured = on;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn head(&self, cx: &App) -> Option<String> {
        self.project.read(cx).info.as_ref().filter(|i| !i.detached).map(|i| i.head.clone())
    }

    fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.suppress = true;
        self.message.update(cx, |s, cx| s.set_value(text.to_string(), window, cx));
        self.suppress = false;
    }

    fn text(&self, cx: &App) -> String {
        self.message.read(cx).value().to_string()
    }

    /// The repository or branch changed: swap drafts, prefill the ticket.
    fn sync_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.project.read(cx).root.to_string_lossy().into_owned();
        let head = self.head(cx);
        let key = format!("{root}\0{}", head.clone().unwrap_or_default());
        if key == self.draft_key {
            return;
        }
        self.draft_key = key.clone();
        self.stop = None;
        self.generated = None;
        self.amend = false;
        self.before_amend = None;
        self.prefix = if crate::state::config(cx).global.commit.ticket_prefix { head.as_deref().and_then(ticket_of).map(|t| format!("{t}: ")) } else { None };
        let draft = cx.global::<Drafts>().0.get(&key).cloned().or_else(|| crate::shell_store::draft(cx, &key)).filter(|d| !d.trim().is_empty());
        let text = draft.or_else(|| self.prefix.clone()).unwrap_or_default();
        self.set_text(&text, window, cx);
    }

    fn subject_blank(&self, cx: &App) -> bool {
        let text = self.text(cx);
        let subject = text.lines().next().unwrap_or("").trim();
        subject.is_empty() || self.prefix.as_deref().is_some_and(|p| subject == p.trim())
    }

    pub fn toggle_amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The shortcut reaches here while the box is greyed out too.
        if self.committing {
            return;
        }
        if self.amend {
            self.amend = false;
            let back = self.before_amend.take().unwrap_or_default();
            let back = if back.trim().is_empty() { self.prefix.clone().unwrap_or_default() } else { back };
            self.set_text(&back, window, cx);
            cx.notify();
            return;
        }
        self.before_amend = Some(self.text(cx));
        self.amend = true;
        let task = self.project.read(cx).call(cx, gitnoob_core::work::amend_draft);
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| {
                // Turned off again before the last commit's message arrived.
                if !this.amend {
                    return;
                }
                match r {
                    Ok(d) => {
                        this.amend_pushed = d.is_pushed;
                        let text = if d.body.trim().is_empty() { d.summary } else { format!("{}\n\n{}", d.summary, d.body) };
                        this.set_text(&text, window, cx);
                    }
                    Err(e) => {
                        this.amend = false;
                        this.project.update(cx, |p, cx| p.notify(crate::views::Notice::error("Nothing to amend", e), cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generating || !self.ai_configured {
            return;
        }
        let staged = self.project.read(cx).status.as_ref().is_some_and(|s| !s.staged.is_empty());
        if !staged && !self.amend {
            return;
        }
        let draft = self.text(cx);
        let draft_arg = (!self.subject_blank(cx)).then(|| draft.clone());
        let amend = self.amend;
        let key = self.draft_key.clone();
        self.generating = true;
        cx.notify();
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::rt::block_on(gitnoob_core::ai::commit_message(s, amend, draft_arg)));
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| {
                this.generating = false;
                match r {
                    Ok(m) => {
                        if this.draft_key != key || this.text(cx) != draft {
                            this.project.update(cx, |p, cx| p.notify(crate::views::Notice::info("The message arrived after you moved on, so it was dropped"), cx));
                        } else {
                            let text = if m.body.trim().is_empty() { m.summary } else { format!("{}\n\n{}", m.summary.trim(), m.body.trim()) };
                            this.generated = Some((draft.clone(), text.clone()));
                            this.set_text(&text, window, cx);
                            if !this.amend {
                                cx.global_mut::<Drafts>().0.insert(key.clone(), text);
                            }
                            this.project.update(cx, |p, cx| p.notify(crate::views::Notice::info("Commit message written by the model — read it before committing"), cx));
                        }
                    }
                    Err(e) => this.project.update(cx, |p, cx| p.notify(crate::views::Notice::error("Could not write a message", e), cx)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The commit flow: stage everything first when nothing is staged, the guard, then commit.
    pub fn commit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.committing || !self.can_commit(cx) {
            return;
        }
        let status = self.project.read(cx).status.clone();
        let staged_none = status.as_ref().is_none_or(|s| s.staged.is_empty());
        let stage_first = staged_none && !self.amend;
        let swept: Vec<String> = if stage_first { status.as_ref().map(|s| s.unstaged.iter().map(|e| e.path.clone()).collect()).unwrap_or_default() } else { Vec::new() };
        let cfg = crate::state::config(cx).global.commit.clone();
        self.committing = true;
        self.stop = None;
        cx.notify();
        let task = self.project.read(cx).call(cx, move |s| {
            if stage_first {
                gitnoob_core::work::stage_all_expecting(s, Some(false))?;
            }
            if cfg.guard { gitnoob_core::guard::scan(s, cfg.guard_debug) } else { Ok(Vec::new()) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| match r {
                Ok(findings) if !findings.is_empty() => {
                    this.committing = false;
                    this.stop = Some(Stop::Findings { list: findings, swept, push });
                    this.project.update(cx, |p, cx| p.refresh(crate::project::Refresh::STATUS, cx));
                    cx.notify();
                }
                Ok(_) => this.attempt(push, false, window, cx),
                Err(e) => {
                    this.committing = false;
                    this.project.update(cx, |p, cx| p.notify(crate::views::Notice::error("Commit failed", e), cx));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn attempt(&mut self, push: bool, no_verify: bool, _window: &mut Window, cx: &mut Context<Self>) {
        let message = compose(&self.text(cx));
        let amend = self.amend;
        self.committing = true;
        self.stop = None;
        let weak = cx.entity().downgrade();
        self.project.update(cx, |p, cx| {
            p.op_commit(
                if amend { "Amending…" } else { "Committing…" },
                move |s| gitnoob_core::work::commit_attempt(s, &message, amend, no_verify),
                move |p, r, cx| {
                    let ok = matches!(&r, Ok(a) if a.ok);
                    if ok {
                        cx.emit(ProjectEvent::Open(CenterItem::Graph));
                        p.select_commit(None, cx);
                    }
                    weak.update(cx, |this, cx| {
                        this.committing = false;
                        match r {
                            Ok(a) if a.ok => {
                                let key = this.draft_key.clone();
                                cx.global_mut::<Drafts>().0.remove(&key);
                                this._save_draft = None;
                                crate::shell_store::set_draft(cx, &key, "");
                                this.amend = false;
                                this.before_amend = None;
                                this.generated = None;
                                this.draft_key.clear();
                                this.after_commit = Some(push);
                            }
                            Ok(a) => match a.hook {
                                Some(stop) => this.stop = Some(Stop::Hook { stop, output: a.output, push }),
                                None => this.project.update(cx, |p, cx| p.notify(crate::views::Notice::error("Commit failed", a.output.trim().to_string()), cx)),
                            },
                            Err(_) => {}
                        }
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            )
        });
        cx.notify();
    }

    fn can_commit(&self, cx: &App) -> bool {
        let Some(s) = self.project.read(cx).status.clone() else { return false };
        let something = !s.staged.is_empty() || self.amend || !s.unstaged.is_empty();
        something && s.conflicted.is_empty() && !self.subject_blank(cx)
    }

    fn stash(&mut self, cx: &mut Context<Self>) {
        let name = if self.subject_blank(cx) { None } else { Some(self.text(cx).lines().next().unwrap_or("").trim().to_string()) };
        crate::ops::stash_push(&self.project, name, cx);
    }

    fn stage_paths(&self, paths: Vec<String>, cx: &mut App) {
        self.project.update(cx, |p, cx| p.op_index("Staging…", move |s| gitnoob_core::work::stage(s, &paths), |_, _, _| {}, cx));
    }

    fn unstage_paths(&self, paths: Vec<String>, cx: &mut App) {
        self.project.update(cx, |p, cx| p.op_index("Unstaging…", move |s| gitnoob_core::work::unstage(s, &paths), |_, _, _| {}, cx));
    }

    pub fn stage_all(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.project.read(cx).status.clone() else { return };
        if s.unstaged.is_empty() {
            return;
        }
        if s.conflicted.is_empty() {
            self.project.update(cx, |p, cx| p.op_index("Staging…", |s| gitnoob_core::work::stage_all(s), |_, _, _| {}, cx));
        } else {
            let paths: Vec<String> = s.unstaged.iter().filter(|e| !s.conflicted.contains(&e.path)).map(|e| e.path.clone()).collect();
            self.stage_paths(paths, cx);
        }
    }

    pub fn unstage_all(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.project.read(cx).status.clone() else { return };
        let paths: Vec<String> = s.staged.iter().map(|e| e.path.clone()).collect();
        if !paths.is_empty() {
            self.unstage_paths(paths, cx);
        }
    }

    fn open_file(&mut self, path: &str, staged: bool, keep: bool, conflicted: bool, cx: &mut Context<Self>) {
        self.select(path, staged);
        let item = if conflicted { CenterItem::Conflict { path: path.to_string() } } else { CenterItem::WorkFile { path: path.to_string(), diff: true, staged, line: None, keep } };
        self.project.update(cx, |p, cx| p.open(item, cx));
        cx.notify();
    }

    // --- rendering --------------------------------------------------------------------------

    fn section_header(&self, title: &'static str, count: usize, adds: usize, dels: usize, staged: bool, conflicts: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let tree = changes_list::tree_mode();
        h_flex()
            .h(u(36.))
            .flex_none()
            .px(u(12.))
            .gap(u(6.))
            .child(div().text_size(u(12.5)).font_weight(FontWeight::MEDIUM).text_color(c.muted).child(title))
            .child(div().px(u(6.)).h(u(18.)).flex().items_center().rounded(px(9.)).bg(c.elevated).text_size(u(11.)).text_color(c.muted).child(count.to_string()))
            .when(adds > 0, |d| d.child(div().text_size(u(11.5)).text_color(w.added).child(format!("+{adds}"))))
            .when(dels > 0, |d| d.child(div().text_size(u(11.5)).text_color(w.removed).child(format!("−{dels}"))))
            .when(conflicts > 0, |d| {
                d.child(
                    h_flex()
                        .id("conflict-chip")
                        .gap(u(3.))
                        .px(u(6.))
                        .h(u(18.))
                        .rounded(px(9.))
                        .bg(crate::graph_util::with_alpha(w.warning, 0.15))
                        .text_size(u(11.))
                        .text_color(w.warning)
                        .cursor_pointer()
                        .child(icon("triangle-alert").size(u(11.)))
                        .child(conflicts.to_string())
                        .tooltip(|window, cx| Tooltip::new("Resolve the first conflict").build(window, cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let first = this.project.read(cx).status.as_ref().and_then(|s| s.conflicted.first().cloned());
                            if let Some(p) = first {
                                this.project.update(cx, |pr, cx| pr.open(CenterItem::Conflict { path: p }, cx));
                            }
                        })),
                )
            })
            .child(div().flex_1())
            .when(!staged, |d| {
                d.child(
                    crate::shell_widgets::icon_button("tree-mode", icon(if tree { "list-tree" } else { "list" }))
                        .tooltip(if tree { "Show as a list" } else { "Show as a tree" })
                        .on_click(cx.listener(|_, _, _, cx| {
                            changes_list::toggle_tree_mode(cx);
                            cx.notify();
                        })),
                )
            })
            .child(if staged {
                Button::new("unstage-all").label("Unstage all").ghost().xsmall().disabled(count == 0).tooltip("Unstage everything (⌘⇧U)").on_click(cx.listener(|this, _, _, cx| this.unstage_all(cx)))
            } else {
                Button::new("stage-all").label("Stage all").ghost().xsmall().disabled(count == conflicts).tooltip("Stage everything except conflicts (⌘⇧A)").on_click(cx.listener(|this, _, _, cx| this.stage_all(cx)))
            })
    }

    /// The rows of one list, worked out again only when what they show changed.
    fn rows_of(&mut self, staged: bool, status: &Arc<WorkingStatus>) -> (Rc<Vec<Entry>>, Rc<Vec<Row>>) {
        let tree = changes_list::tree_mode();
        let kept = &self.list_rows[usize::from(staged)];
        if let Some(k) = kept.as_ref().filter(|k| Arc::ptr_eq(&k.status, status) && k.tree == tree && k.folds == self.folds) {
            return (k.entries.clone(), k.rows.clone());
        }
        let mut entries: Vec<Entry> = Vec::new();
        let conflicted: HashSet<&String> = status.conflicted.iter().collect();
        if !staged {
            for p in &status.conflicted {
                entries.push(Entry { path: p.clone(), from: None, kind: "conflicted".into(), additions: 0, deletions: 0 });
            }
        }
        let src = if staged { &status.staged } else { &status.unstaged };
        for e in src.iter().filter(|e| staged || !conflicted.contains(&e.path)) {
            entries.push(Entry { path: e.path.clone(), from: e.from.clone(), kind: e.kind.clone(), additions: e.additions, deletions: e.deletions });
        }
        let rows = Rc::new(changes_list::rows(&entries, tree, &self.collapsed));
        let entries = Rc::new(entries);
        self.list_rows[usize::from(staged)] = Some(ListRows { status: status.clone(), tree, folds: self.folds, entries: entries.clone(), rows: rows.clone() });
        (entries, rows)
    }

    fn render_list(&mut self, staged: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let Some(status) = self.project.read(cx).status.clone() else { return div().flex_1().into_any_element() };
        let (entries, rows) = self.rows_of(staged, &status);
        let empty = entries.is_empty();
        let weak = cx.entity().downgrade();
        let scroll = self.list_scroll[usize::from(staged)].clone();
        if self.follow && self.selected.as_ref().is_some_and(|(_, s)| *s == staged) {
            self.follow = false;
            let path = self.selected.as_ref().map(|(p, _)| p.as_str()).unwrap_or_default();
            if let Some(ix) = rows.iter().position(|r| matches!(r, Row::File { entry, .. } if entries[*entry].path == path)) {
                scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            }
        }
        // Only the rows in view are built: a checkout of dependencies or a missing .gitignore
        // puts thousands of files in here.
        let list = uniform_list(
            if staged { "staged-rows" } else { "unstaged-rows" },
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| range.filter_map(|ix| rows.get(ix).map(|row| this.render_row(ix, row, &entries, staged, cx))).collect::<Vec<_>>()),
        )
        .track_scroll(&scroll)
        .size_full();
        let accent = c.accent;
        div()
            .id(if staged { "staged-list" } else { "unstaged-list" })
            .flex_1()
            .min_h(u(34.))
            .w_full()
            .relative()
            // Before the rows set their own target: a right-click on empty space means the list.
            .capture_any_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, _, _| {
                if ev.button == MouseButton::Right {
                    this.menu_target = None;
                    this.menu_list_staged = staged;
                }
            }))
            .drag_over::<DragFile>(move |s, d, _, _| if d.staged != staged { s.bg(crate::graph_util::with_alpha(accent, 0.08)) } else { s })
            .on_drop(cx.listener(move |this, d: &DragFile, _, cx| {
                if d.staged == staged {
                    return;
                }
                if staged {
                    this.stage_paths(d.paths.clone(), cx);
                } else {
                    this.unstage_paths(d.paths.clone(), cx);
                }
            }))
            .map(|d| {
                if empty {
                    d.child(div().px(u(14.)).py(u(8.)).text_size(u(12.5)).text_color(c.placeholder).child(if staged { "Nothing staged" } else { "No changes" }))
                } else {
                    d.child(list)
                }
            })
            .vertical_scrollbar(&scroll)
            .context_menu(move |menu, window, cx| file_menu(weak.clone(), menu, window, cx))
            .into_any_element()
    }

    fn render_row(&self, ix: usize, row: &Row, entries: &[Entry], staged: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let tree = changes_list::tree_mode();
        match row {
            Row::Folder { path, name, depth, files, collapsed } => {
                let folder = path.clone();
                let inside = format!("{path}/");
                let paths: Vec<String> = entries.iter().filter(|e| e.path.starts_with(&inside)).map(|e| e.path.clone()).collect();
                let target = MenuTarget { paths: paths.clone(), staged, folder: Some(path.clone()) };
                div()
                    .id(("folder", ix))
                    .w_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hover))
                    .child(changes_list::folder_row_content(name, *depth, *files, *collapsed, cx))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, _| this.menu_target = Some(target.clone())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&folder) {
                            this.collapsed.insert(folder.clone());
                        }
                        this.folds += 1;
                        cx.notify();
                    }))
                    .on_drag(DragFile { paths, staged }, |d, _, _, cx| cx.new(|_| DragFileView(format!("{} files", d.paths.len()).into())))
                    .into_any_element()
            }
            Row::File { entry, depth } => {
                let e = entries[*entry].clone();
                let is_conflict = e.kind == "conflicted";
                let selected = self.selected.as_ref().is_some_and(|(p, s)| *p == e.path && *s == staged);
                let (p1, p2, p3) = (e.path.clone(), e.path.clone(), e.path.clone());
                let action = if is_conflict { "Resolve" } else if staged { "Unstage" } else { "Stage" };
                div()
                    .id(("file", ix))
                    .group("file-row")
                    .relative()
                    .cursor_pointer()
                    .when(!selected, |d| d.hover(|s| s.bg(c.hover)))
                    .child(changes_list::file_row_content(&e, *depth, tree, is_conflict, selected, cx))
                    // Stage / Unstage / Resolve, a labelled button over the counts on hover;
                    // it masks the end of a long name with the row's own colour.
                    .child(
                        div().absolute().right_0().top_0().bottom_0().pl(u(6.)).pr(u(8.)).flex().items_center().bg(if selected { c.selected } else { c.hover }).invisible().group_hover("file-row", |s| s.visible()).child(
                            div()
                                .id(("act", ix))
                                .h(u(22.))
                                .px(u(8.))
                                .flex()
                                .items_center()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(c.border_strong)
                                .bg(c.bg)
                                .text_size(u(12.))
                                .text_color(c.text)
                                .hover(|s| s.bg(c.elevated))
                                .child(action)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if is_conflict {
                                        this.open_file(&p3, false, true, true, cx);
                                    } else if staged {
                                        this.unstage_paths(vec![p3.clone()], cx);
                                    } else {
                                        this.stage_paths(vec![p3.clone()], cx);
                                    }
                                })),
                        ),
                    )
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, _| this.menu_target = Some(MenuTarget { paths: vec![p1.clone()], staged, folder: None })))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| this.open_file(&p2, staged, ev.click_count() > 1, is_conflict, cx)))
                    .on_drag(DragFile { paths: vec![e.path.clone()], staged }, |d, _, _, cx| cx.new(|_| DragFileView(d.paths[0].rsplit('/').next().unwrap_or("").to_string().into())))
                    .into_any_element()
            }
        }
    }

    fn render_stop(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = ui(cx);
        let w = work(cx);
        let stop = self.stop.as_ref()?;
        let panel = v_flex().flex_none().mx(u(10.)).mb(u(8.)).p(u(10.)).gap(u(8.)).rounded(px(6.)).border_1().border_color(crate::graph_util::with_alpha(w.warning, 0.4)).bg(crate::graph_util::with_alpha(w.warning, 0.07)).text_size(u(12.5));
        Some(match stop {
            Stop::Findings { list, swept, push } => {
                let n = list.len();
                let swept = swept.clone();
                let push = *push;
                panel
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(w.warning).child(if n == 1 { "One thing in what is staged worth a second look".to_string() } else { format!("{n} things in what is staged worth a second look") }))
                    .child(div().id("findings").max_h(u(160.)).overflow_y_scroll().children(list.iter().map(|f| {
                        v_flex()
                            .py(u(3.))
                            .child(h_flex().gap(u(6.)).child(div().text_color(c.text).child(f.what.clone())).child(div().text_color(c.muted).child(match f.line {
                                Some(l) => format!("{}:{l}", f.path),
                                None => f.path.clone(),
                            })))
                            .when_some(f.excerpt.clone(), |d, e| d.child(div().font_family(code_font(cx)).text_size(u(11.5)).text_color(c.muted).truncate().child(e)))
                    })))
                    .child(
                        h_flex()
                            .gap(u(6.))
                            .child(Button::new("go-back").label("Go back").small().on_click(cx.listener(move |this, _, _, cx| {
                                if !swept.is_empty() {
                                    this.unstage_paths(swept.clone(), cx);
                                }
                                this.stop = None;
                                cx.notify();
                            })))
                            .child(Button::new("commit-anyway").label("Commit anyway").small().primary().on_click(cx.listener(move |this, _, window, cx| this.attempt(push, false, window, cx)))),
                    )
                    .into_any_element()
            }
            Stop::Hook { stop, output, push } => {
                let push = *push;
                let changed = stop.changed.clone();
                let hooks = stop.hooks.join(", ");
                panel
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(w.warning).child(format!("The {hooks} hook{} stopped the commit", if stop.hooks.len() == 1 { "" } else { "s" })))
                    .child(div().id("hook-out").max_h(u(140.)).overflow_y_scroll().p(u(6.)).rounded(px(4.)).bg(w.recessed).font_family(code_font(cx)).text_size(u(11.5)).text_color(c.muted).child(if output.trim().is_empty() { "It printed nothing.".to_string() } else { output.trim().to_string() }))
                    .when(!stop.changed.is_empty(), |d| d.child(div().text_color(c.muted).child(format!("It rewrote {}.", stop.changed.join(", ")))))
                    .when(!stop.mixed.is_empty(), |d| d.child(div().text_color(c.muted).child(format!("It also rewrote {}, which has unstaged edits of your own — stage that one by hand.", stop.mixed.join(", ")))))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap(u(6.))
                            .when(!changed.is_empty(), |d| {
                                d.child(Button::new("stage-retry").label("Stage the hook's changes and retry").small().primary().on_click(cx.listener(move |this, _, window, cx| {
                                    let paths = changed.clone();
                                    if this.committing {
                                        return;
                                    }
                                    this.committing = true;
                                    cx.notify();
                                    let task = this.project.read(cx).call(cx, move |s| gitnoob_core::work::stage(s, &paths));
                                    cx.spawn_in(window, async move |this, cx| {
                                        let staged = task.await;
                                        this.update_in(cx, |this, window, cx| match staged {
                                            Ok(_) => this.attempt(push, false, window, cx),
                                            // Committing now would leave the hook's changes out.
                                            Err(e) => {
                                                this.committing = false;
                                                this.project.update(cx, |p, cx| p.notify(crate::views::Notice::error("Staging failed", e), cx));
                                                cx.notify();
                                            }
                                        })
                                        .ok();
                                    })
                                    .detach();
                                })))
                            })
                            .child(Button::new("retry").label("Retry").small().on_click(cx.listener(move |this, _, window, cx| this.attempt(push, false, window, cx))))
                            .child(Button::new("no-verify").label("Commit without hooks").small().on_click(cx.listener(move |this, _, window, cx| this.attempt(push, true, window, cx))))
                            .child(Button::new("dismiss").label("Dismiss").ghost().small().on_click(cx.listener(|this, _, _, cx| {
                                this.stop = None;
                                cx.notify();
                            }))),
                    )
                    .into_any_element()
            }
        })
    }

    fn render_commit_box(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let status = self.project.read(cx).status.clone();
        let (staged, unstaged, conflicts) = status.as_ref().map(|s| (s.staged.len(), s.unstaged.len(), s.conflicted.len())).unwrap_or((0, 0, 0));
        let text = self.text(cx);
        let subject_len = text.lines().next().unwrap_or("").trim().chars().count();
        let head = self.head(cx);
        let on_trunk = head.as_deref().is_some_and(|h| matches!(h, "main" | "master"));
        let can = self.can_commit(cx);
        // Why the button is off, in its tooltip rather than as text under it.
        let blocked = if conflicts > 0 {
            "Resolve the conflicts first"
        } else if staged + unstaged == 0 && !self.amend {
            "Nothing to commit"
        } else {
            "Write a commit message first"
        };
        let commit_tip: SharedString = if can {
            match (on_trunk, head.as_deref()) {
                (true, Some(h)) if !self.amend => format!("Commit straight to {h} (⌘↵)").into(),
                _ => "Commit (⌘↵)".into(),
            }
        } else {
            blocked.into()
        };
        let label = if self.amend {
            if staged > 0 { format!("Amend commit with {staged} more") } else { "Amend commit".into() }
        } else if staged == 0 && unstaged > 0 {
            format!("Stage all {unstaged} and commit")
        } else {
            format!("Commit {staged} file{}", if staged == 1 { "" } else { "s" })
        };
        let ai_disabled = self.generating || (staged == 0 && !self.amend);
        v_flex()
            .flex_none()
            .p(u(10.))
            .gap(u(8.))
            .border_t_1()
            .border_color(c.border)
            .bg(c.sidebar)
            .child(
                h_flex()
                    .gap(u(8.))
                    .child(Checkbox::new("amend").label("Amend previous commit").checked(self.amend).disabled(self.committing).on_click(cx.listener(|this, _, window, cx| this.toggle_amend(window, cx))))
                    .child(div().flex_1())
                    .when(self.ai_configured, |d| {
                        d.when(self.generated.as_ref().is_some_and(|(_, g)| *g == text), |d| {
                            d.child(crate::shell_widgets::icon_button("ai-revert", icon("undo-2")).tooltip("Put back what you had typed").on_click(cx.listener(|this, _, window, cx| {
                                if let Some((before, _)) = this.generated.take() {
                                    this.set_text(&before, window, cx);
                                    cx.notify();
                                }
                            })))
                        })
                        .child(
                            Button::new("ai-generate")
                                .icon(icon("sparkles"))
                                .label(if self.generating { "Writing…" } else { "Write" })
                                .ghost()
                                .xsmall()
                                .disabled(ai_disabled)
                                .tooltip(if self.amend { "Write a message for the amended commit (⌘⇧K)" } else { "Write a message from the staged diff, finishing what is typed (⌘⇧K)" })
                                .on_click(cx.listener(|this, _, window, cx| this.generate(window, cx))),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(c.border)
                    .bg(w.recessed)
                    .child(Textarea::new(&self.message).appearance(false).h(u(if short { 64. } else { 96. })))
                    .when(subject_len > 0, |d| {
                        d.child(div().absolute().top(u(4.)).right(u(8.)).text_size(u(11.)).text_color(if subject_len > 72 { w.warning } else { c.placeholder }).when(subject_len > 72, |d| d.font_weight(FontWeight::BOLD)).child(subject_len.to_string()))
                    }),
            )
            .when(self.amend && self.amend_pushed, |d| d.child(div().text_size(u(12.)).text_color(w.warning).child("That commit is already on a remote — amending it will need a force push.")))
            .child(
                h_flex()
                    .gap(u(6.))
                    // Ready: the accent button. Blocked: a plain outlined one, so it never reads as a
                    // faded "maybe" (the tooltip says why).
                    .child(div().flex_1().child(
                        Button::new("commit")
                            .label(label)
                            .map(|b| if can { b.primary() } else { b.outline() })
                            .w_full()
                            .disabled(!can || self.committing)
                            .tooltip(commit_tip)
                            .on_click(cx.listener(|this, _, window, cx| this.commit(false, window, cx))),
                    ))
                    .child(Button::new("commit-push").icon(icon("arrow-up")).outline().disabled(!can || self.committing).tooltip("Commit and push (⌘⇧↵)").on_click(cx.listener(|this, _, window, cx| this.commit(true, window, cx))))
                    .child(Button::new("stash").label("Stash").outline().disabled(staged + unstaged == 0).tooltip("Stash everything, named after the subject").on_click(cx.listener(|this, _, _, cx| this.stash(cx)))),
            )
    }
}

fn file_menu(weak: WeakEntity<WorkingChanges>, menu: gpui_component::menu::PopupMenu, _window: &mut Window, cx: &mut Context<gpui_component::menu::PopupMenu>) -> gpui_component::menu::PopupMenu {
    use crate::shell_menu::item;
    let Some(this) = weak.upgrade() else { return menu };
    let project = this.read(cx).project.clone();
    let Some(status) = project.read(cx).status.clone() else { return menu };
    let mut menu = crate::shell_menu::menu(menu);
    // The empty space under the rows: the whole list.
    let Some(MenuTarget { paths, staged, folder: folder_path }) = this.read(cx).menu_target.clone() else {
        let w = weak.clone();
        let staged = this.read(cx).menu_list_staged;
        return if staged {
            menu.item(item("Unstage all").icon(icon("minus")).disabled(status.staged.is_empty()).on_click(move |_, _, cx| {
                w.update(cx, |this, cx| this.unstage_all(cx)).ok();
            }))
        } else {
            menu.item(item("Stage all").icon(icon("plus")).disabled(status.unstaged.is_empty()).on_click(move |_, _, cx| {
                w.update(cx, |this, cx| this.stage_all(cx)).ok();
            }))
        };
    };
    let conflicted: Vec<String> = paths.iter().filter(|p| status.conflicted.contains(p)).cloned().collect();
    let untracked: Vec<String> = if staged { Vec::new() } else { paths.iter().filter(|p| status.unstaged.iter().any(|e| &e.path == *p && e.kind == "untracked")).cloned().collect() };
    let tracked: Vec<String> = paths.iter().filter(|p| !conflicted.contains(p) && !untracked.contains(p)).cloned().collect();
    let folder = folder_path.is_some();
    // What the row is: the folder itself, not the first file in it.
    let first = folder_path.or_else(|| paths.first().cloned()).unwrap_or_default();
    let single = !folder && paths.len() == 1;
    let deleted = single && status.staged.iter().chain(status.unstaged.iter()).any(|e| e.path == first && e.kind == "deleted");

    // Stage, unstage, resolve.
    if single && conflicted.len() == 1 {
        let (p, pr) = (first.clone(), project.clone());
        menu = menu.item(item("Resolve…").icon(icon("git-merge")).on_click(move |_, _, cx| pr.update(cx, |pr, cx| pr.open(CenterItem::Conflict { path: p.clone() }, cx))));
    } else if staged {
        let (w, ps) = (weak.clone(), paths.clone());
        menu = menu.item(item(if folder { format!("Unstage {} files", paths.len()) } else { "Unstage".into() }).icon(icon("minus")).on_click(move |_, _, cx| {
            w.update(cx, |this, cx| this.unstage_paths(ps.clone(), cx)).ok();
        }));
    } else {
        let stageable: Vec<String> = tracked.iter().chain(untracked.iter()).cloned().collect();
        let (w, ps) = (weak.clone(), stageable.clone());
        menu = menu.item(item(if folder { format!("Stage {} files", stageable.len()) } else { "Stage".into() }).icon(icon("plus")).disabled(stageable.is_empty()).on_click(move |_, _, cx| {
            w.update(cx, |this, cx| this.stage_paths(ps.clone(), cx)).ok();
        }));
    }

    // Open, history, blame.
    if single {
        let (pr, p) = (project.clone(), first.clone());
        menu = menu.item(item("Open file").icon(icon("file-text")).disabled(deleted).on_click(move |_, _, cx| {
            let path = p.clone();
            pr.update(cx, |pr, cx| pr.open(CenterItem::WorkFile { path, diff: false, staged: false, line: None, keep: true }, cx))
        }));
        let is_new = !untracked.is_empty();
        let (pr, p) = (project.clone(), first.clone());
        menu = menu.separator().item(item("File history").icon(icon("history")).disabled(is_new).on_click(move |_, window, cx| crate::file_tree_history::open(pr.clone(), p.clone(), false, window, cx)));
        let (pr, p) = (project.clone(), first.clone());
        menu = menu.item(item("Blame").icon(icon("users")).disabled(is_new || deleted).on_click(move |_, _, cx| crate::file_tree_history::blame(&pr, p.clone(), cx)));
    }

    // Where it is.
    menu = menu.separator();
    if !staged {
        let pattern = gitnoob_core::refs::ignore_rule(&first, folder);
        let pr = project.clone();
        let label = if folder { format!("Ignore everything in {first}") } else { "Add to .gitignore".into() };
        menu = menu.item(item(label).icon(icon("eye-off")).disabled(!folder && untracked.is_empty()).on_click(move |_, _, cx| {
            let p = pattern.clone();
            pr.update(cx, |pr, cx| pr.op_index("Ignoring…", move |s| gitnoob_core::refs::add_to_gitignore(s, &p), |_, _, _| {}, cx));
        }));
    }
    let (pr, p1, p2, p3) = (project.clone(), first.clone(), first.clone(), first.clone());
    let pr2 = project.clone();
    menu = menu
        .item(item("Copy path").icon(IconName::Copy).on_click(move |_, _, cx| crate::graph_util::copy(p2.clone(), cx)))
        .item(item("Reveal in Files").icon(icon("folder-tree")).disabled(deleted).on_click(move |_, _, cx| {
            let p = p3.clone();
            pr2.update(cx, |_, cx| cx.emit(crate::project::ProjectEvent::RevealInFiles(p)));
        }))
        .item(item(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Reveal in file manager" }).icon(icon("folder-open")).disabled(deleted).on_click(move |_, _, cx| {
            let p = p1.clone();
            pr.read(cx).call(cx, move |s| gitnoob_core::work::reveal(s, &p)).detach();
        }));

    // Destructive, at the bottom.
    let mut danger = Vec::new();
    if !conflicted.is_empty() {
        let (pr, ps) = (project.clone(), conflicted.clone());
        let label = if conflicted.len() == 1 { "Throw this conflict away…".to_string() } else { format!("Throw {} conflicts away…", conflicted.len()) };
        danger.push(item(label).icon(icon("undo-2")).danger().on_click(move |_, window, cx| crate::conflict_dialogs::open_discard(pr.clone(), ps.clone(), window, cx)));
    }
    if !staged && !tracked.is_empty() {
        let (pr, ps) = (project.clone(), tracked.clone());
        let label = if folder { format!("Discard changes to {} files…", tracked.len()) } else { "Discard changes…".into() };
        danger.push(item(label).icon(icon("undo-2")).danger().on_click(move |_, window, cx| confirm_discard(&pr, ps.clone(), window, cx)));
    }
    if !untracked.is_empty() {
        let (pr, ps) = (project.clone(), untracked.clone());
        let label = if folder { format!("Delete {} new file{}…", untracked.len(), if untracked.len() == 1 { "" } else { "s" }) } else { "Delete file…".into() };
        danger.push(item(label).icon(IconName::Delete).danger().on_click(move |_, window, cx| confirm_delete(&pr, ps.clone(), window, cx)));
    }
    if !danger.is_empty() {
        menu = menu.separator();
        for d in danger {
            menu = menu.item(d);
        }
    }
    menu
}

impl Focusable for WorkingChanges {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for WorkingChanges {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        if let Some(push) = self.after_commit.take() {
            self.sync_draft(window, cx);
            if push {
                crate::ops::push_current(&self.project, window, cx);
            }
        }
        let status = self.project.read(cx).status.clone();
        let (us, ua, ud, ss, sa, sd, conflicts) = status
            .as_ref()
            .map(|s| {
                let conflicted: HashSet<&String> = s.conflicted.iter().collect();
                let u_: Vec<_> = s.unstaged.iter().filter(|e| !conflicted.contains(&e.path)).collect();
                (
                    u_.len() + s.conflicted.len(),
                    u_.iter().map(|e| e.additions).sum(),
                    u_.iter().map(|e| e.deletions).sum(),
                    s.staged.len(),
                    s.staged.iter().map(|e| e.additions).sum(),
                    s.staged.iter().map(|e| e.deletions).sum(),
                    s.conflicted.len(),
                )
            })
            .unwrap_or_default();
        v_flex()
            .id("working-changes")
            .key_context("WorkingChanges")
            .track_focus(&self.focus)
            .size_full()
            .bg(c.sidebar)
            .text_color(c.text)
            .on_action(cx.listener(|this, _: &Commit, window, cx| this.commit(false, window, cx)))
            .on_action(cx.listener(|this, _: &CommitAndPush, window, cx| this.commit(true, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleAmend, window, cx| this.toggle_amend(window, cx)))
            .on_action(cx.listener(|this, _: &GenerateCommitMessage, window, cx| this.generate(window, cx)))
            .on_action(cx.listener(|this, _: &StageAll, _, cx| this.stage_all(cx)))
            .on_action(cx.listener(|this, _: &UnstageAll, _, cx| this.unstage_all(cx)))
            .child(self.section_header("Unstaged", us, ua, ud, false, conflicts, cx))
            .child(self.render_list(false, cx))
            .child(div().h(px(1.)).flex_none().bg(c.border))
            .child(self.section_header("Staged", ss, sa, sd, true, 0, cx))
            .child(self.render_list(true, cx))
            .children(self.render_stop(cx))
            // A short panel (small window, activity log open) gets a smaller message box so
            // the commit button stays on screen.
            .child(self.render_commit_box(window.bounds().size.height < px(820.) || self.short_panel, cx))
    }
}

/// Asks, then discards the unstaged changes of `paths` (tracked files).
pub fn confirm_discard(project: &Entity<Project>, paths: Vec<String>, window: &mut Window, cx: &mut App) {
    if paths.is_empty() {
        return;
    }
    let what = if paths.len() == 1 { paths[0].clone() } else { format!("{} files", paths.len()) };
    let answer = window.prompt(
        PromptLevel::Warning,
        "Discard these changes?",
        Some(&format!("The unstaged changes to {what} go back to what is staged or committed. Anything staged stays staged.")),
        &["Discard", "Cancel"],
        cx,
    );
    let project = project.clone();
    cx.spawn(async move |cx| {
        if answer.await.ok() == Some(0) {
            cx.update(|cx| project.update(cx, |p, cx| p.op_index("Discarding…", move |s| gitnoob_core::work::discard(s, &paths), |_, _, _| {}, cx)));
        }
    })
    .detach();
}

/// Asks, then deletes untracked files.
pub fn confirm_delete(project: &Entity<Project>, paths: Vec<String>, window: &mut Window, cx: &mut App) {
    if paths.is_empty() {
        return;
    }
    let title = if paths.len() == 1 { "Delete this file?".to_string() } else { format!("Delete {} files?", paths.len()) };
    let mut list: Vec<String> = paths.iter().take(8).cloned().collect();
    if paths.len() > 8 {
        list.push(format!("…and {} more", paths.len() - 8));
    }
    let detail = list.join("\n");
    let yes = if paths.len() == 1 { "Delete the file".to_string() } else { format!("Delete {} files", paths.len()) };
    let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &[yes.as_str(), "Cancel"], cx);
    let project = project.clone();
    cx.spawn(async move |cx| {
        if answer.await.ok() == Some(0) {
            cx.update(|cx| project.update(cx, |p, cx| p.op_index("Deleting…", move |s| gitnoob_core::work::delete_untracked(s, &paths), |_, _, _| {}, cx)));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn tickets() {
        assert_eq!(ticket_of("feature/ABC-123-thing").as_deref(), Some("ABC-123"));
        assert_eq!(ticket_of("ABC-9").as_deref(), Some("ABC-9"));
        assert_eq!(ticket_of("fix/readme"), None);
        assert_eq!(ticket_of("feature/abc-123"), None);
    }
    #[::core::prelude::v1::test]
    fn composes() {
        assert_eq!(compose("  Subject  \n\n\nbody\n"), "Subject\n\nbody");
        assert_eq!(compose("Subject"), "Subject");
    }
}
