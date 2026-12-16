//! The review's Conversation tab: the description, one readable timeline of threads and
//! verdicts, the merge box and the composer, with a rail of facts (checks, reviewers, assignees,
//! labels) on the right. Threads are drawn by `render_thread`, which the Files tab uses too.
//! OWNER: core agent.
use crate::markdown::markdown;
use crate::review_model::{Thread, Tone, check_look, verdict_look, when};
use crate::review_ui::*;
use crate::review_view::{ReviewView, Tab, icon_btn};
use crate::theme::{u, ui};
use gitnoob_core::forge::{ReviewComment, Verdict};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenu};
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};
use std::collections::HashSet;
use std::rc::Rc;

/// What drawing a thread needs to know, cheap to clone into the diff's annotation renderer.
#[derive(Clone)]
pub struct ThreadCtx {
    pub view: WeakEntity<ReviewView>,
    pub in_conversation: bool,
    pub gitlab: bool,
    pub me: Option<String>,
    pub replying: Option<i64>,
    pub reply_input: Entity<TextareaState>,
    pub unfolded: Rc<HashSet<i64>>,
    pub busy: bool,
    pub url: String,
}

impl ThreadCtx {
    pub fn of(view: &ReviewView, cx: &Context<ReviewView>, in_conversation: bool) -> Self {
        ThreadCtx {
            view: cx.entity().downgrade(),
            in_conversation,
            gitlab: view.gitlab,
            me: view.me.clone(),
            replying: view.replying,
            reply_input: view.reply_input.clone(),
            unfolded: Rc::new(view.unfolded.clone()),
            busy: view.acting.is_some(),
            url: view.url(),
        }
    }

    fn comment_url(&self, c: &ReviewComment) -> String {
        if self.url.is_empty() {
            String::new()
        } else if self.gitlab {
            format!("{}#note_{}", self.url, c.id)
        } else if c.kind == "diff" {
            format!("{}#discussion_r{}", self.url, c.id)
        } else {
            format!("{}#issuecomment-{}", self.url, c.id)
        }
    }
}

/// One thread: a settled one folds to a line; otherwise the root, its replies and a footer to
/// answer in.
pub fn render_thread(thread: &Thread, t: &ThreadCtx, cx: &mut App) -> AnyElement {
    let c = ui(cx);
    let root = &thread.root;
    let id = root.id;
    let settled = root.resolved;
    if settled && !t.unfolded.contains(&id) {
        let view = t.view.clone();
        let first = root.body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").to_string();
        return h_flex()
            .id(("thread-folded", id as u64))
            .gap(u(8.))
            .px(u(12.))
            .h(u(34.))
            .rounded(px(6.))
            .border_1()
            .border_color(c.border)
            .bg(c.bg)
            .cursor_pointer()
            .text_size(u(13.))
            .text_color(c.muted)
            .hover(|s| s.bg(c.hover))
            .child(ico("circle-check").size(u(14.)).text_color(c.success))
            .child("Settled")
            .child("·")
            .child(div().text_color(c.text).child(root.author.login.clone()))
            .child(div().flex_1().min_w_0().truncate().child(first))
            .when(!thread.replies.is_empty(), |el| el.child(format!("{} repl{}", thread.replies.len(), if thread.replies.len() == 1 { "y" } else { "ies" })))
            .child(ico("chevron-right").size(u(14.)))
            .on_click(move |_, _, cx| {
                view.update(cx, |v, cx| {
                    v.unfolded.insert(id);
                    cx.notify();
                })
                .ok();
            })
            .into_any_element();
    }

    let mut body = v_flex().rounded(px(6.)).border_1().border_color(if root.resolved { c.border } else { c.border }).bg(c.bg).overflow_hidden();
    body = body.child(comment_block(root, true, thread, t, cx));
    for reply in &thread.replies {
        body = body.child(div().border_t_1().border_color(c.border).child(comment_block(reply, false, thread, t, cx)));
    }
    // The footer: answer in the thread where the forge threads replies; elsewhere quote.
    let threaded = root.kind == "diff" || (t.gitlab && !thread.replies.is_empty());
    let view = t.view.clone();
    let footer = if t.replying == Some(id) {
        let send = {
            let view = view.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                view.update(cx, |v, cx| v.reply(id, window, cx)).ok();
            }
        };
        let cancel = {
            let view = view.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                view.update(cx, |v, cx| {
                    v.replying = None;
                    cx.notify();
                })
                .ok();
            }
        };
        v_flex()
            .gap(u(8.))
            .p(u(10.))
            .border_t_1()
            .border_color(c.border)
            .bg(c.sidebar)
            .child(Textarea::new(&t.reply_input).h(u(84.)))
            .child(
                h_flex()
                    .gap(u(8.))
                    .child(div().flex_1().text_size(u(12.)).text_color(c.placeholder).child("⌘↵ to send · Esc to cancel"))
                    .child(Button::new(("reply-cancel", id as u64)).small().ghost().label("Cancel").on_click(cancel))
                    .child(Button::new(("reply-send", id as u64)).small().primary().label("Reply").disabled(t.busy).on_click(send)),
            )
            .into_any_element()
    } else if threaded {
        let view = view.clone();
        h_flex()
            .id(("reply-open", id as u64))
            .px(u(12.))
            .h(u(36.))
            .border_t_1()
            .border_color(c.border)
            .bg(c.sidebar)
            .cursor_pointer()
            .text_size(u(13.))
            .text_color(c.placeholder)
            .hover(|s| s.text_color(c.text))
            .child("Reply…")
            .on_click(move |_, window, cx| {
                view.update(cx, |v, cx| v.start_reply(id, window, cx)).ok();
            })
            .into_any_element()
    } else {
        let body_text = root.body.clone();
        let view = view.clone();
        h_flex()
            .id(("quote-open", id as u64))
            .px(u(12.))
            .h(u(36.))
            .gap(u(6.))
            .border_t_1()
            .border_color(c.border)
            .bg(c.sidebar)
            .cursor_pointer()
            .text_size(u(13.))
            .text_color(c.placeholder)
            .hover(|s| s.text_color(c.text))
            .child(ico("quote").size(u(13.)))
            .child("Quote reply")
            .on_click(move |_, window, cx| {
                view.update(cx, |v, cx| v.quote(&body_text, window, cx)).ok();
            })
            .into_any_element()
    };
    body.child(footer).into_any_element()
}

fn comment_block(comment: &ReviewComment, is_root: bool, thread: &Thread, t: &ThreadCtx, cx: &mut App) -> AnyElement {
    let c = ui(cx);
    let id = comment.id;
    let name = if comment.author.name.is_empty() { comment.author.login.clone() } else { comment.author.name.clone() };
    let view = t.view.clone();
    let mine = t.me.as_deref() == Some(comment.author.login.as_str());
    let link = t.comment_url(comment);
    let body_md = comment.body.clone();
    let forge = if t.gitlab { "GitLab" } else { "GitHub" };
    let menu_button = icon_btn(("comment-menu", id as u64), "ellipsis", "More").dropdown_menu({
        let view = view.clone();
        let body_md = body_md.clone();
        let link = link.clone();
        move |menu: PopupMenu, _, _| {
            let menu = crate::shell_menu::menu(menu)
                .item(crate::shell_menu::item("Quote reply").icon(ico("quote")).on_click({
                    let view = view.clone();
                    let body = body_md.clone();
                    move |_, window, cx| {
                        view.update(cx, |v, cx| v.quote(&body, window, cx)).ok();
                    }
                }))
                .item(crate::shell_menu::item("Copy link").icon(ico("link")).disabled(link.is_empty()).on_click({
                    let link = link.clone();
                    move |_, _, cx| copy(link.clone(), cx)
                }))
                .item(crate::shell_menu::item("Copy markdown").icon(ico("copy")).on_click({
                    let body = body_md.clone();
                    move |_, _, cx| copy(body.clone(), cx)
                }))
                .item(crate::shell_menu::item(format!("Open on {forge}")).icon(ico("external-link")).disabled(link.is_empty()).on_click({
                    let link = link.clone();
                    move |_, _, cx| open_url(&link, cx)
                }));
            if mine {
                menu.separator().item(crate::shell_menu::item("Delete comment").icon(ico("trash-2")).danger().on_click({
                    let view = view.clone();
                    move |_, window, cx| {
                        view.update(cx, |v, cx| v.delete_comment(id, window, cx)).ok();
                    }
                }))
            } else {
                menu
            }
        }
    });
    let location = (is_root && t.in_conversation && comment.kind == "diff").then(|| (comment.path.clone().unwrap_or_default(), comment.line.unwrap_or(0)));
    let resolvable = is_root && comment.resolvable && !comment.thread.is_empty();
    let resolved = thread.root.resolved;
    v_flex()
        .px(u(14.))
        .py(u(12.))
        .gap(u(8.))
        .child(
            h_flex()
                .gap(u(8.))
                .min_w_0()
                .child(initials_avatar(&name, 24., cx))
                .child(div().text_size(u(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.text).child(comment.author.login.clone()))
                .child(div().text_size(u(12.5)).text_color(c.muted).child(when(&comment.created_at)))
                .when_some(location, |el, (path, line)| {
                    let view = view.clone();
                    let p = path.clone();
                    el.child(
                        div()
                            .id(("comment-loc", id as u64))
                            .min_w_0()
                            .cursor_pointer()
                            .child(mono_chip(format!("{path}:{line}"), cx).hover(|s| s.bg(c.selected)))
                            .on_click(move |_, _, cx| {
                                view.update(cx, |v, cx| v.reveal_file(p.clone(), cx)).ok();
                            }),
                    )
                })
                .when(comment.outdated, |el| el.child(pill("outdated", c.warning)))
                .child(div().flex_1())
                .when(resolvable, |el| {
                    let view = view.clone();
                    let root_id = thread.root.id;
                    el.child(
                        Button::new(("resolve", id as u64))
                            .small()
                            .ghost()
                            .icon(ico(if resolved { "circle-check" } else { "check" }))
                            .label(if resolved { "Settled" } else { "Resolve" })
                            .on_click(move |_, window, cx| {
                                view.update(cx, |v, cx| v.resolve_thread(root_id, !resolved, window, cx)).ok();
                            }),
                    )
                })
                .when(is_root && resolved && t.unfolded.contains(&thread.root.id), |el| {
                    let view = view.clone();
                    let root_id = thread.root.id;
                    el.child(icon_btn(("fold", id as u64), "chevron-up", "Fold").on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| {
                            v.unfolded.remove(&root_id);
                            cx.notify();
                        })
                        .ok();
                    }))
                })
                .child(menu_button),
        )
        .child(div().pl(u(32.)).child(if comment.body.trim().is_empty() {
            div().text_size(u(13.)).text_color(c.placeholder).child("(no text)").into_any_element()
        } else {
            markdown(("comment-body", id as u64), &comment.body).into_any_element()
        }))
        .into_any_element()
}

enum Item<'a> {
    Thread(&'a Thread),
    Verdict(&'a Verdict),
}

impl ReviewView {
    pub(crate) fn render_conversation(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let tctx = ThreadCtx::of(self, cx, true);

        // The timeline: conversation threads, diff threads and verdicts, by time.
        let verdicts: Vec<Verdict> = self.status.as_ref().map(|s| s.verdicts.clone()).unwrap_or_default();
        let mut items: Vec<(Option<i64>, Item)> = Vec::new();
        for t in self.folded.talk.iter().chain(self.folded.diff_threads()) {
            items.push((crate::review_model::parse_time(&t.root.created_at), Item::Thread(t)));
        }
        for v in &verdicts {
            if v.state == "commented" && v.body.trim().is_empty() {
                continue;
            }
            items.push((crate::review_model::parse_time(&v.submitted_at), Item::Verdict(v)));
        }
        items.sort_by_key(|(at, _)| at.unwrap_or(i64::MAX));

        let mut timeline = v_flex().gap(u(14.));
        if items.is_empty() {
            timeline = timeline.child(if self.loading.comments {
                v_flex().gap(u(8.)).child(skeleton_bar(260., cx)).child(skeleton_bar(180., cx)).into_any_element()
            } else {
                div().py(u(10.)).text_size(u(13.5)).text_color(c.muted).child("Nothing has been said yet.").into_any_element()
            });
        }
        for (_, item) in &items {
            match item {
                Item::Thread(t) => timeline = timeline.child(render_thread(t, &tctx, cx)),
                Item::Verdict(v) => timeline = timeline.child(verdict_line(v, cx)),
            }
        }

        let description = self.render_description(cx);
        let merge_box = self.render_merge_box(cx);
        let composer = self.render_composer(cx);
        let rail = self.render_rail(cx);

        div()
            .id("rv-conversation")
            .size_full()
            .overflow_y_scroll()
            .child({
                // A narrow pane puts the side rail (checks, reviewers, labels) under the
                // conversation instead of squeezing the conversation to a sliver.
                let narrow = self.width < 760.;
                let main = v_flex().flex_1().min_w_0().gap(u(18.)).child(description).child(timeline).child(merge_box).child(composer);
                if narrow {
                    v_flex().w_full().px(u(16.)).py(u(16.)).gap(u(24.)).child(main).child(rail).into_any_element()
                } else {
                    h_flex().items_start().w_full().max_w(u(1180.)).mx_auto().px(u(24.)).py(u(20.)).gap(u(28.)).child(main).child(rail).into_any_element()
                }
            })
            .into_any_element()
    }

    fn render_description(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        if self.editing {
            let saving = self.acting.as_deref() == Some("edit");
            return card(cx)
                .p(u(14.))
                .gap(u(10.))
                .child(crate::shell_widgets::text_input(&self.title_input))
                .child(Textarea::new(&self.body_input).h(u(220.)))
                .child(
                    h_flex()
                        .gap(u(8.))
                        .justify_end()
                        .child(Button::new("rv-edit-cancel").ghost().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.editing = false;
                            cx.notify();
                        })))
                        .child(Button::new("rv-edit-save").primary().label("Save").loading(saving).disabled(self.acting.is_some()).on_click(cx.listener(|this, _, window, cx| this.save_edit(window, cx)))),
                )
                .into_any_element();
        }
        let Some(detail) = self.detail.clone() else {
            return card(cx).p(u(16.)).gap(u(10.)).child(skeleton_bar(220., cx)).child(skeleton_bar(420., cx)).child(skeleton_bar(360., cx)).into_any_element();
        };
        let name = if detail.author.name.is_empty() { detail.author.login.clone() } else { detail.author.name.clone() };
        card(cx)
            .child(
                h_flex()
                    .gap(u(8.))
                    .px(u(14.))
                    .py(u(10.))
                    .border_b_1()
                    .border_color(c.border)
                    .bg(c.sidebar)
                    .rounded_t(px(6.))
                    .child(initials_avatar(&name, 24., cx))
                    .child(div().text_size(u(13.5)).font_weight(FontWeight::SEMIBOLD).child(detail.author.login.clone()))
                    .child(div().text_size(u(12.5)).text_color(c.muted).child(format!("opened this {}", when(&detail.created_at))))
                    .child(div().flex_1())
                    .child(icon_btn("rv-edit", "pencil", "Edit title and description").on_click(cx.listener(|this, _, window, cx| this.begin_edit(window, cx)))),
            )
            .child(div().px(u(16.)).py(u(14.)).child(if detail.body.trim().is_empty() {
                div().text_size(u(13.5)).text_color(c.muted).child("No description.").into_any_element()
            } else {
                markdown("rv-description", &detail.body).into_any_element()
            }))
            .into_any_element()
    }

    fn render_merge_box(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let (tone, title, detail) = self.summary();
        let color = tone_color(tone, cx);
        let open = self.folded.open_threads();
        let settled = self.settled();
        let draft = self.is_draft();
        let busy = self.acting.is_some();
        h_flex()
            .gap(u(12.))
            .px(u(16.))
            .py(u(14.))
            .rounded(px(6.))
            .border_1()
            .border_color(color.opacity(0.45))
            .bg(color.opacity(0.07))
            .child(
                div().flex_none().size(u(30.)).rounded_full().bg(color.opacity(0.18)).flex().items_center().justify_center().child(
                    ico(match tone {
                        Tone::Good => "git-merge",
                        Tone::Bad => "circle-alert",
                        Tone::Wait => "hourglass",
                        Tone::None => "git-pull-request",
                    })
                    .size(u(15.))
                    .text_color(color),
                ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(u(2.))
                    .child(div().text_size(u(14.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.text).child(title))
                    .when(!detail.is_empty(), |el| el.child(div().text_size(u(13.)).text_color(c.muted).child(detail)))
                    .when(open > 0, |el| el.child(div().text_size(u(13.)).text_color(c.warning).child(format!("{open} thread{} on the diff still open", if open == 1 { "" } else { "s" })))),
            )
            .when(!settled, |el| {
                if draft {
                    el.child(Button::new("rv-box-ready").primary().label("Mark ready").disabled(busy).on_click(cx.listener(|this, _, window, cx| this.set_draft_state(false, window, cx))))
                } else {
                    el.child(Button::new("rv-box-merge").primary().icon(ico("git-merge")).label("Merge…").disabled(busy).on_click(cx.listener(|_, _, window, cx| {
                        crate::review_dialogs::open_merge(cx.entity(), window, cx);
                    })))
                }
            })
            .into_any_element()
    }

    fn render_composer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let sending = self.acting.as_deref() == Some("comment");
        let me = self.me.clone().unwrap_or_else(|| "you".into());
        h_flex()
            .items_start()
            .gap(u(10.))
            .child(initials_avatar(&me, 28., cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(u(8.))
                    .child(Textarea::new(&self.talk_input).h(u(110.)))
                    .child(
                        h_flex()
                            .gap(u(8.))
                            .child(div().flex_1().text_size(u(12.)).text_color(c.placeholder).child("Markdown · ⌘↵ to send"))
                            .child(Button::new("rv-post").primary().icon(ico("send-horizontal")).label("Comment").loading(sending).disabled(self.acting.is_some()).on_click(cx.listener(|this, _, window, cx| this.post(window, cx)))),
                    ),
            )
            .into_any_element()
    }

    fn render_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let status = self.status.clone();
        let detail = self.detail.clone();
        let me = self.me.clone();
        let busy = self.acting.is_some();

        // Checks.
        let checks_line = match &status {
            None if self.loading.status => "Asking how the checks stand…".to_string(),
            None => "The forge did not say".to_string(),
            Some(s) if s.checks.is_empty() => "No checks ran".to_string(),
            Some(s) => {
                let failed = s.checks.iter().filter(|k| k.state == "failure").count();
                let pending = s.checks.iter().filter(|k| k.state == "pending").count();
                if failed > 0 {
                    format!("{failed} of {} failed", s.checks.len())
                } else if pending > 0 {
                    format!("{pending} still running")
                } else {
                    format!("All {} checks passed", s.checks.len())
                }
            }
        };
        let look = check_look(status.as_ref().map(|s| s.checks_state.as_str()).unwrap_or(""));
        let checks_card = h_flex()
            .id("rv-rail-checks")
            .gap(u(10.))
            .px(u(12.))
            .py(u(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(c.border)
            .cursor_pointer()
            .hover(|s| s.bg(c.hover))
            .child(ico_path(look.icon).size(u(15.)).text_color(tone_color(look.tone, cx)))
            .child(div().flex_1().text_size(u(13.5)).child(checks_line))
            .child(ico("chevron-right").size(u(14.)).text_color(c.muted))
            .on_click(cx.listener(|this, _, _, cx| this.select_tab(Tab::Checks, cx)));

        let edit_btn = |id: &'static str, which: crate::review_dialogs::People, cx: &mut Context<Self>| {
            icon_btn(id, "pencil", "Edit").disabled(busy).on_click(cx.listener(move |_, _, window, cx| crate::review_dialogs::open_people(cx.entity(), which, window, cx))).into_any_element()
        };
        let reviewers_edit = edit_btn("rv-edit-reviewers", crate::review_dialogs::People::Reviewers, cx);
        let assignees_edit = edit_btn("rv-edit-assignees", crate::review_dialogs::People::Assignees, cx);
        let labels_edit = icon_btn("rv-edit-labels", "pencil", "Edit").disabled(busy).on_click(cx.listener(|_, _, window, cx| crate::review_dialogs::open_labels(cx.entity(), window, cx))).into_any_element();
        let section = |title: &'static str, edit: Option<AnyElement>| {
            h_flex().h(u(28.)).child(div().flex_1().child(heading(title, cx))).children(edit)
        };
        // Reviewers: the requested, plus anyone who left a verdict.
        let verdicts: Vec<Verdict> = status.as_ref().map(|s| s.verdicts.clone()).unwrap_or_default();
        let mut reviewers: Vec<(String, String, Option<String>)> = Vec::new();
        if let Some(d) = &detail {
            for p in &d.reviewers {
                reviewers.push((p.login.clone(), p.name.clone(), None));
            }
        }
        for v in &verdicts {
            match reviewers.iter_mut().find(|r| r.0 == v.author.login) {
                Some(r) => r.2 = Some(v.state.clone()),
                None => reviewers.push((v.author.login.clone(), v.author.name.clone(), Some(v.state.clone()))),
            }
        }
        let reviewer_rows = reviewers.iter().enumerate().map(|(ix, (login, name, verdict))| {
            let look = verdict.as_deref().map(verdict_look);
            let can_rerequest = verdict.is_some() && me.as_deref() != Some(login.as_str());
            let who = login.clone();
            h_flex()
                .gap(u(8.))
                .h(u(30.))
                .child(initials_avatar(if name.is_empty() { login } else { name }, 22., cx))
                .child(div().flex_1().min_w_0().truncate().text_size(u(13.5)).child(login.clone()))
                .child(match look {
                    Some(l) => ico_path(l.icon).size(u(14.)).text_color(tone_color(l.tone, cx)).into_any_element(),
                    None => div().text_size(u(12.)).text_color(c.muted).child("waiting").into_any_element(),
                })
                .when(can_rerequest, |el| {
                    el.child(icon_btn(("rv-rerequest", ix), "rotate-ccw", "Ask them to look again").disabled(busy).on_click(cx.listener(move |this, _, window, cx| this.rerequest(who.clone(), window, cx))))
                })
        });
        let assignees: Vec<(String, String)> = detail.as_ref().map(|d| d.assignees.iter().map(|p| (p.login.clone(), p.name.clone())).collect()).unwrap_or_default();
        let labels = detail.as_ref().map(|d| d.labels.clone()).unwrap_or_default();
        let approvals = status.as_ref().filter(|s| s.approvals_required > 0).map(|s| (s.approvals, s.approvals_required));

        let dark = c.text;
        let url = self.url();
        let forge = self.forge_name();

        let narrow = self.width < 760.;
        v_flex()
            .flex_none()
            .when(narrow, |el| el.w_full())
            .when(!narrow, |el| el.w(u(280.)))
            .gap(u(18.))
            .child(checks_card)
            .when_some(approvals, |el, (have, need)| {
                el.child(h_flex().gap(u(8.)).text_size(u(13.5)).child(ico("thumbs-up").size(u(14.)).text_color(if have >= need { c.success } else { c.warning })).child(format!("{have} of {need} approvals")))
            })
            .child(
                v_flex()
                    .gap(u(2.))
                    .child(section("Reviewers", Some(reviewers_edit)))
                    .when(reviewers.is_empty(), |el| el.child(div().text_size(u(13.)).text_color(c.muted).child("Nobody has been asked yet.")))
                    .children(reviewer_rows),
            )
            .child(
                v_flex()
                    .gap(u(2.))
                    .child(section("Assignees", Some(assignees_edit)))
                    .when(assignees.is_empty(), |el| el.child(div().text_size(u(13.)).text_color(c.muted).child("Nobody owns this yet.")))
                    .children(assignees.iter().map(|(login, name)| {
                        h_flex().gap(u(8.)).h(u(30.)).child(initials_avatar(if name.is_empty() { login } else { name }, 22., cx)).child(div().text_size(u(13.5)).child(login.clone()))
                    })),
            )
            .child(
                v_flex()
                    .gap(u(6.))
                    .child(section("Labels", Some(labels_edit)))
                    .when(labels.is_empty(), |el| el.child(div().text_size(u(13.)).text_color(c.muted).child("None.")))
                    .child(h_flex().flex_wrap().gap(u(6.)).children(labels.iter().map(|l| label_chip(&l.name, &l.color, dark)))),
            )
            .child(
                v_flex()
                    .gap(u(6.))
                    .pt(u(4.))
                    .border_t_1()
                    .border_color(c.border)
                    .text_size(u(13.))
                    .text_color(c.muted)
                    .pt(u(12.))
                    .when_some(detail.as_ref().and_then(|d| d.milestone.clone()), |el, m| el.child(fact("milestone", m, cx)))
                    .when_some(detail.as_ref(), |el, d| el.child(fact("message-square", format!("{} comment{}", d.comments, if d.comments == 1 { "" } else { "s" }), cx)))
                    .child(fact("list-checks", format!("{} open · {} settled", self.folded.open_threads(), self.folded.resolved_threads()), cx))
                    .when_some(detail.as_ref(), |el, d| el.child(fact("clock", format!("Updated {}", when(&d.updated_at)), cx)))
                    .when(!url.is_empty(), |el| {
                        el.child(
                            h_flex()
                                .id("rv-rail-open")
                                .gap(u(8.))
                                .cursor_pointer()
                                .text_color(c.match_fg)
                                .hover(|s| s.text_color(c.text))
                                .child(ico("external-link").size(u(13.)))
                                .child(format!("View on {forge}"))
                                .on_click(move |_, _, cx| open_url(&url, cx)),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn fact(icon: &str, text: impl Into<SharedString>, cx: &App) -> Div {
    h_flex().gap(u(8.)).child(ico(icon).size(u(13.)).text_color(ui(cx).placeholder)).child(text.into())
}

/// A label in the forge's color: 18% fill, 60% border, the theme's text.
pub fn label_chip(name: &str, color: &str, text: Hsla) -> Div {
    let tint = parse_hex(color).unwrap_or(hsla(0., 0., 0.5, 1.));
    h_flex()
        .gap(u(5.))
        .px(u(8.))
        .h(u(22.))
        .rounded(px(11.))
        .bg(tint.opacity(0.18))
        .border_1()
        .border_color(tint.opacity(0.6))
        .text_color(text)
        .text_size(u(12.))
        .child(ico("tag").size(u(11.)).text_color(tint))
        .child(name.to_string())
}

pub fn parse_hex(color: &str) -> Option<Hsla> {
    let hex = color.trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    u32::from_str_radix(hex, 16).ok().map(|v| rgb(v).into())
}

fn verdict_line(v: &Verdict, cx: &mut App) -> AnyElement {
    let c = ui(cx);
    let look = verdict_look(&v.state);
    let name = if v.author.name.is_empty() { v.author.login.clone() } else { v.author.name.clone() };
    let color = tone_color(look.tone, cx);
    v_flex()
        .gap(u(6.))
        .child(
            h_flex()
                .gap(u(8.))
                .text_size(u(13.5))
                .child(div().size(u(24.)).rounded_full().bg(color.opacity(0.16)).flex().items_center().justify_center().child(ico_path(look.icon).size(u(13.)).text_color(color)))
                .child(initials_avatar(&name, 20., cx))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(v.author.login.clone()))
                .child(div().text_color(c.muted).child(look.label))
                .when(!v.submitted_at.is_empty(), |el| el.child(div().text_size(u(12.5)).text_color(c.muted).child(when(&v.submitted_at)))),
        )
        .when(!v.body.trim().is_empty(), |el| {
            el.child(div().ml(u(32.)).pl(u(12.)).border_l_2().border_color(c.border).child(markdown(SharedString::from(format!("verdict-{}-{}", v.author.login, v.submitted_at)), &v.body)))
        })
        .into_any_element()
}

