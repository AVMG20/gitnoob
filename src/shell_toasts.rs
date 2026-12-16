//! Toasts: info / success / warning at the bottom right, errors at the top center under the
//! toolbar (with a red edge, so a failed action is hard to miss). Optional detail, Undo for steps
//! in the undo history and custom actions ("Add it", "Show every branch"). Errors stay until
//! dismissed, the rest go after a few seconds (one timer per toast, nothing while idle).
//! OWNER: shell agent.
use crate::theme::{u, ui};
use crate::views::{Notice, NoticeKind};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Icon, IconName, h_flex, v_flex};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct ToastAction {
    pub label: SharedString,
    pub run: Run,
}

struct Toast {
    id: u64,
    notice: Notice,
    repo: Option<PathBuf>,
    actions: Vec<ToastAction>,
}

pub struct Toasts {
    items: Vec<Toast>,
    next: u64,
}

struct ToastsGlobal(Entity<Toasts>);
impl Global for ToastsGlobal {}

pub fn init(cx: &mut App) {
    let e = cx.new(|_| Toasts { items: Vec::new(), next: 1 });
    cx.set_global(ToastsGlobal(e));
}

pub fn entity(cx: &App) -> Entity<Toasts> {
    cx.global::<ToastsGlobal>().0.clone()
}

/// Shows `notice`; `repo` is where its Undo step lives.
pub fn show(cx: &mut App, notice: Notice, repo: Option<PathBuf>) {
    show_with(cx, notice, repo, Vec::new());
}

pub fn show_with(cx: &mut App, notice: Notice, repo: Option<PathBuf>, actions: Vec<ToastAction>) {
    let e = entity(cx);
    e.update(cx, |t, cx| t.push(notice, repo, actions, cx));
}

pub fn info(cx: &mut App, title: impl Into<SharedString>) {
    show(cx, Notice::info(title), None);
}
pub fn success(cx: &mut App, title: impl Into<SharedString>) {
    show(cx, Notice::success(title), None);
}
pub fn error(cx: &mut App, title: impl Into<SharedString>, detail: impl Into<SharedString>) {
    show(cx, Notice::error(title, detail), None);
}

/// A toast with buttons (stays until clicked or dismissed).
pub fn offer(cx: &mut App, title: impl Into<SharedString>, actions: Vec<(&str, Run)>) {
    let actions = actions.into_iter().map(|(l, run)| ToastAction { label: SharedString::from(l.to_string()), run }).collect();
    show_with(cx, Notice::info(title), None, actions);
}

impl Toasts {
    fn push(&mut self, notice: Notice, repo: Option<PathBuf>, actions: Vec<ToastAction>, cx: &mut Context<Self>) {
        // The same message twice in a row: keep one.
        if let Some(last) = self.items.last()
            && last.notice.title == notice.title
            && last.notice.detail == notice.detail
        {
            return;
        }
        let id = self.next;
        self.next += 1;
        let sticky = notice.kind == NoticeKind::Error || !actions.is_empty() || notice.undo_step.is_some();
        let secs = if notice.undo_step.is_some() { 10 } else if notice.detail.is_some() { 7 } else { 4 };
        self.items.push(Toast { id, notice, repo, actions });
        // At most four of each kind (errors and the rest show apart): the oldest goes.
        let is_err = |t: &Toast| t.notice.kind == NoticeKind::Error;
        let kind = self.items.last().map(is_err).unwrap_or(false);
        if self.items.iter().filter(|t| is_err(t) == kind).count() > 4
            && let Some(at) = self.items.iter().position(|t| is_err(t) == kind)
        {
            self.items.remove(at);
        }
        if !sticky || secs == 10 {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(secs)).await;
                this.update(cx, |this, cx| this.dismiss(id, cx)).ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.items.retain(|t| t.id != id);
        cx.notify();
    }

    fn undo(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(t) = self.items.iter().find(|t| t.id == id) else { return };
        let (Some(step), Some(repo)) = (t.notice.undo_step.clone(), t.repo.clone()) else { return };
        self.dismiss(id, cx);
        let Ok(step) = step.parse::<usize>() else { return };
        let task = crate::state::repo_call(cx, &repo, move |s| gitnoob_core::commands::undo_step(s, step));
        cx.spawn(async move |_, cx| {
            let res = task.await;
            cx.update(|cx| match res {
                Ok(msg) => info(cx, msg),
                Err(e) => error(cx, "Undo failed", e),
            });
        })
        .detach();
    }
}

/// What an error toast shows of git's text: without the `fatal: ` / `error: ` prefixes, which
/// say nothing the red mark does not.
fn error_text(detail: &str) -> String {
    let lines: Vec<&str> = detail
        .trim()
        .lines()
        .map(|l| l.strip_prefix("fatal: ").or_else(|| l.strip_prefix("error: ")).unwrap_or(l))
        .collect();
    let text = lines.join("\n");
    let mut chars = text.chars();
    match chars.next() {
        Some(f) => f.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

impl Toasts {
    /// The error toasts (`errors`) or the others, newest last. The app puts errors at the top
    /// center under the toolbar, where they are hard to miss, and the rest at the bottom right.
    pub fn group(&mut self, errors: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items: Vec<&Toast> = self.items.iter().filter(|t| (t.notice.kind == NoticeKind::Error) == errors).collect();
        if items.is_empty() {
            return None;
        }
        let c = ui(cx);
        let button = |id: ElementId, label: SharedString| {
            div()
                .id(id)
                .h(u(26.))
                .px(u(10.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .border_1()
                .border_color(c.border)
                .text_size(u(13.))
                .text_color(c.text)
                .cursor_pointer()
                .hover(|s| s.bg(c.hover))
                .child(label)
        };
        let cards = items.into_iter().map(|t| {
            let id = t.id;
            let (icon, color) = match t.notice.kind {
                NoticeKind::Info => (Icon::new(IconName::Info), c.match_fg),
                NoticeKind::Success => (Icon::new(IconName::CircleCheck), c.success),
                NoticeKind::Warning => (Icon::new(IconName::TriangleAlert), c.warning),
                NoticeKind::Error => (Icon::new(IconName::CircleX), c.danger),
            };
            let is_error = t.notice.kind == NoticeKind::Error;
            let detail = t.notice.detail.clone().map(|d| if is_error { SharedString::from(error_text(&d)) } else { d });
            let has_undo = t.notice.undo_step.is_some() && t.repo.is_some();
            h_flex()
                .id(("toast", id))
                .when(is_error, |el| el.w_full())
                .when(!is_error, |el| el.w(u(380.)))
                .items_start()
                .gap(u(10.))
                .pl(u(14.))
                .pr(u(10.))
                .py(u(12.))
                .bg(c.popover)
                .border_1()
                .border_color(if is_error { c.danger.opacity(0.3) } else { c.border })
                .when(is_error, |el| el.relative().child(div().absolute().left(px(-1.)).top(px(-1.)).bottom(px(-1.)).w(px(3.)).rounded_l(px(6.)).bg(c.danger)))
                .rounded(px(6.))
                .shadow_lg()
                // Clicks on a toast stay on it.
                .occlude()
                .child(div().pt(px(2.)).child(icon.size(u(16.)).text_color(color)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(u(4.))
                        .child(
                            div()
                                .text_size(u(14.))
                                .text_color(c.text)
                                .when(is_error, |el| el.font_weight(FontWeight::SEMIBOLD))
                                .whitespace_normal()
                                .child(t.notice.title.clone()),
                        )
                        .when_some(detail, |el, d| {
                            el.child(
                                div()
                                    .id(("toast-detail", id))
                                    .max_h(u(if is_error { 200. } else { 160. }))
                                    .overflow_y_scroll()
                                    .text_size(u(13.))
                                    .text_color(if is_error { c.text.opacity(0.8) } else { c.muted })
                                    .whitespace_normal()
                                    .child(d),
                            )
                        })
                        .when(has_undo || !t.actions.is_empty(), |el| {
                            el.child(
                                h_flex()
                                    .pt(u(4.))
                                    .gap(u(6.))
                                    .when(has_undo, |el| {
                                        el.child(
                                            button(("toast-undo", id).into(), "Undo".into())
                                                .on_click(cx.listener(move |this, _, _, cx| this.undo(id, cx))),
                                        )
                                    })
                                    .children(t.actions.iter().enumerate().map(|(ix, a)| {
                                        let run = a.run.clone();
                                        button(ElementId::Name(format!("toast-a-{id}-{ix}").into()), a.label.clone()).on_click(cx.listener(
                                            move |this, _, window, cx| {
                                                this.dismiss(id, cx);
                                                run(window, cx);
                                            },
                                        ))
                                    })),
                            )
                        }),
                )
                .child(crate::shell_widgets::dismiss_button(("toast-x", id), cx).on_click(cx.listener(move |this, _, _, cx| this.dismiss(id, cx))))
        });
        let list: Vec<AnyElement> = cards.map(|c| c.into_any_element()).collect();
        Some(if errors { v_flex().w_full().gap(u(8.)).children(list).into_any_element() } else { v_flex().gap(u(8.)).items_end().children(list).into_any_element() })
    }
}

#[cfg(test)]
mod tests {
    use super::error_text;

    #[test]
    fn error_text_drops_git_prefixes() {
        assert_eq!(error_text("fatal: 'tickets' is already used by worktree at '/x'\n"), "'tickets' is already used by worktree at '/x'");
        assert_eq!(error_text("error: pathspec 'x' did not match\nhint: try"), "Pathspec 'x' did not match\nhint: try");
        assert_eq!(error_text("Nothing to do"), "Nothing to do");
    }
}
