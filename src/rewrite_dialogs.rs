//! Rewriting history from one commit: squash a run of commits into one, reword any commit,
//! fold the staged changes into an older commit (fixup), split a commit into pieces, or absorb
//! the staged hunks into the commits they belong to. Opened with `open(project, what, ..)`
//! (`ops::rewrite` routes here). Each reads first (`squash_preview`, `rewrite_check`,
//! `absorb_plan`), shows what will happen and what stops it, and asks before rewriting pushed
//! commits. OWNER: core agent.
use crate::project::Project;
use crate::review_model::{Tone, when_secs};
use crate::review_ui::*;
use crate::theme::{u, ui};
use crate::views::Notice;
use gitnoob_core::commands;
use gitnoob_core::rebase::SquashPreview;
use gitnoob_core::rewrite::{AbsorbPlan, RewriteCheck};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};

/// One rewrite of history, as the graph and the changes panel ask for it.
#[derive(Clone, Debug)]
pub enum Rewrite {
    Squash { oids: Vec<String> },
    Reword { oid: String },
    Fixup { oid: String },
    Split { oid: String },
    Absorb,
}

enum Read {
    Loading,
    Failed(String),
    Squash(SquashPreview),
    Check(RewriteCheck),
    Absorb(AbsorbPlan),
}

struct RewriteDialog {
    project: Entity<Project>,
    what: Rewrite,
    read: Read,
    message: Entity<TextareaState>,
    allow_pushed: bool,
    fold: bool,
    busy: bool,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

impl RewriteDialog {
    fn pushed(&self) -> bool {
        match &self.read {
            Read::Squash(p) => p.commits.iter().any(|c| c.pushed),
            Read::Check(c) => c.pushed,
            _ => false,
        }
    }

    fn refusal(&self) -> Option<String> {
        match &self.read {
            Read::Squash(p) => p.refusal.clone(),
            Read::Check(c) => c.refusal.clone(),
            Read::Absorb(a) => a.refusal.clone(),
            _ => None,
        }
    }

    fn can_go(&self, cx: &App) -> bool {
        if self.busy || self.refusal().is_some() || matches!(self.read, Read::Loading | Read::Failed(_)) {
            return false;
        }
        if self.pushed() && !self.allow_pushed {
            return false;
        }
        match &self.what {
            Rewrite::Squash { .. } | Rewrite::Reword { .. } => !self.message.read(cx).value().trim().is_empty(),
            Rewrite::Absorb => matches!(&self.read, Read::Absorb(a) if a.hunks.iter().any(|h| h.target.is_some())),
            _ => true,
        }
    }

    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_go(cx) {
            return;
        }
        let message = self.message.read(cx).value().to_string();
        let (allow, fold) = (self.allow_pushed, self.fold);
        let (label, run): (&'static str, Box<dyn FnOnce(&gitnoob_core::state::AppState) -> Result<String, String> + Send>) = match self.what.clone() {
            Rewrite::Squash { oids } => ("Squashing…", Box::new(move |s| commands::squash(s, oids, message))),
            Rewrite::Reword { oid } => ("Rewording…", Box::new(move |s| commands::reword_commit(s, oid, message, allow))),
            Rewrite::Fixup { oid } => ("Folding in…", Box::new(move |s| commands::fixup_commit(s, oid, fold, allow))),
            Rewrite::Split { oid } => ("Starting the split…", Box::new(move |s| commands::split_start(s, oid, allow))),
            Rewrite::Absorb => {
                let fp = match &self.read {
                    Read::Absorb(a) => a.fingerprint.clone(),
                    _ => return,
                };
                ("Absorbing…", Box::new(move |s| commands::absorb(s, fp, fold)))
            }
        };
        self.busy = true;
        cx.notify();
        window.close_dialog(cx);
        self.project.update(cx, |p, cx| {
            p.op(label, move |s| run(s), |p, r, cx| {
                if let Ok(msg) = r {
                    p.notify(Notice::success(msg), cx);
                }
            }, cx)
        });
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let what = self.what.clone();
        self.busy = true;
        cx.notify();
        let task = self.project.read(cx).call(cx, move |s| match what {
            Rewrite::Squash { oids } => commands::ai_squash_message(s, oids),
            Rewrite::Reword { oid } => commands::ai_commit_message_for(s, oid),
            _ => Err("Nothing to write".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match r {
                    Ok(m) => {
                        let text = if m.body.trim().is_empty() { m.summary } else { format!("{}\n\n{}", m.summary, m.body) };
                        this.message.update(cx, |i, cx| i.set_value(text, window, cx));
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for RewriteDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let mono = cx.theme().mono_font_family.clone();
        let mut col = v_flex().gap(u(12.));
        match &self.read {
            Read::Loading => col = col.child(div().text_size(u(13.5)).text_color(c.muted).child("Reading those commits…")),
            Read::Failed(e) => col = col.child(notice_bar(format!("Could not read them: {e}"), Tone::Bad, cx)),
            Read::Squash(p) => {
                col = col.child(
                    v_flex().rounded(px(6.)).border_1().border_color(c.border).children(p.commits.iter().enumerate().map(|(i, f)| {
                        h_flex()
                            .h(u(34.))
                            .px(u(12.))
                            .gap(u(10.))
                            .when(i > 0, |el| el.border_t_1().border_color(c.border))
                            .child(div().font_family(mono.clone()).text_size(u(12.5)).text_color(c.muted).child(f.short.clone()))
                            .child(div().flex_1().min_w_0().truncate().text_size(u(13.5)).child(f.summary.clone()))
                            .when(f.pushed, |el| el.child(pill("pushed", c.warning)))
                            .child(div().text_size(u(12.)).text_color(c.muted).child(when_secs(f.time)))
                    })),
                );
                let mut notes = Vec::new();
                notes.push(match &p.onto {
                    Some(o) => format!("They become one commit on top of {}.", o.chars().take(7).collect::<String>()),
                    None => "They become the first commit of the branch.".into(),
                });
                if p.above > 0 {
                    notes.push(format!("The {} commit{} above get new hashes.", p.above, if p.above == 1 { "" } else { "s" }));
                }
                col = col.child(div().text_size(u(13.)).text_color(c.muted).child(notes.join(" ")));
            }
            Read::Check(k) => {
                col = col.child(
                    h_flex()
                        .gap(u(10.))
                        .px(u(12.))
                        .py(u(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(c.border)
                        .child(div().font_family(mono.clone()).text_size(u(12.5)).text_color(c.muted).child(k.short.clone()))
                        .child(div().flex_1().min_w_0().truncate().text_size(u(14.)).child(k.summary.clone()))
                        .when(k.pushed, |el| el.child(pill("pushed", c.warning))),
                );
                let detail = match &self.what {
                    Rewrite::Fixup { .. } => format!("The {} staged file{} become a fixup! commit for it.", k.staged, if k.staged == 1 { "" } else { "s" }),
                    Rewrite::Split { .. } => "The rebase stops at this commit with its changes unstaged. Commit them in pieces from the changes panel, then Continue from the rebase tab.".into(),
                    _ => String::new(),
                };
                if !detail.is_empty() {
                    col = col.child(div().text_size(u(13.5)).text_color(c.text).child(detail));
                }
                if k.above > 0 {
                    col = col.child(div().text_size(u(13.)).text_color(c.muted).child(format!("{} commit{} sit above it and get new hashes.", k.above, if k.above == 1 { "" } else { "s" })));
                }
            }
            Read::Absorb(a) => {
                col = col.child(
                    div().id("absorb-hunks").max_h(u(320.)).overflow_y_scroll().rounded(px(6.)).border_1().border_color(c.border).child(v_flex().children(a.hunks.iter().enumerate().map(|(i, h)| {
                        v_flex()
                            .px(u(12.))
                            .py(u(8.))
                            .gap(u(4.))
                            .when(i > 0, |el| el.border_t_1().border_color(c.border))
                            .child(
                                h_flex()
                                    .gap(u(8.))
                                    .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).text_size(u(12.5)).child(format!("{} {}", h.path, h.header)))
                                    .child(match &h.target {
                                        Some(t) => h_flex().gap(u(6.)).text_size(u(12.5)).child(ico("arrow-right").size(u(12.)).text_color(c.muted)).child(div().font_family(mono.clone()).text_color(c.muted).child(t.short.clone())).child(div().max_w(u(220.)).truncate().child(t.summary.clone())).into_any_element(),
                                        None => div().text_size(u(12.5)).text_color(c.muted).child("stays staged").into_any_element(),
                                    }),
                            )
                            .when_some(h.why.clone(), |el, w| el.child(div().text_size(u(12.)).text_color(c.placeholder).child(w)))
                    }))),
                );
                if !a.kept_files.is_empty() {
                    col = col.child(div().text_size(u(12.5)).text_color(c.muted).child(format!("Stays staged as a whole: {}", a.kept_files.join(", "))));
                }
            }
        }
        if let Some(r) = self.refusal() {
            col = col.child(notice_bar(r, Tone::Bad, cx));
        }
        let has_message = matches!(self.what, Rewrite::Squash { .. } | Rewrite::Reword { .. });
        if has_message && !matches!(self.read, Read::Loading | Read::Failed(_)) {
            col = col.child(
                v_flex()
                    .gap(u(6.))
                    .child(h_flex().child(div().flex_1().text_size(u(12.5)).text_color(c.muted).child("Message")).child(Button::new("rw-ai").small().ghost().icon(ico("sparkles")).label("Generate").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.generate(window, cx)))))
                    .child(Textarea::new(&self.message).h(u(150.))),
            );
        }
        if matches!(self.what, Rewrite::Fixup { .. } | Rewrite::Absorb) {
            col = col.child(Checkbox::new("rw-fold").checked(self.fold).label("Fold them in now (otherwise they wait as fixup! commits)").on_click(cx.listener(|this, v: &bool, _, cx| {
                this.fold = *v;
                cx.notify();
            })));
        }
        if self.pushed() {
            col = col.child(Checkbox::new("rw-pushed").checked(self.allow_pushed).label("This is on a remote already: pushing afterwards needs a force push. I understand.").on_click(cx.listener(|this, v: &bool, _, cx| {
                this.allow_pushed = *v;
                cx.notify();
            })));
        }
        if let Some(e) = self.error.clone() {
            col = col.child(notice_bar(e, Tone::Bad, cx));
        }
        let go_label = match &self.what {
            Rewrite::Squash { oids } => format!("Squash {} into one", oids.len()),
            Rewrite::Reword { .. } => "Reword".into(),
            Rewrite::Fixup { .. } => "Fix it up".into(),
            Rewrite::Split { .. } => "Start the split".into(),
            Rewrite::Absorb => "Absorb".into(),
        };
        let can = self.can_go(cx);
        col.child(
            h_flex()
                .gap(u(8.))
                .justify_end()
                .child(Button::new("rw-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                .child(Button::new("rw-go").primary().label(go_label).loading(self.busy).disabled(!can).on_click(cx.listener(|this, _, window, cx| this.go(window, cx)))),
        )
    }
}

/// Opens the dialog for one rewrite.
pub fn open(project: &Entity<Project>, what: Rewrite, window: &mut Window, cx: &mut App) {
    let message = cx.new(|cx| TextareaState::new(window, cx).placeholder("Summary on the first line, details below"));
    let title = match &what {
        Rewrite::Squash { oids } => format!("Squash {} commits", oids.len()),
        Rewrite::Reword { .. } => "Reword the commit".into(),
        Rewrite::Fixup { .. } => "Fix up the commit".into(),
        Rewrite::Split { .. } => "Split the commit".into(),
        Rewrite::Absorb => "Absorb the staged changes".into(),
    };
    let dialog = cx.new(|cx| {
        let subs = vec![cx.subscribe_in(&message, window, |this: &mut RewriteDialog, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { secondary: true, .. } => this.go(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })];
        RewriteDialog { project: project.clone(), what: what.clone(), read: Read::Loading, message: message.clone(), allow_pushed: false, fold: true, busy: false, error: None, _subs: subs }
    });
    let w = what.clone();
    let task = project.read(cx).call(cx, move |s| match w {
        Rewrite::Squash { oids } => commands::squash_preview(s, oids).map(Read::Squash),
        Rewrite::Reword { oid } | Rewrite::Fixup { oid } | Rewrite::Split { oid } => commands::rewrite_check(s, oid).map(Read::Check),
        Rewrite::Absorb => commands::absorb_plan(s).map(Read::Absorb),
    });
    let weak = dialog.downgrade();
    window
        .spawn(cx, async move |cx| {
            let read = task.await.unwrap_or_else(Read::Failed);
            cx.update(|window, cx| {
                weak.update(cx, |d, cx| {
                    let text = match &read {
                        Read::Squash(p) => Some(p.message.clone()),
                        Read::Check(k) if matches!(d.what, Rewrite::Reword { .. }) => Some(k.message.clone()),
                        _ => None,
                    };
                    if let Some(text) = text {
                        d.message.update(cx, |i, cx| {
                            i.set_value(text, window, cx);
                            i.focus(window, cx);
                        });
                    }
                    d.read = read;
                    cx.notify();
                })
                .ok();
            })
            .ok();
        })
        .detach();
    window.open_dialog(cx, move |d, _, _| d.title(title.clone()).w(px(620.)).child(dialog.clone()));
}
