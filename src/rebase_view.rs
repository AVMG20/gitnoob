//! The interactive rebase planner: the commits above `onto`, oldest first, each with what to do
//! with it (keep, reword, fold into the one above with or without its message, stop to edit,
//! drop), dragged into order; beside it what the branch ends up as. While a rebase runs it
//! shows where it is and what it wants (resolve conflicts, a new message, carry on, skip,
//! abort). Keyboard: ↑↓ select, ⌥↑↓ move, p r s f e d set the action, ⌘↵ starts.
//! `onto` empty = just the progress of a rebase already running. OWNER: core agent.
use crate::project::{Project, ProjectEvent};
use crate::review_model::{Tone, when_secs};
use crate::review_ui::*;
use crate::review_view::icon_btn;
use crate::theme::{u, ui};
use crate::views::{CenterItem, Notice, ViewEvent};
use gitnoob_core::commands;
use gitnoob_core::rebase::{Action, Candidate, Progress, Step};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenu};
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};

#[derive(Clone)]
struct Row {
    c: Candidate,
    action: Action,
}

/// Drag payload: a plan row by its index.
#[derive(Clone)]
struct DragRow {
    ix: usize,
    summary: SharedString,
}

struct DragPreview(SharedString);
impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        div().px(u(12.)).h(u(32.)).flex().items_center().rounded(px(6.)).bg(c.popover).border_1().border_color(c.accent).text_size(u(13.5)).text_color(c.text).shadow_md().child(self.0.clone())
    }
}

pub struct RebaseView {
    project: Entity<Project>,
    /// The pane's width (unzoomed px): narrow panes drop the outcome preview.
    width: f32,
    onto: String,
    focus: FocusHandle,
    rows: Vec<Row>,
    original: Vec<Row>,
    selected: usize,
    loading: bool,
    error: Option<String>,
    progress: Option<Progress>,
    busy: bool,
    message: Entity<InputState>,
    /// The stopped commit the message box was filled for.
    seeded_for: Option<String>,
    debug_shown: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ViewEvent> for RebaseView {}

const ACTIONS: [(Action, &str, &str, &str); 6] = [
    (Action::Pick, "Keep it", "as it is", "p"),
    (Action::Reword, "Keep it, new message", "stops to ask for the message", "r"),
    (Action::Squash, "Fold into the one above", "join the messages", "s"),
    (Action::Fixup, "Fold into the one above", "drop this message", "f"),
    (Action::Edit, "Stop here", "to change the files", "e"),
    (Action::Drop, "Throw it away", "the commit goes", "d"),
];

fn action_word(a: Action) -> &'static str {
    match a {
        Action::Pick => "pick",
        Action::Reword => "reword",
        Action::Squash => "squash",
        Action::Fixup => "fixup",
        Action::Edit => "edit",
        Action::Drop => "drop",
    }
}

impl RebaseView {
    pub fn new(project: Entity<Project>, onto: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = cx.new(|cx| InputState::new(window, cx).placeholder("The new message"));
        let subs = vec![
            cx.subscribe_in(&message, window, |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.save_reword(cx);
                }
            }),
            cx.subscribe(&project, |this: &mut Self, _, ev: &ProjectEvent, cx| {
                if let ProjectEvent::Refreshed(r) = ev {
                    if r.info {
                        this.load_progress(cx);
                    }
                }
            }),
        ];
        let mut this = RebaseView {
            width: 1000.,
            project,
            onto,
            focus: cx.focus_handle(),
            rows: Vec::new(),
            original: Vec::new(),
            selected: 0,
            loading: true,
            error: None,
            progress: None,
            busy: false,
            message,
            seeded_for: None,
            debug_shown: false,
            _subs: subs,
        };
        this.load(cx);
        this
    }

    pub fn title(&self, _cx: &App) -> SharedString {
        if self.progress.is_some() || self.onto.is_empty() {
            "Rebasing".into()
        } else {
            format!("Rebase onto {}", short_ref(&self.onto)).into()
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let onto = self.onto.clone();
        let task = self.project.read(cx).call(cx, move |s| {
            let progress = commands::rebase_progress(s)?;
            let plan = if onto.is_empty() || progress.is_some() { Ok(Vec::new()) } else { commands::rebase_plan(s, onto) };
            Ok((progress, plan))
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match r {
                    Ok((progress, plan)) => {
                        this.progress = progress;
                        match plan {
                            Ok(list) => {
                                this.rows = list.into_iter().map(|c| Row { c, action: Action::Pick }).collect();
                                this.original = this.rows.clone();
                            }
                            Err(e) => this.error = Some(e),
                        }
                    }
                    Err(e) => this.error = Some(e),
                }
                if this.progress.is_none() && this.rows.is_empty() && this.error.is_none() && this.onto.is_empty() {
                    cx.emit(ViewEvent::Close);
                }
                cx.emit(ViewEvent::TitleChanged);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_progress(&mut self, cx: &mut Context<Self>) {
        let task = self.project.read(cx).call(cx, |s| commands::rebase_progress(s));
        cx.spawn(async move |this, cx| {
            if let Ok(progress) = task.await {
                this.update(cx, |this, cx| {
                    let was = this.progress.is_some();
                    this.progress = progress;
                    if was && this.progress.is_none() {
                        // The rebase finished or was aborted: the plan is spent.
                        cx.emit(ViewEvent::Close);
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn set_action(&mut self, ix: usize, a: Action, cx: &mut Context<Self>) {
        if let Some(r) = self.rows.get_mut(ix) {
            r.action = a;
        }
        self.selected = ix;
        cx.notify();
    }

    fn move_row(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.rows.len() || to >= self.rows.len() || from == to {
            return;
        }
        let row = self.rows.remove(from);
        self.rows.insert(to, row);
        self.selected = to;
        cx.notify();
    }

    /// Why the plan cannot run, if it cannot.
    fn refusal(&self) -> Option<&'static str> {
        if self.rows.iter().all(|r| r.action == Action::Drop) {
            return Some("Every commit is dropped. Use reset instead.");
        }
        let first_kept = self.rows.iter().find(|r| r.action != Action::Drop);
        if first_kept.is_some_and(|r| matches!(r.action, Action::Squash | Action::Fixup)) {
            return Some("The first commit has nothing above it to fold into.");
        }
        None
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.refusal().is_some() || self.rows.is_empty() {
            return;
        }
        let onto = self.onto.clone();
        let steps: Vec<Step> = self.rows.iter().map(|r| Step { oid: r.c.oid.clone(), action: r.action }).collect();
        self.run("Rebasing…", move |s| commands::rebase_start(s, onto, steps), cx);
    }

    fn run(&mut self, label: &'static str, f: impl FnOnce(&gitnoob_core::state::AppState) -> Result<String, String> + Send + 'static, cx: &mut Context<Self>) {
        self.busy = true;
        cx.notify();
        let view = cx.entity().downgrade();
        self.project.update(cx, |p, cx| {
            p.op(label, f, move |p, r, cx| {
                if let Ok(msg) = &r {
                    p.notify(Notice::success(msg.clone()), cx);
                }
                view.update(cx, |v, cx| {
                    v.busy = false;
                    v.rows.clear();
                    v.load_progress_or_close(cx);
                })
                .ok();
            }, cx)
        });
    }

    fn load_progress_or_close(&mut self, cx: &mut Context<Self>) {
        let task = self.project.read(cx).call(cx, |s| commands::rebase_progress(s));
        cx.spawn(async move |this, cx| {
            let progress = task.await.ok().flatten();
            this.update(cx, |this, cx| {
                this.progress = progress;
                if this.progress.is_none() {
                    cx.emit(ViewEvent::Close);
                } else {
                    cx.emit(ViewEvent::TitleChanged);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save_reword(&mut self, cx: &mut Context<Self>) {
        let msg = self.message.read(cx).value().trim().to_string();
        if msg.is_empty() || self.busy {
            return;
        }
        self.run("Saving the message…", move |s| commands::rebase_reword(s, msg), cx);
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.progress.is_some() || self.rows.is_empty() {
            return;
        }
        let k = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        let n = self.rows.len();
        match k {
            "up" if m.alt => self.move_row(self.selected, self.selected.saturating_sub(1), cx),
            "down" if m.alt => self.move_row(self.selected, (self.selected + 1).min(n - 1), cx),
            "up" => self.selected = self.selected.saturating_sub(1),
            "down" => self.selected = (self.selected + 1).min(n - 1),
            "enter" if m.platform || m.control => self.start(cx),
            _ => match ACTIONS.iter().find(|a| a.3 == k && !m.platform && !m.control) {
                Some(a) => self.set_action(self.selected, a.0, cx),
                None => return,
            },
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn render_progress(&mut self, p: &Progress, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let conflicts = self.project.read(cx).status.as_ref().map(|s| s.conflicted.clone()).unwrap_or_default();
        let summary = p.summary.clone().unwrap_or_default();
        let project = self.project.clone();
        let busy = self.busy;
        let mut body = v_flex().gap(u(12.));
        if !conflicts.is_empty() {
            let first = conflicts[0].clone();
            body = body
                .child(notice_bar(format!("{} conflicted file{} in {summary}", conflicts.len(), if conflicts.len() == 1 { "" } else { "s" }), Tone::Wait, cx))
                .child(
                    h_flex()
                        .gap(u(8.))
                        .child(Button::new("rb-resolve").primary().label("Resolve them").on_click(move |_, _, cx| project.update(cx, |p, cx| p.open(CenterItem::Conflict { path: first.clone() }, cx))))
                        .child(Button::new("rb-skip").outline().label("Skip this commit").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.run("Skipping…", |s| commands::rebase_skip(s), cx)))),
                );
        } else if p.rewording {
            body = body
                .child(div().text_size(u(14.)).text_color(c.text).child(format!("New message for {summary}")))
                .child(crate::shell_widgets::text_input(&self.message))
                .child(h_flex().gap(u(8.)).child(Button::new("rb-reword").primary().label("Save and carry on").loading(busy).on_click(cx.listener(|this, _, _, cx| this.save_reword(cx)))));
        } else if let Some(split) = &p.splitting {
            body = body
                .child(div().text_size(u(14.)).text_color(c.text).child(format!("Splitting {split}: commit the pieces from the changes panel, then carry on.")))
                .child(
                    h_flex()
                        .gap(u(8.))
                        .child(Button::new("rb-split-go").primary().label("Continue").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.run("Carrying on…", |s| commands::split_continue(s, gitnoob_core::rewrite::Rest::Ask).map(|o| o.message), cx))))
                        .child(Button::new("rb-split-commit").outline().label("Commit the rest as one more piece").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.run("Carrying on…", |s| commands::split_continue(s, gitnoob_core::rewrite::Rest::Commit).map(|o| o.message), cx))))
                        .child(Button::new("rb-split-leave").ghost().label("Go on without it").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.run("Carrying on…", |s| commands::split_continue(s, gitnoob_core::rewrite::Rest::Leave).map(|o| o.message), cx)))),
                );
        } else {
            body = body.child(div().text_size(u(14.)).text_color(c.text).child(format!("Stopped at {summary} — change what you like, then carry on."))).child(
                h_flex()
                    .gap(u(8.))
                    .child(Button::new("rb-continue").primary().label("Carry on").loading(busy).on_click(cx.listener(|this, _, _, cx| this.run("Carrying on…", |s| commands::rebase_continue(s), cx))))
                    .child(Button::new("rb-skip2").outline().label("Skip this commit").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.run("Skipping…", |s| commands::rebase_skip(s), cx)))),
            );
        }
        let pct = if p.total == 0 { 0. } else { p.at as f32 / p.total as f32 };
        v_flex()
            .max_w(u(760.))
            .mx_auto()
            .w_full()
            .p(u(24.))
            .gap(u(16.))
            .child(
                h_flex()
                    .gap(u(10.))
                    .child(ico("git-graph").size(u(18.)).text_color(c.accent))
                    .child(div().text_size(u(18.)).font_weight(FontWeight::SEMIBOLD).child("Rebasing"))
                    .child(div().text_size(u(13.5)).text_color(c.muted).child(format!("{} of {}", p.at, p.total)))
                    .child(div().flex_1())
                    .child(Button::new("rb-abort").ghost().icon(ico("circle-x")).label("Abort the rebase").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.run("Aborting…", |s| commands::rebase_abort(s), cx)))),
            )
            .child(div().h(u(4.)).w_full().rounded(px(2.)).bg(c.elevated).child(div().h_full().w(relative(pct)).rounded(px(2.)).bg(c.accent)))
            .child(body)
            .into_any_element()
    }

    fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let narrow = self.width < 720.;
        let row = self.rows[ix].clone();
        let sel = ix == self.selected;
        let melded = matches!(row.action, Action::Squash | Action::Fixup);
        let gone = row.action == Action::Drop;
        let mono = cx.theme().mono_font_family.clone();
        let action_color = match row.action {
            Action::Pick => c.muted,
            Action::Reword => c.match_fg,
            Action::Squash | Action::Fixup => hsla(286. / 360., 0.6, 0.66, 1.),
            Action::Edit => c.warning,
            Action::Drop => c.danger,
        };
        let weak = cx.entity().downgrade();
        let summary: SharedString = row.c.summary.clone().into();
        h_flex()
            .id(("rb-row", ix))
            .h(u(44.))
            .pl(u(melded.then_some(28.).unwrap_or(8.)))
            .pr(u(12.))
            .gap(u(10.))
            .border_b_1()
            .border_color(c.border)
            .bg(if sel { c.selected } else { transparent_black() })
            .hover(|s| if sel { s } else { s.bg(c.hover) })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = ix;
                cx.notify();
            }))
            .on_drag(DragRow { ix, summary: summary.clone() }, |d, _, _, cx| cx.new(|_| DragPreview(d.summary.clone())))
            .drag_over::<DragRow>(move |s, _, _, _| s.border_t_2().border_color(c.accent))
            .on_drop(cx.listener(move |this, d: &DragRow, _, cx| this.move_row(d.ix, ix, cx)))
            .child(div().cursor_grab().child(ico("grip-vertical").size(u(14.)).text_color(c.placeholder)))
            .child(
                Button::new(("rb-action", ix))
                    .small()
                    .outline()
                    .w(u(84.))
                    .label(action_word(row.action))
                    .text_color(action_color)
                    .dropdown_menu(move |menu: PopupMenu, _, _| {
                        let mut menu = crate::shell_menu::menu(menu);
                        for (i, (a, label, hint, key)) in ACTIONS.iter().enumerate() {
                            if i == 5 {
                                menu = menu.separator();
                            }
                            let w = weak.clone();
                            let a = *a;
                            let mut item = crate::shell_menu::item(format!("{label} — {hint}")).keys(key.to_uppercase()).checked(row.action == a).on_click(move |_, _, cx| {
                                w.update(cx, |v, cx| v.set_action(ix, a, cx)).ok();
                            });
                            if a == Action::Drop {
                                item = item.danger();
                            }
                            menu = menu.item(item);
                        }
                        menu
                    }),
            )
            .child(div().flex_none().font_family(mono).text_size(u(12.5)).text_color(c.muted).child(row.c.short.clone()))
            .child(div().flex_1().min_w_0().truncate().text_size(u(14.)).text_color(if gone { c.placeholder } else { c.text }).when(gone, |el| el.line_through()).child(row.c.summary.clone()))
            // A narrow pane keeps the subject: the author and time go, "on a remote" turns into
            // a dot with the words in a tooltip.
            .when(row.c.pushed && !narrow, |el| el.child(pill("on a remote", c.warning)))
            .when(row.c.pushed && narrow, |el| {
                el.child(div().id(("rb-remote", ix)).flex_none().size(u(8.)).rounded_full().bg(c.warning).tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Already on a remote").build(window, cx)))
            })
            .when(!narrow, |el| el.child(div().flex_none().text_size(u(12.5)).text_color(c.muted).child(format!("{} · {}", row.c.author, when_secs(row.c.time)))))
            .into_any_element()
    }

    fn render_outcome(&self, cx: &App) -> AnyElement {
        let c = ui(cx);
        // Newest first, the kept commits with what folds into each.
        let mut kept: Vec<(Row, usize, bool, bool)> = Vec::new();
        for r in &self.rows {
            match r.action {
                Action::Drop => {}
                Action::Squash | Action::Fixup if !kept.is_empty() => {
                    let last = kept.last_mut().unwrap();
                    last.1 += 1;
                    if r.action == Action::Squash {
                        last.2 = true;
                    }
                }
                _ => kept.push((r.clone(), 0, r.action == Action::Reword, r.action == Action::Edit)),
            }
        }
        let dropped = self.rows.iter().filter(|r| r.action == Action::Drop).count();
        let stops = self.rows.iter().filter(|r| matches!(r.action, Action::Reword | Action::Edit)).count();
        let n_in = self.rows.len();
        v_flex()
            .w(u(320.))
            .flex_none()
            .gap(u(10.))
            .child(heading("What you end up with", cx))
            .child(
                v_flex()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c.border)
                    .children(kept.iter().rev().enumerate().map(|(i, (r, folded, new_msg, stop))| {
                        let mut notes = Vec::new();
                        if *folded > 0 {
                            notes.push(format!("+{folded} folded in"));
                        }
                        if *new_msg {
                            notes.push("new message".into());
                        }
                        if *stop {
                            notes.push("stops here".into());
                        }
                        v_flex()
                            .px(u(12.))
                            .py(u(8.))
                            .when(i > 0, |el| el.border_t_1().border_color(c.border))
                            .child(div().truncate().text_size(u(13.5)).text_color(c.text).child(r.c.summary.clone()))
                            .when(!notes.is_empty(), |el| el.child(div().text_size(u(12.)).text_color(c.muted).child(notes.join(" · "))))
                    }))
                    .child(h_flex().px(u(12.)).py(u(8.)).gap(u(6.)).border_t_1().border_color(c.border).text_size(u(12.5)).text_color(c.muted).child(ico("git-commit-horizontal").size(u(13.))).child(short_ref(&self.onto))),
            )
            .child(div().text_size(u(12.5)).text_color(c.muted).child(format!(
                "{n_in} in, {} out{} · {}",
                kept.len(),
                if dropped > 0 { format!(" · {dropped} dropped") } else { String::new() },
                if stops > 0 { format!("stops {stops} time{}", if stops == 1 { "" } else { "s" }) } else { "runs straight through".into() }
            )))
            .into_any_element()
    }
}

fn short_ref(onto: &str) -> String {
    if onto.len() == 40 && onto.chars().all(|c| c.is_ascii_hexdigit()) { onto[..7].to_string() } else { onto.to_string() }
}

impl Focusable for RebaseView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RebaseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Dev: `GITNOOB_REWRITE=squash|reword|fixup|split|absorb` opens that dialog on the plan once.
        if cfg!(debug_assertions) && !self.debug_shown && !self.rows.is_empty() {
            self.debug_shown = true;
            if let Ok(which) = std::env::var("GITNOOB_REWRITE") {
                let oids: Vec<String> = self.rows.iter().rev().take(2).map(|r| r.c.oid.clone()).collect();
                let what = match which.as_str() {
                    "squash" => Some(crate::rewrite_dialogs::Rewrite::Squash { oids: oids.clone() }),
                    "reword" => Some(crate::rewrite_dialogs::Rewrite::Reword { oid: oids[0].clone() }),
                    "fixup" => Some(crate::rewrite_dialogs::Rewrite::Fixup { oid: oids[0].clone() }),
                    "split" => Some(crate::rewrite_dialogs::Rewrite::Split { oid: oids[0].clone() }),
                    "absorb" => Some(crate::rewrite_dialogs::Rewrite::Absorb),
                    _ => None,
                };
                if let Some(what) = what {
                    let project = self.project.clone();
                    window.defer(cx, move |window, cx| crate::rewrite_dialogs::open(&project, what, window, cx));
                }
            }
        }
        // A reword stop: start the box off with the message the commit has now.
        if let Some(p) = self.progress.as_ref().filter(|p| p.rewording) {
            if self.seeded_for != p.stopped {
                self.seeded_for = p.stopped.clone();
                let m = p.message.clone().unwrap_or_default();
                self.message.update(cx, |i, cx| i.set_value(m, window, cx));
            }
        }
        let c = ui(cx);
        let root = v_flex()
            .id("rebase-view")
            .key_context("RebaseView")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .size_full()
            .bg(c.bg)
            .text_color(c.text)
            .child(crate::shell_widgets::width_probe(cx.entity().downgrade(), |this: &mut Self| &mut this.width));
        let narrow = self.width < 720.;
        if let Some(p) = self.progress.clone() {
            return root.child(div().id("rb-progress").size_full().overflow_y_scroll().child(self.render_progress(&p, cx)));
        }
        if let Some(e) = self.error.clone() {
            return root.child(v_flex().p(u(24.)).gap(u(12.)).child(notice_bar(e, Tone::Bad, cx)).child(h_flex().child(Button::new("rb-close").outline().label("Close").on_click(cx.listener(|_, _, _, cx| cx.emit(ViewEvent::Close))))));
        }
        let n = self.rows.len();
        let refusal = self.refusal();
        let pushed = self.rows.iter().any(|r| r.c.pushed && r.action != Action::Pick);
        let rows: Vec<AnyElement> = (0..n).map(|ix| self.render_row(ix, cx)).collect();
        let mono = cx.theme().mono_font_family.clone();
        root.child(
            h_flex()
                .flex_none()
                .h(u(56.))
                .px(u(20.))
                .gap(u(10.))
                .border_b_1()
                .border_color(c.border)
                .bg(c.title_bar)
                .child(ico("git-graph").size(u(18.)).text_color(c.accent))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().text_size(u(15.)).font_weight(FontWeight::SEMIBOLD).child(format!("Rebase {n} commit{} onto {}", if n == 1 { "" } else { "s" }, short_ref(&self.onto))))
                        .child(div().truncate().text_size(u(12.5)).text_color(c.muted).child("Oldest first · drag to reorder")),
                )
                .child(icon_btn("rb-reset", "rotate-ccw", "Put the plan back as git listed it").on_click(cx.listener(|this, _, _, cx| {
                    this.rows = this.original.clone();
                    cx.notify();
                })))
                .child(icon_btn("rb-x", "x", "Close").on_click(cx.listener(|_, _, _, cx| cx.emit(ViewEvent::Close)))),
        )
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_start()
                .child(div().id("rb-list").flex_1().min_w_0().h_full().overflow_y_scroll().child(if self.loading {
                    crate::review_view::skeleton_rows(5, cx).into_any_element()
                } else if n == 0 {
                    empty_state("git-graph", "Nothing to rebase here.", None, cx).into_any_element()
                } else {
                    v_flex().children(rows).into_any_element()
                }))
                .when(!narrow, |el| el.child(div().h_full().p(u(20.)).border_l_1().border_color(c.border).child(self.render_outcome(cx)))),
        )
        .child(
            h_flex()
                .flex_none()
                .h(u(56.))
                .px(u(20.))
                .gap(u(10.))
                .border_t_1()
                .border_color(c.border)
                .when(!narrow, |el| el.child(div().flex_none().font_family(mono).text_size(u(12.5)).text_color(c.placeholder).child(format!("git rebase -i --autostash {}", short_ref(&self.onto)))))
                .child(div().flex_1().min_w_0().child(match refusal {
                    Some(r) => div().text_size(u(13.)).text_color(c.danger).child(r).into_any_element(),
                    None if pushed => div().text_size(u(13.)).text_color(c.warning).child(if narrow { "Needs a force push after" } else { "Some of these are on a remote: pushing afterwards needs a force push." }).into_any_element(),
                    None => div().into_any_element(),
                }))
                .child(Button::new("rb-cancel").ghost().label("Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(ViewEvent::Close))))
                .child(Button::new("rb-start").primary().label("Start rebase").loading(self.busy).disabled(refusal.is_some() || n == 0).on_click(cx.listener(|this, _, _, cx| this.start(cx)))),
        )
    }
}
