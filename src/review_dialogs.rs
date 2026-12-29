//! The review page's dialogs: finishing a review (the verdict), merging, editing reviewers /
//! assignees / labels, and creating a pull / merge request (also opened from elsewhere:
//! `open_create(project, source, window, cx)`). After a merge, `offer_cleanup` tidies up and
//! offers the merged branch for deletion with an undo. OWNER: core agent.
use crate::project::Project;
use crate::review_model::Tone;
use crate::review_ui::*;
use crate::review_view::{HEAD_MOVED, ReviewView};
use crate::theme::{u, ui};
use crate::views::{CenterItem, Notice};
use gitnoob_core::commands;
use gitnoob_core::config::ForgeKind;
use gitnoob_core::forge::{Label, Member};
use gitnoob_core::review::{BranchSize, DraftCommit};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenu};
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

// --- finish review ------------------------------------------------------------------------

struct FinishDialog {
    view: Entity<ReviewView>,
    summary: Entity<TextareaState>,
}

impl Render for FinishDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let v = self.view.read(cx);
        let pending = v.pending.len();
        let me = v.me.clone();
        let mine: Vec<_> = v.comments.iter().filter(|c| Some(&c.author.login) == me.as_ref()).collect();
        let newest = mine.iter().map(|c| c.created_at.clone()).max();
        let my_verdict = v.status.as_ref().and_then(|s| s.verdicts.iter().find(|x| Some(&x.author.login) == me.as_ref()).cloned());
        let open = v.folded.open_threads();
        let has_text = !self.summary.read(cx).value().trim().is_empty();
        let send = |event: &'static str| {
            let view = self.view.clone();
            let summary = self.summary.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let body = summary.read(cx).value().to_string();
                window.close_dialog(cx);
                view.update(cx, |v, cx| v.verdict(event, body, window, cx));
            }
        };
        v_flex()
            .gap(u(12.))
            .when(pending > 0, |el| el.child(notice_bar(format!("{pending} remark{} waiting on the diff — the verdict is what sends them.", if pending == 1 { "" } else { "s" }), Tone::Wait, cx)))
            .when(!mine.is_empty(), |el| {
                el.child(div().text_size(u(13.)).text_color(c.muted).child(format!(
                    "You have already sent {} remark{}{}",
                    mine.len(),
                    if mine.len() == 1 { "" } else { "s" },
                    newest.map(|n| format!(" · the newest {}", crate::review_model::when(&n))).unwrap_or_default()
                )))
            })
            .when_some(my_verdict, |el, verdict| {
                let look = crate::review_model::verdict_look(&verdict.state);
                el.child(div().text_size(u(13.)).text_color(c.muted).child(format!("You already {} this review. Sending another replaces it.", look.label)))
            })
            .when(open > 0, |el| el.child(div().text_size(u(13.)).text_color(c.warning).child(format!("{open} thread{} on the diff {} still open.", if open == 1 { "" } else { "s" }, if open == 1 { "is" } else { "are" }))))
            .child(Textarea::new(&self.summary).h(u(140.)))
            .child(
                h_flex()
                    .gap(u(8.))
                    .child(Button::new("fin-close").ghost().label("Close").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(div().flex_1())
                    .child(Button::new("fin-comment").outline().label("Send without a verdict").disabled(!has_text && pending == 0).on_click(send("comment")))
                    .child(Button::new("fin-changes").outline().icon(ico("x")).label("Request changes").on_click(send("request_changes")))
                    .child(Button::new("fin-approve").primary().icon(ico("check")).label("Approve").on_click(send("approve"))),
            )
    }
}

/// The "Review" button: summary, verdict, and the held-back remarks with it.
pub fn open_finish(view: Entity<ReviewView>, window: &mut Window, cx: &mut App) {
    let summary = cx.new(|cx| TextareaState::new(window, cx).placeholder("Leave a summary (optional)… Markdown works."));
    let dialog = cx.new(|cx| {
        cx.observe(&summary, |_, _, cx| cx.notify()).detach();
        FinishDialog { view, summary: summary.clone() }
    });
    let focus = summary.clone();
    let first = std::cell::Cell::new(true);
    window.open_dialog(cx, move |d, window, cx| {
        if first.replace(false) {
            focus.update(cx, |s, cx| s.focus(window, cx));
        }
        d.title("Finish your review").w(px(640.)).child(dialog.clone())
    });
}

// --- merge --------------------------------------------------------------------------------

struct MergeDialog {
    view: Entity<ReviewView>,
    methods: Option<Vec<String>>,
    method: String,
    delete_branch: bool,
    busy: bool,
    error: Option<String>,
}

impl MergeDialog {
    fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.view.read(cx).fixture {
            self.error = Some("Not merged: this is the dev fixture.".into());
            cx.notify();
            return;
        }
        let (number, sha) = {
            let v = self.view.read(cx);
            let sha = v.detail.as_ref().map(|d| d.head_sha.clone()).filter(|s| !s.is_empty()).or(v.review.as_ref().map(|r| r.head_sha.clone()));
            (v.number, sha)
        };
        let method = self.method.clone();
        let delete = self.delete_branch;
        self.busy = true;
        self.error = None;
        cx.notify();
        let project = self.view.read(cx).project.clone();
        let task = project.read(cx).call(cx, move |s| commands::forge_merge_review(s, number, None, Some(method), Some(delete), sha));
        let view = self.view.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(note) => {
                        window.close_dialog(cx);
                        view.update(cx, |v, cx| v.after_merge(note, delete, window, cx));
                    }
                    Err(e) => {
                        if e.contains(HEAD_MOVED) {
                            view.update(cx, |v, cx| v.load_all(cx));
                        } else {
                            view.update(cx, |v, cx| v.load_status(cx));
                        }
                        this.error = Some(e);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for MergeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let v = self.view.read(cx);
        let (tone, title, detail) = v.summary();
        let (source, target) = v.detail.as_ref().map(|d| (d.source_branch.clone(), d.target_branch.clone())).unwrap_or_default();
        let commits = v.commits.len();
        let fork = v.review.as_ref().and_then(|r| r.source.as_ref()).is_some_and(|s| s.is_fork);
        let gitlab = v.gitlab;
        let all = [
            ("merge", "Merge commit", "Every commit stays, joined by a merge commit."),
            ("squash", "Squash and merge", "The commits become one on the target."),
            ("rebase", "Rebase and merge", "The commits are replayed onto the target, no merge commit."),
        ];
        let allowed: Vec<&(&str, &str, &str)> = all
            .iter()
            .filter(|(m, _, _)| !(gitlab && *m == "rebase"))
            .filter(|(m, _, _)| self.methods.as_ref().is_none_or(|ms| ms.is_empty() || ms.iter().any(|x| x == m)))
            .collect();
        let mono = cx.theme().mono_font_family.clone();
        v_flex()
            .gap(u(14.))
            .child(
                h_flex()
                    .gap(u(10.))
                    .child(ico("git-merge").size(u(16.)).text_color(tone_color(tone, cx)))
                    .child(v_flex().child(div().text_size(u(14.)).text_color(c.text).child(title)).when(!detail.is_empty(), |el| el.child(div().text_size(u(12.5)).text_color(c.muted).child(detail)))),
            )
            .child(
                h_flex()
                    .gap(u(6.))
                    .text_size(u(13.))
                    .text_color(c.muted)
                    .child(div().font_family(mono.clone()).text_color(c.text).child(source.clone()))
                    .child("goes into")
                    .child(div().font_family(mono).text_color(c.text).child(target))
                    .child(format!("· {commits} commit{}", if commits == 1 { "" } else { "s" })),
            )
            .child(v_flex().gap(u(6.)).children(allowed.into_iter().map(|(m, label, desc)| {
                let selected = self.method == *m;
                let m = m.to_string();
                h_flex()
                    .id(SharedString::from(format!("merge-{m}")))
                    .gap(u(10.))
                    .px(u(12.))
                    .py(u(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if selected { c.accent } else { c.border })
                    .bg(if selected { c.accent_soft } else { transparent_black() })
                    .cursor_pointer()
                    .child(div().size(u(14.)).rounded_full().border_1().border_color(if selected { c.accent } else { c.muted }).flex().items_center().justify_center().when(selected, |el| el.child(div().size(u(7.)).rounded_full().bg(c.accent))))
                    .child(v_flex().child(div().text_size(u(14.)).text_color(c.text).child(*label)).child(div().text_size(u(12.5)).text_color(c.muted).child(*desc)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.method = m.clone();
                        cx.notify();
                    }))
            })))
            .when(!fork, |el| {
                el.child(Checkbox::new("merge-delete").checked(self.delete_branch).label(format!("Delete {source} afterwards")).on_click(cx.listener(|this, checked: &bool, _, cx| {
                    this.delete_branch = *checked;
                    cx.notify();
                })))
            })
            .when_some(self.error.clone(), |el, e| el.child(notice_bar(e, Tone::Bad, cx)))
            .child(
                h_flex()
                    .gap(u(8.))
                    .justify_end()
                    .child(Button::new("merge-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("merge-go").primary().icon(ico("git-merge")).label("Merge").loading(self.busy).on_click(cx.listener(|this, _, window, cx| this.run(window, cx)))),
            )
    }
}

pub fn open_merge(view: Entity<ReviewView>, window: &mut Window, cx: &mut App) {
    // Deferred: the page's own buttons open it, while the page is being updated and cannot be read.
    window.defer(cx, move |window, cx| show_merge(view, window, cx));
}

fn show_merge(view: Entity<ReviewView>, window: &mut Window, cx: &mut App) {
    let number = view.read(cx).number;
    let gitlab = view.read(cx).gitlab;
    let dialog = cx.new(|_| MergeDialog { view: view.clone(), methods: None, method: "merge".into(), delete_branch: false, busy: false, error: None });
    let project = view.read(cx).project.clone();
    let task = project.read(cx).call(cx, |s| commands::forge_repo_info(s));
    let weak = dialog.downgrade();
    cx.spawn(async move |cx| {
        if let Ok(info) = task.await {
            weak.update(cx, |d, cx| {
                let first = ["merge", "squash", "rebase"].into_iter().find(|m| !(gitlab && *m == "rebase") && (info.merge_methods.is_empty() || info.merge_methods.iter().any(|x| x == m)));
                if let Some(m) = first {
                    d.method = m.into();
                }
                d.methods = Some(info.merge_methods);
                cx.notify();
            })
            .ok();
        }
    })
    .detach();
    let title = format!("Merge {}", review_ref(number, gitlab));
    window.open_dialog(cx, move |d, _, _| d.title(title.clone()).w(px(580.)).child(dialog.clone()));
}

/// After a merge from here: fetch, step onto the trunk when the setting says so, and offer the
/// merged branch for deletion, with an undo.
pub fn offer_cleanup(view: &mut ReviewView, _deleted_on_forge: bool, cx: &mut Context<ReviewView>) {
    let Some(source) = view.detail.as_ref().map(|d| d.source_branch.clone()) else { return };
    let head = view.detail.as_ref().map(|d| d.head_sha.clone());
    let from = view.review.as_ref().and_then(|r| r.source.as_ref()).map(|s| gitnoob_core::review::ReviewFrom { fork: s.is_fork, repo: Some(s.owner.clone()) });
    let from = from.map(|mut f| {
        f.repo = view.review.as_ref().and_then(|r| r.source.as_ref()).map(|s| s.full_name.clone());
        f
    });
    let project = view.project.clone();
    project.update(cx, |p, cx| {
        p.op(
            "Tidying up after the merge…",
            move |s| {
                let remote = gitnoob_core::rt::block_on(gitnoob_core::forge::status(s)).remote;
                commands::review_after_merge(s, source, head, remote, from)
            },
            |p, result, cx| {
                let Ok(after) = result else { return };
                if !after.message.is_empty() {
                    p.notify(Notice::info(after.message.clone()), cx);
                }
                if let (Some(branch), Some(sha)) = (after.branch.clone(), after.sha.clone()) {
                    offer_delete(cx.entity(), branch, sha, cx);
                }
            },
            cx,
        )
    });
}

fn offer_delete(project: Entity<Project>, branch: String, sha: String, cx: &mut App) {
    let title = format!("Delete the branch {branch}?");
    // Weak: a toast that stays up must not keep a closed tab's project alive.
    let project = project.downgrade();
    let run: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |_, cx| {
        let (b, s) = (branch.clone(), sha.clone());
        let Some(project) = project.upgrade() else { return };
        project.update(cx, |p, cx| {
            p.op(
                "Deleting the branch…",
                move |st| commands::review_delete_merged(st, b, s),
                {
                    let (branch, sha) = (branch.clone(), sha.clone());
                    move |p, r, cx| {
                        if r.is_ok() {
                            let project = cx.entity().downgrade();
                            let undo: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |_, cx| {
                                let (b, s) = (branch.clone(), sha.clone());
                                let Some(project) = project.upgrade() else { return };
                                project.update(cx, |p, cx| p.op("Restoring the branch…", move |st| commands::review_restore_branch(st, b, s), |_, _, _| {}, cx));
                            });
                            crate::shell_toasts::offer(cx, "Deleted the branch", vec![("Undo", undo)]);
                            let _ = p;
                        }
                    }
                },
                cx,
            )
        });
    });
    let keep: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(|_, _| {});
    crate::shell_toasts::offer(cx, title, vec![("Delete it", run), ("Keep it", keep)]);
}

// --- people -------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum People {
    Reviewers,
    Assignees,
}

/// A searchable list of the project's members with the chosen ones ticked. Used by the people
/// editor and the create dialog.
pub struct PeoplePicker {
    pub chosen: Vec<Member>,
    members: Option<Result<Vec<Member>, String>>,
    pub(crate) search: Entity<InputState>,
    highlight: usize,
    /// In a form: the list shows only while something is typed, and goes away once somebody
    /// is picked.
    compact: bool,
    /// The account the token belongs to, for "Assign to me".
    me: Me,
    _sub: Subscription,
}

enum Me {
    /// Not offered here, or the forge would not say.
    Unknown,
    Asking,
    Known(Member),
}

impl PeoplePicker {
    /// `assign_me` adds the "Assign to me" button.
    pub fn new(project: &Entity<Project>, chosen: Vec<Member>, assign_me: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Esc empties the search before it closes the dialog.
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find someone…").clean_on_escape());
        let sub = cx.subscribe_in(&search, window, |this: &mut Self, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                this.highlight = 0;
                cx.notify();
            }
            InputEvent::PressEnter { .. } if this.list_shown(cx) => {
                if let Some(m) = this.matches(cx).get(this.highlight).cloned() {
                    this.pick(m, window, cx);
                }
            }
            _ => {}
        });
        #[cfg(debug_assertions)]
        if std::env::var_os("GITNOOB_REVIEW_FIXTURE").is_some() {
            let member = |id, login: &str, name: &str| Member { id, login: login.into(), name: name.into() };
            let all = vec![member(1, "robin", "Robin Jansen"), member(2, "marco", "Marco de Vries"), member(3, "martijn", "Martijn"), member(4, "sanne", "Sanne de Vries")];
            let me = if assign_me { Me::Known(member(1, "robin", "robin")) } else { Me::Unknown };
            return PeoplePicker { chosen, members: Some(Ok(all)), search, highlight: 0, compact: false, me, _sub: sub };
        }
        let task = project.read(cx).call(cx, |s| commands::forge_members(s));
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| {
                this.members = Some(r);
                cx.notify();
            })
            .ok();
        })
        .detach();
        if assign_me {
            let task = project.read(cx).call(cx, |s| commands::forge_me(s));
            cx.spawn(async move |this, cx| {
                let r = task.await;
                this.update(cx, |this, cx| {
                    this.me = match r {
                        Ok(me) => Me::Known(Member { id: me.id, name: me.login.clone(), login: me.login }),
                        Err(_) => Me::Unknown,
                    };
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        PeoplePicker { chosen, members: None, search, highlight: 0, compact: false, me: if assign_me { Me::Asking } else { Me::Unknown }, _sub: sub }
    }

    /// The picker as a field of a form.
    fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    fn list_shown(&self, cx: &App) -> bool {
        !self.compact || !self.search.read(cx).value().trim().is_empty()
    }

    fn matches(&self, cx: &App) -> Vec<Member> {
        let q = self.search.read(cx).value().to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let Some(Ok(all)) = &self.members else { return Vec::new() };
        all.iter()
            .filter(|m| {
                let hay = format!("{} {}", m.login, m.name).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .cloned()
            .collect()
    }

    fn toggle(&mut self, m: Member, cx: &mut Context<Self>) {
        if let Some(at) = self.chosen.iter().position(|x| x.login == m.login) {
            self.chosen.remove(at);
        } else {
            self.chosen.push(m);
        }
        cx.notify();
    }

    /// Somebody picked from the list. In a form that also ends the search, which hides the list;
    /// the field keeps the focus for the next name.
    fn pick(&mut self, m: Member, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle(m, cx);
        if self.compact {
            self.highlight = 0;
            self.search.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
        }
    }

    fn assign_me(&mut self, cx: &mut Context<Self>) {
        let Me::Known(me) = &self.me else { return };
        // The member list knows their real name.
        let known = self.members.as_ref().and_then(|r| r.as_ref().ok()).and_then(|all| all.iter().find(|m| m.login == me.login).cloned());
        let me = known.unwrap_or_else(|| me.clone());
        if !self.chosen.iter().any(|x| x.login == me.login) {
            self.toggle(me, cx);
        }
    }
}

impl Render for PeoplePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let matches = self.matches(cx);
        let chosen = self.chosen.clone();
        let show_list = self.list_shown(cx);
        let offer_me = match &self.me {
            Me::Unknown => false,
            Me::Asking => true,
            Me::Known(me) => !chosen.iter().any(|m| m.login == me.login),
        };
        v_flex()
            .gap(u(8.))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let n = this.matches(cx).len().max(1);
                match ev.keystroke.key.as_str() {
                    "down" => this.highlight = (this.highlight + 1) % n,
                    "up" => this.highlight = (this.highlight + n - 1) % n,
                    _ => return,
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(u(6.))
                    .min_h(u(28.))
                    .when(chosen.is_empty() && !offer_me, |el| el.child(div().text_size(u(13.)).text_color(c.muted).child("No one yet")))
                    .children(chosen.into_iter().enumerate().map(|(ix, m)| {
                        h_flex()
                            .gap(u(6.))
                            .pl(u(3.))
                            .pr(u(6.))
                            .h(u(26.))
                            .rounded(px(13.))
                            .bg(c.elevated)
                            .child(initials_avatar(if m.name.is_empty() { &m.login } else { &m.name }, 20., cx))
                            .child(div().text_size(u(13.)).child(m.login.clone()))
                            .child(div().id(("chip-x", ix)).cursor_pointer().text_color(c.muted).hover(move |s| s.text_color(c.text)).child(ico("x").size(u(12.))).on_click(cx.listener(move |this, _, _, cx| this.toggle(m.clone(), cx))))
                    }))
                    .when(offer_me, |el| {
                        el.child(
                            Button::new("assign-me")
                                .outline()
                                .small()
                                .icon(ico("circle-user"))
                                .label("Assign to me")
                                .disabled(matches!(self.me, Me::Asking))
                                .on_click(cx.listener(|this, _, _, cx| this.assign_me(cx))),
                        )
                    }),
            )
            .child(crate::shell_widgets::text_input(&self.search))
            .when(show_list, |el| el.child(
                div().id("people-list").map(|el| if self.compact { el.max_h(u(164.)) } else { el.h(u(240.)) }).overflow_y_scroll().rounded(px(6.)).border_1().border_color(c.border).child(match &self.members {
                    None => div().p(u(12.)).text_size(u(13.)).text_color(c.muted).child("Asking the forge who is on this project…").into_any_element(),
                    Some(Err(e)) => div().p(u(12.)).child(notice_bar(e.clone(), Tone::Bad, cx)).into_any_element(),
                    Some(Ok(_)) if matches.is_empty() => div().p(u(12.)).text_size(u(13.)).text_color(c.muted).child("Nobody matches that.").into_any_element(),
                    Some(Ok(_)) => v_flex()
                        .children(matches.into_iter().enumerate().map(|(ix, m)| {
                            let on = self.chosen.iter().any(|x| x.login == m.login);
                            let hi = ix == self.highlight;
                            h_flex()
                                .id(("person", ix))
                                .gap(u(8.))
                                .px(u(10.))
                                .h(u(32.))
                                .cursor_pointer()
                                .bg(if hi { c.hover } else { transparent_black() })
                                .child(div().w(u(14.)).child(if on { ico("check").size(u(14.)).text_color(c.accent).into_any_element() } else { div().into_any_element() }))
                                .child(initials_avatar(if m.name.is_empty() { &m.login } else { &m.name }, 22., cx))
                                .child(div().text_size(u(13.5)).text_color(c.text).child(m.login.clone()))
                                .child(div().flex_1().min_w_0().truncate().text_size(u(12.5)).text_color(c.muted).child(m.name.clone()))
                                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                    if *hovered && this.highlight != ix {
                                        this.highlight = ix;
                                        cx.notify();
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| this.pick(m.clone(), window, cx)))
                        }))
                        .into_any_element(),
                }),
            ))
    }
}

struct PeopleDialog {
    view: Entity<ReviewView>,
    which: People,
    picker: Entity<PeoplePicker>,
    already: Vec<String>,
}

impl Render for PeopleDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        v_flex()
            .gap(u(12.))
            .when(!self.already.is_empty(), |el| {
                el.child(div().text_size(u(13.)).text_color(c.muted).child(format!("Already read it: {}. Ask them again by adding them below.", self.already.join(", "))))
            })
            .child(self.picker.clone())
            .child(
                h_flex()
                    .gap(u(8.))
                    .justify_end()
                    .child(Button::new("people-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("people-save").primary().label("Save").on_click(cx.listener(|this, _, window, cx| {
                        let chosen = this.picker.read(cx).chosen.clone();
                        let which = this.which;
                        let view = this.view.clone();
                        window.close_dialog(cx);
                        view.update(cx, |v, cx| {
                            // Both lists go every time; people the member list does not know keep id 0.
                            let as_members = |ps: &[gitnoob_core::forge::Person]| ps.iter().map(|p| Member { id: 0, login: p.login.clone(), name: p.name.clone() }).collect::<Vec<_>>();
                            let d = v.detail.clone();
                            let (assignees, reviewers) = match which {
                                People::Assignees => (chosen, d.as_ref().map(|d| as_members(&d.reviewers)).unwrap_or_default()),
                                People::Reviewers => (d.as_ref().map(|d| as_members(&d.assignees)).unwrap_or_default(), chosen),
                            };
                            v.set_people(assignees, reviewers, window, cx);
                        });
                    }))),
            )
    }
}

pub fn open_people(view: Entity<ReviewView>, which: People, window: &mut Window, cx: &mut App) {
    // Deferred: the page's own buttons open it, while the page is being updated and cannot be read.
    window.defer(cx, move |window, cx| show_people(view, which, window, cx));
}

fn show_people(view: Entity<ReviewView>, which: People, window: &mut Window, cx: &mut App) {
    let (project, chosen, already) = {
        let v = view.read(cx);
        let d = v.detail.clone();
        let people = match which {
            People::Reviewers => d.as_ref().map(|d| d.reviewers.clone()).unwrap_or_default(),
            People::Assignees => d.as_ref().map(|d| d.assignees.clone()).unwrap_or_default(),
        };
        let chosen: Vec<Member> = people.iter().map(|p| Member { id: 0, login: p.login.clone(), name: p.name.clone() }).collect();
        let already: Vec<String> = if which == People::Reviewers {
            v.status.as_ref().map(|s| s.verdicts.iter().map(|x| x.author.login.clone()).filter(|l| !chosen.iter().any(|c| &c.login == l)).collect()).unwrap_or_default()
        } else {
            Vec::new()
        };
        (v.project.clone(), chosen, already)
    };
    let picker = cx.new(|cx| PeoplePicker::new(&project, chosen, which == People::Assignees, window, cx));
    // Known members replace the id-0 placeholders once the list arrives, so saving sends ids.
    let dialog = cx.new(|_| PeopleDialog { view, which, picker: picker.clone(), already });
    let first = std::cell::Cell::new(true);
    let title = if which == People::Reviewers { "Reviewers" } else { "Assignees" };
    window.open_dialog(cx, move |d, window, cx| {
        if first.replace(false) {
            let search = picker.read(cx).search.clone();
            search.update(cx, |s, cx| s.focus(window, cx));
        }
        // ↵ picks a person; the dialog would take it as "done" and close without saving.
        d.title(title).w(px(520.)).on_ok(|_, _, _| false).child(dialog.clone())
    });
}

// --- labels -------------------------------------------------------------------------------

struct LabelsDialog {
    view: Entity<ReviewView>,
    known: Option<Vec<Label>>,
    chosen: Vec<String>,
}

impl Render for LabelsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let text = c.text;
        v_flex()
            .gap(u(12.))
            .child(match &self.known {
                None => div().text_size(u(13.)).text_color(c.muted).child("Reading the project's labels…").into_any_element(),
                Some(list) if list.is_empty() => div().text_size(u(13.)).text_color(c.muted).child("This project has no labels.").into_any_element(),
                Some(list) => h_flex()
                    .flex_wrap()
                    .gap(u(8.))
                    .children(list.iter().enumerate().map(|(ix, l)| {
                        let on = self.chosen.contains(&l.name);
                        let name = l.name.clone();
                        div()
                            .id(("label", ix))
                            .cursor_pointer()
                            .opacity(if on { 1. } else { 0.55 })
                            .child(crate::review_conversation::label_chip(&format!("{} {}", if on { "✓" } else { "+" }, l.name), &l.color, text))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                match this.chosen.iter().position(|x| x == &name) {
                                    Some(at) => {
                                        this.chosen.remove(at);
                                    }
                                    None => this.chosen.push(name.clone()),
                                }
                                cx.notify();
                            }))
                    }))
                    .into_any_element(),
            })
            .child(
                h_flex()
                    .gap(u(8.))
                    .justify_end()
                    .child(Button::new("labels-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("labels-save").primary().label("Save").disabled(self.known.is_none()).on_click(cx.listener(|this, _, window, cx| {
                        let chosen = this.chosen.clone();
                        let view = this.view.clone();
                        window.close_dialog(cx);
                        view.update(cx, |v, cx| v.set_labels(chosen, window, cx));
                    }))),
            )
    }
}

pub fn open_labels(view: Entity<ReviewView>, window: &mut Window, cx: &mut App) {
    // Deferred: the page's own buttons open it, while the page is being updated and cannot be read.
    window.defer(cx, move |window, cx| show_labels(view, window, cx));
}

fn show_labels(view: Entity<ReviewView>, window: &mut Window, cx: &mut App) {
    let chosen: Vec<String> = view.read(cx).detail.as_ref().map(|d| d.labels.iter().map(|l| l.name.clone()).collect()).unwrap_or_default();
    let project = view.read(cx).project.clone();
    let dialog = cx.new(|_| LabelsDialog { view, known: None, chosen });
    let task = project.read(cx).call(cx, |s| commands::forge_project_labels(s));
    let weak = dialog.downgrade();
    cx.spawn(async move |cx| {
        let known = task.await.unwrap_or_default();
        weak.update(cx, |d, cx| {
            d.known = Some(known);
            cx.notify();
        })
        .ok();
    })
    .detach();
    window.open_dialog(cx, move |d, _, _| d.title("Labels").w(px(520.)).child(dialog.clone()));
}

// --- create a review ----------------------------------------------------------------------

/// What was filled in for a review that was not created: closing the dialog, however that
/// happens, never throws it away. Kept per branch until the app quits.
#[derive(Clone)]
struct KeptReview {
    target: String,
    title: String,
    body: String,
    draft: bool,
    assignees: Vec<Member>,
    reviewers: Vec<Member>,
}

#[derive(Default)]
struct KeptReviews(HashMap<(PathBuf, String), KeptReview>);

impl Global for KeptReviews {}

/// What the review would carry: its commits, oldest first, and how much they change.
struct Outline {
    commits: Vec<DraftCommit>,
    size: Option<BranchSize>,
}

struct CreateDialog {
    project: Entity<Project>,
    source: String,
    target: String,
    /// The user picked the target (the forge's default no longer replaces it).
    target_picked: bool,
    title: Entity<InputState>,
    /// The user typed a title (picking another source no longer replaces it).
    title_typed: bool,
    /// The title last filled in from the commits.
    auto_title: String,
    body: Entity<TextareaState>,
    /// The description last filled in from the commits.
    auto_body: String,
    /// The description is shown as it will read, not as it is written.
    preview: bool,
    draft: bool,
    assignees: Entity<PeoplePicker>,
    reviewers: Entity<PeoplePicker>,
    /// `None` while the commits are read.
    outline: Option<Result<Outline, String>>,
    show_commits: bool,
    /// Filled in from what was kept the last time.
    restored: bool,
    /// The review was created: nothing is left to keep.
    created: bool,
    gitlab: bool,
    busy: Option<&'static str>,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

impl CreateDialog {
    /// Reads the commits the review would carry, and fills title and description from them
    /// where nothing was typed.
    fn draft_from_commits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (source, target) = (self.source.clone(), self.target.clone());
        if source.is_empty() || target.is_empty() {
            return;
        }
        self.outline = None;
        let (from, to) = (source.clone(), target.clone());
        let task = self.project.read(cx).call(cx, move |s| {
            let commits = commands::review_branch_commits(s, from.clone(), to.clone())?;
            Ok(Outline { commits, size: commands::review_branch_size(s, from, to).ok() })
        });
        cx.spawn_in(window, async move |this, cx| {
            let outline = task.await;
            this.update_in(cx, |this, window, cx| {
                // Another branch was picked meanwhile.
                if this.source != source || this.target != target {
                    return;
                }
                if let Ok(Outline { commits, .. }) = &outline {
                    let (title, body) = prefill(&source, commits);
                    if !this.title_typed {
                        this.auto_title = title.clone();
                        this.title.update(cx, |i, cx| i.set_value(title, window, cx));
                    }
                    let now = this.body.read(cx).value().to_string();
                    if now.trim().is_empty() || now == this.auto_body {
                        this.auto_body = body.clone();
                        this.body.update(cx, |i, cx| i.set_value(body, window, cx));
                    }
                }
                this.outline = Some(outline);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn key(&self, cx: &App) -> (PathBuf, String) {
        (self.project.read(cx).root.clone(), self.source.clone())
    }

    /// Remembers what was filled in by hand, or forgets it when there is nothing.
    fn keep(&self, cx: &mut Context<Self>) {
        if self.created || self.source.is_empty() {
            return;
        }
        let key = self.key(cx);
        let now = KeptReview {
            target: self.target.clone(),
            title: self.title.read(cx).value().to_string(),
            body: self.body.read(cx).value().to_string(),
            draft: self.draft,
            assignees: self.assignees.read(cx).chosen.clone(),
            reviewers: self.reviewers.read(cx).chosen.clone(),
        };
        let typed = (self.title_typed && !now.title.trim().is_empty()) || (now.body != self.auto_body && !now.body.trim().is_empty());
        let kept = &mut cx.default_global::<KeptReviews>().0;
        if typed || now.draft || !now.assignees.is_empty() || !now.reviewers.is_empty() {
            kept.insert(key, now);
        } else {
            kept.remove(&key);
        }
    }

    fn forget(&self, cx: &mut Context<Self>) {
        let key = self.key(cx);
        cx.default_global::<KeptReviews>().0.remove(&key);
    }

    /// Drops what was kept and fills the form in from the commits again.
    fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restored = false;
        self.title_typed = false;
        self.auto_title.clear();
        self.auto_body.clear();
        self.draft = false;
        self.title.update(cx, |i, cx| i.set_value("", window, cx));
        self.body.update(cx, |i, cx| i.set_value("", window, cx));
        for picker in [&self.assignees, &self.reviewers] {
            picker.update(cx, |p, cx| {
                p.chosen.clear();
                cx.notify();
            });
        }
        self.draft_from_commits(window, cx);
        cx.notify();
    }

    fn set_branches(&mut self, source: String, target: String, window: &mut Window, cx: &mut Context<Self>) {
        // What was typed goes along to the other branch.
        self.forget(cx);
        self.source = source;
        self.target = target;
        self.error = None;
        self.draft_from_commits(window, cx);
        cx.notify();
    }

    fn ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (source, target) = (self.source.clone(), self.target.clone());
        self.busy = Some("ai");
        self.error = None;
        cx.notify();
        let task = self.project.read(cx).call(cx, move |s| commands::ai_review_message(s, source, target));
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match r {
                    Ok(m) => {
                        this.title.update(cx, |i, cx| i.set_value(m.summary, window, cx));
                        this.body.update(cx, |i, cx| i.set_value(m.body, window, cx));
                        this.title_typed = true;
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn create(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_string();
        if title.is_empty() || self.source.is_empty() || self.target.is_empty() || self.source == self.target || self.busy.is_some() {
            return;
        }
        let body = self.body.read(cx).value().to_string();
        let (source, target, draft) = (self.source.clone(), self.target.clone(), self.draft);
        let assignees = self.assignees.read(cx).chosen.clone();
        let reviewers = self.reviewers.read(cx).chosen.clone();
        self.busy = Some("create");
        self.error = None;
        cx.notify();
        let key = self.key(cx);
        let task = self.project.read(cx).call(cx, move |s| commands::forge_create_review(s, Some(source), target, title, body, Some(draft), Some(assignees), Some(reviewers)));
        let project = self.project.clone();
        let gitlab = self.gitlab;
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            // The dialog may have been closed meanwhile; the review is there (or not) all the same.
            cx.update(|window, cx| match r {
                Ok(review) => {
                    if this.update(cx, |this, _| this.created = true).is_ok() {
                        window.close_dialog(cx);
                    }
                    cx.default_global::<KeptReviews>().0.remove(&key);
                    project.update(cx, |p, cx| {
                        p.notify(Notice::success(format!("Opened {} {}", review_ref(review.number, gitlab), review.title)), cx);
                        if let Some(w) = review.warning.clone() {
                            p.notify(Notice::warning(w), cx);
                        }
                        p.open(CenterItem::Review { number: review.number as u64 }, cx);
                    });
                    if open {
                        open_url(&review.url, cx);
                    }
                }
                Err(e) => {
                    let shown = this.update(cx, |this, cx| {
                        this.busy = None;
                        this.error = Some(e.clone());
                        cx.notify();
                    });
                    if shown.is_err() {
                        crate::shell_toasts::error(cx, if gitlab { "The merge request was not created" } else { "The pull request was not created" }, e);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn continue_on_forge(&mut self, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().to_string();
        let body = self.body.read(cx).value().to_string();
        let (source, target) = (self.source.clone(), self.target.clone());
        let task = self.project.read(cx).call(cx, move |s| commands::forge_compare_url(s, source, target, title, body));
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| match r {
                Ok(url) => open_url(&url, cx),
                Err(e) => {
                    this.error = Some(e);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn branch_menu(&self, id: &'static str, current: &str, for_target: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let refs = self.project.read(cx).refs.clone();
        let mut names: Vec<(String, String)> = Vec::new();
        if let Some(refs) = &refs {
            for b in &refs.locals {
                let note = if b.upstream.is_none() { "not pushed".to_string() } else if b.ahead > 0 { format!("{} ahead", b.ahead) } else { String::new() };
                names.push((b.name.clone(), note));
            }
            for r in &refs.remotes {
                let short = r.name.strip_prefix(&format!("{}/", r.remote)).unwrap_or(&r.name).to_string();
                if short != "HEAD" && !names.iter().any(|(n, _)| n == &short) {
                    names.push((short, "on the remote".into()));
                }
            }
        }
        let weak = cx.entity().downgrade();
        Button::new(id)
            .outline()
            .w_full()
            .h(u(32.))
            .label(if current.is_empty() { "Pick a branch".to_string() } else { current.to_string() })
            .dropdown_caret(true)
            .dropdown_menu(move |menu: PopupMenu, window, _| {
                let mut menu = crate::shell_menu::menu(menu).max_h(px(360.));
                for (name, note) in &names {
                    let w = weak.clone();
                    let n = name.clone();
                    let mut item = crate::shell_menu::item(name.clone()).on_click(move |_, window, cx| {
                        w.update(cx, |this, cx| {
                            let (source, target) = if for_target {
                                this.target_picked = true;
                                (this.source.clone(), n.clone())
                            } else {
                                (n.clone(), this.target.clone())
                            };
                            this.set_branches(source, target, window, cx);
                        })
                        .ok();
                    });
                    if !note.is_empty() {
                        item = item.keys(note.clone());
                    }
                    menu = menu.item(item);
                }
                let _ = window;
                menu.scrollable(true)
            })
    }

    /// The branches, and under them what goes from the one to the other.
    fn render_route(&self, cx: &mut Context<Self>) -> Div {
        let c = ui(cx);
        let source_menu = self.branch_menu("create-source", &self.source, false, cx).into_any_element();
        let target_menu = self.branch_menu("create-target", &self.target, true, cx).into_any_element();
        let line = |text: String| h_flex().h(u(36.)).px(u(12.)).text_size(u(13.)).text_color(c.muted).child(div().min_w_0().truncate().child(text)).into_any_element();
        let summary = match &self.outline {
            _ if self.source == self.target || self.source.is_empty() || self.target.is_empty() => None,
            None => Some(line("Reading the commits…".into())),
            Some(Err(e)) => Some(line(e.clone())),
            Some(Ok(o)) if o.commits.is_empty() => Some(line(format!("Nothing to merge: {} has everything {} has.", self.target, self.source))),
            Some(Ok(o)) => {
                // The list stops at a hundred.
                let n = o.commits.len();
                let commits = if n >= 100 { "100+ commits".to_string() } else { plural(n, "commit") };
                Some(
                    h_flex()
                        .id("create-commits")
                        .h(u(36.))
                        .px(u(12.))
                        .gap(u(8.))
                        .text_size(u(13.))
                        .text_color(c.muted)
                        .cursor_pointer()
                        .hover(move |s| s.bg(c.hover))
                        .child(ico(if self.show_commits { "chevron-down" } else { "chevron-right" }).size(u(14.)))
                        .child(div().text_color(c.text).child(commits))
                        .when_some(o.size, |el, size| {
                            el.child("·")
                                .child(plural(size.files, "file"))
                                .child(div().flex_1())
                                .child(div().text_color(c.success).child(format!("+{}", size.additions)))
                                .child(div().text_color(c.danger).child(format!("−{}", size.deletions)))
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_commits = !this.show_commits;
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            }
        };
        let commits = match &self.outline {
            Some(Ok(o)) if self.show_commits && summary.is_some() && !o.commits.is_empty() => Some(self.render_commits(&o.commits, cx)),
            _ => None,
        };
        v_flex()
            .rounded(px(6.))
            .border_1()
            .border_color(c.border)
            .overflow_hidden()
            .child(
                h_flex()
                    .items_end()
                    .gap(u(8.))
                    .p(u(12.))
                    .child(crate::shell_widgets::field("Merge", source_menu, cx))
                    .child(
                        Button::new("create-swap").ghost().w(u(32.)).h(u(32.)).icon(ico("arrow-right")).tooltip("Swap the branches").disabled(self.source.is_empty() || self.target.is_empty()).on_click(cx.listener(|this, _, window, cx| {
                            this.target_picked = true;
                            this.set_branches(this.target.clone(), this.source.clone(), window, cx);
                        })),
                    )
                    .child(crate::shell_widgets::field("Into", target_menu, cx)),
            )
            .when_some(summary, |el, s| el.child(crate::shell_widgets::hairline(cx)).child(s))
            .children(commits)
    }

    /// The commits as the graph draws them, newest on top, down to the branch they go into.
    fn render_commits(&self, commits: &[DraftCommit], cx: &App) -> AnyElement {
        let c = ui(cx);
        let mono = cx.theme().mono_font_family.clone();
        let row = |first: bool, last: bool| {
            h_flex().h(u(28.)).flex_none().px(u(12.)).gap(u(8.)).text_size(u(13.)).child(
                div()
                    .relative()
                    .flex_none()
                    .w(u(14.))
                    .h_full()
                    .child(div().absolute().left(u(6.)).w(u(2.)).top(u(if first { 14. } else { 0. })).bottom(u(if last { 14. } else { 0. })).bg(c.accent))
                    .child(div().absolute().left(u(3.)).top(u(10.)).size(u(8.)).rounded_full().bg(if last { c.bg } else { c.accent }).border_2().border_color(c.accent)),
            )
        };
        div()
            .id("create-commit-list")
            .max_h(u(172.))
            .overflow_y_scroll()
            .pb(u(6.))
            .children(commits.iter().rev().enumerate().map(|(ix, commit)| {
                row(ix == 0, false)
                    .child(div().flex_1().min_w_0().truncate().text_color(c.text).child(commit.subject.clone()))
                    .child(div().flex_none().font_family(mono.clone()).text_size(u(12.)).text_color(c.muted).child(commit.short.clone()))
            }))
            .child(row(false, true).child(div().flex_1().min_w_0().truncate().text_color(c.muted).child(self.target.clone())))
            .into_any_element()
    }
}

impl Render for CreateDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let refs = self.project.read(cx).refs.clone();
        // Opened before the branches were read: the checked out one, once they are.
        if self.source.is_empty() {
            if let Some(head) = refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.is_head)) {
                self.source = head.name.clone();
                self.draft_from_commits(window, cx);
            }
        }
        let source_branch = refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.name == self.source).cloned());
        let unpushed = source_branch.as_ref().and_then(|b| {
            if b.upstream.is_none() {
                Some("This branch is not on the remote yet.".to_string())
            } else if b.ahead > 0 {
                Some(format!("{} not pushed yet.", plural(b.ahead, "commit")))
            } else {
                None
            }
        });
        let no_branches = refs.as_ref().is_some_and(|r| r.locals.is_empty());
        let forge = if self.gitlab { "GitLab" } else { "GitHub" };
        let same = !self.source.is_empty() && self.source == self.target;
        let can_create = !self.source.is_empty() && !self.target.is_empty() && !same && !self.title.read(cx).value().trim().is_empty();
        let already = self.project.read(cx).review_for(&self.source).filter(|r| r.target_branch == self.target && !r.source.as_ref().is_some_and(|s| s.is_fork));
        let project = self.project.clone();
        let push_project = self.project.clone();
        // The description takes what a tall window has to spare.
        let tall = window.viewport_size().height / u(1.).to_pixels(window.rem_size());
        let body_height = u((tall - 580.).clamp(170., 320.));

        let text = v_flex()
            .flex_1()
            .min_w_0()
            .gap(u(14.))
            .child(crate::shell_widgets::field("Title", crate::shell_widgets::text_input(&self.title), cx).flex_none())
            .child(
                v_flex()
                    .gap(u(6.))
                    .child(
                        h_flex()
                            .h(u(28.))
                            .gap(u(8.))
                            .child(div().flex_1().text_size(u(12.5)).text_color(c.muted).child("Description"))
                            .child(Button::new("create-ai").small().ghost().icon(ico("sparkles")).label("Write with AI").loading(self.busy == Some("ai")).disabled(self.busy.is_some()).on_click(cx.listener(|this, _, window, cx| this.ai(window, cx))))
                            .child({
                                let weak = cx.entity().downgrade();
                                crate::shell_widgets::segmented("create-preview-switch", &["Write", "Preview"], self.preview as usize, move |ix, _, cx| {
                                    weak.update(cx, |this, cx| {
                                        this.preview = ix == 1;
                                        cx.notify();
                                    })
                                    .ok();
                                }, cx)
                                .h(u(28.))
                            }),
                    )
                    .child(if self.preview {
                        let body = self.body.read(cx).value().to_string();
                        div()
                            .id("create-preview")
                            .h(body_height)
                            .overflow_y_scroll()
                            .px(u(12.))
                            .py(u(10.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c.border)
                            .child(if body.trim().is_empty() { div().text_size(u(13.)).text_color(c.muted).child("Nothing written yet.").into_any_element() } else { crate::markdown::markdown("create-preview-text", &body).into_any_element() })
                            .into_any_element()
                    } else {
                        Textarea::new(&self.body).h(body_height).into_any_element()
                    }),
            );
        let side = v_flex()
            .flex_none()
            .w(u(272.))
            .gap(u(18.))
            .child(crate::shell_widgets::field("Assignees", self.assignees.clone(), cx).flex_none())
            .child(crate::shell_widgets::field("Reviewers", self.reviewers.clone(), cx).flex_none())
            .child(
                v_flex()
                    .gap(u(4.))
                    .child(Checkbox::new("create-draft").checked(self.draft).label("Open it as a draft").on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.draft = *checked;
                        cx.notify();
                    })))
                    .child(div().pl(u(22.)).child(crate::shell_widgets::hint("It cannot be merged until you mark it ready.", cx))),
            );

        v_flex()
            .gap(u(16.))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "enter" && (ev.keystroke.modifiers.platform || ev.keystroke.modifiers.control) {
                    this.create(false, window, cx);
                    cx.stop_propagation();
                }
            }))
            .when(self.restored, |el| {
                el.child(
                    h_flex()
                        .gap(u(8.))
                        .child(ico("history").size(u(14.)).text_color(c.muted))
                        .child(div().flex_1().text_size(u(13.)).text_color(c.muted).child("This is what you had filled in when you closed it."))
                        .child(Button::new("create-over").small().ghost().label("Start over").on_click(cx.listener(|this, _, window, cx| this.start_over(window, cx)))),
                )
            })
            .when(no_branches, |el| el.child(notice_bar("This repository has no branches to merge yet.", Tone::Wait, cx)))
            .child(self.render_route(cx))
            .when(same, |el| el.child(notice_bar("A branch cannot be merged into itself: pick another one to merge, or another target.", Tone::Wait, cx)))
            .when_some(already, |el, r| {
                let number = r.number as u64;
                el.child(
                    h_flex()
                        .gap(u(8.))
                        .child(div().flex_1().min_w_0().child(notice_bar(format!("{} is already open for these branches: {}", review_ref(r.number, self.gitlab), r.title), Tone::Wait, cx)))
                        .child(Button::new("create-show").outline().label("Show it").on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            project.update(cx, |p, cx| p.open(CenterItem::Review { number }, cx));
                        })),
                )
            })
            .when_some(unpushed.filter(|_| !same), |el, msg| {
                let (branch, set_upstream) = (self.source.clone(), source_branch.as_ref().is_some_and(|b| b.upstream.is_none()));
                el.child(
                    h_flex()
                        .gap(u(8.))
                        .child(div().flex_1().child(notice_bar(msg, Tone::Wait, cx)))
                        .child(Button::new("create-push").outline().label("Push now").on_click(move |_, window, cx| crate::ops::request_push(&push_project, branch.clone(), set_upstream, false, window, cx))),
                )
            })
            .child(h_flex().items_start().gap(u(24.)).child(text).child(side))
            .when_some(self.error.clone(), |el, e| el.child(notice_bar(e, Tone::Bad, cx)))
            .child(
                h_flex()
                    .gap(u(8.))
                    .child(Button::new("create-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(div().flex_1())
                    .child(Button::new("create-forge").ghost().icon(ico("external-link")).label(format!("Continue on {forge}")).disabled(self.source.is_empty() || self.target.is_empty()).on_click(cx.listener(|this, _, _, cx| this.continue_on_forge(cx))))
                    .child(Button::new("create-open").outline().label("Create and open").disabled(!can_create || self.busy.is_some()).on_click(cx.listener(|this, _, window, cx| this.create(true, window, cx))))
                    .child(
                        Button::new("create-go")
                            .primary()
                            .label(if self.draft { "Create draft" } else { "Create" })
                            .tooltip(if cfg!(target_os = "macos") { "⌘↵" } else { "Ctrl+↵" })
                            .loading(self.busy == Some("create"))
                            .disabled(!can_create || self.busy.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.create(false, window, cx))),
                    ),
            )
    }
}

/// Opens the dialog for a new pull / merge request from `source` (the checked out branch when
/// `None`).
pub fn open_create(project: Entity<Project>, source: Option<String>, window: &mut Window, cx: &mut App) {
    let refs = project.read(cx).refs.clone();
    let head = refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.is_head).map(|b| b.name.clone()));
    let source = source.or(head).unwrap_or_default();
    let key = (project.read(cx).root.clone(), source.clone());
    let kept = cx.default_global::<KeptReviews>().0.get(&key).cloned();
    let title = cx.new(|cx| InputState::new(window, cx).placeholder("What this changes").default_value(kept.as_ref().map(|k| k.title.clone()).unwrap_or_default()));
    let body = cx.new(|cx| TextareaState::new(window, cx).placeholder("Why, and anything a reviewer should know… Markdown works.").default_value(kept.as_ref().map(|k| k.body.clone()).unwrap_or_default()));
    let (chosen_assignees, chosen_reviewers) = kept.as_ref().map(|k| (k.assignees.clone(), k.reviewers.clone())).unwrap_or_default();
    let assignees = cx.new(|cx| PeoplePicker::new(&project, chosen_assignees, true, window, cx).compact());
    let reviewers = cx.new(|cx| PeoplePicker::new(&project, chosen_reviewers, false, window, cx).compact());
    let gitlab = crate::state::config(cx).active().is_some_and(|p| p.forge == ForgeKind::GitLab);
    let dialog = cx.new(|cx| {
        let subs = vec![
            cx.subscribe_in(&title, window, |this: &mut CreateDialog, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.title_typed = this.title.read(cx).value().as_ref() != this.auto_title;
                    cx.notify();
                }
                // On to the description: ⌘↵ is what creates it.
                InputEvent::PressEnter { secondary: false, .. } => {
                    this.preview = false;
                    this.body.update(cx, |b, cx| b.focus(window, cx));
                    cx.notify();
                }
                _ => {}
            }),
            cx.observe(&body, |_, _, cx| cx.notify()),
            cx.observe(&assignees, |_, _, cx| cx.notify()),
            cx.observe(&reviewers, |_, _, cx| cx.notify()),
            // A push, or the reviews read again.
            cx.observe(&project, |_, _, cx| cx.notify()),
            cx.observe_self(|this: &mut CreateDialog, cx| this.keep(cx)),
        ];
        CreateDialog {
            project: project.clone(),
            source,
            target: kept.as_ref().map(|k| k.target.clone()).unwrap_or_default(),
            target_picked: kept.as_ref().is_some_and(|k| !k.target.is_empty()),
            title: title.clone(),
            title_typed: kept.as_ref().is_some_and(|k| !k.title.trim().is_empty()),
            auto_title: String::new(),
            body,
            auto_body: String::new(),
            preview: false,
            draft: kept.as_ref().is_some_and(|k| k.draft),
            assignees,
            reviewers,
            outline: None,
            show_commits: false,
            restored: kept.is_some(),
            created: false,
            gitlab,
            busy: None,
            error: None,
            _subs: subs,
        }
    });
    // The target: the forge's default branch, else the trunk, else main / master.
    let names: Vec<String> = refs.as_ref().map(|r| r.locals.iter().map(|b| b.name.clone()).collect()).unwrap_or_default();
    let task = project.read(cx).call(cx, |s| {
        let forge = commands::forge_repo_info(s).ok().map(|f| f.default_branch).filter(|b| !b.is_empty());
        let trunk = commands::trunk_branch(s).name.map(|n| n.rsplit('/').next().unwrap_or(&n).to_string());
        Ok((forge, trunk))
    });
    let weak = dialog.downgrade();
    window
        .spawn(cx, async move |cx| {
            let (forge, trunk) = task.await.unwrap_or((None, None));
            cx.update(|window, cx| {
                weak.update(cx, |d, cx| {
                    if !d.target_picked {
                        d.target = forge
                            .or(trunk)
                            .or_else(|| ["main", "master"].iter().find(|n| names.iter().any(|x| x == *n)).map(|s| s.to_string()))
                            .unwrap_or_default();
                    }
                    d.draft_from_commits(window, cx);
                    cx.notify();
                })
                .ok();
            })
            .ok();
        })
        .detach();
    let first = std::cell::Cell::new(true);
    let heading = if gitlab { "New merge request" } else { "New pull request" };
    window.open_dialog(cx, move |d, window, cx| {
        if first.replace(false) {
            title.update(cx, |s, cx| s.focus(window, cx));
        }
        // Too much is typed here for a click beside it, or ↵ in one of its fields, to close it.
        d.title(heading).w(px(960.)).overlay_closable(false).on_ok(|_, _, _| false).child(dialog.clone())
    });
}

/// Title and description for a review of `branch` with these commits.
fn prefill(branch: &str, commits: &[DraftCommit]) -> (String, String) {
    let (title, mut body) = match commits {
        [one] => (one.subject.clone(), one.body.clone()),
        [] => (humanize(branch), String::new()),
        many => (humanize(branch), many.iter().map(|c| format!("- {}", c.subject)).collect::<Vec<_>>().join("\n")),
    };
    if let Some(link) = closes_link(branch) {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&link);
    }
    (title, body)
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// `fix-login-redirect` → `Fix login redirect`.
fn humanize(branch: &str) -> String {
    let last = branch.rsplit('/').next().unwrap_or(branch);
    let words = last.replace(['-', '_'], " ");
    let mut chars = words.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// "Closes #12" for `fix/12-thing`, or a tracker key like `ABC-123` from the branch name.
fn closes_link(branch: &str) -> Option<String> {
    let upper: Vec<&str> = branch.split(['/', '_']).collect();
    for part in &upper {
        // ABC-123
        if let Some((key, num)) = part.split_once('-') {
            if key.len() >= 2 && key.chars().all(|c| c.is_ascii_uppercase()) && !num.is_empty() && num.chars().take_while(|c| c.is_ascii_digit()).count() > 0 {
                let digits: String = num.chars().take_while(|c| c.is_ascii_digit()).collect();
                return Some(format!("{key}-{digits}"));
            }
        }
    }
    let last = branch.rsplit('/').next().unwrap_or(branch);
    let digits: String = last.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() && last.len() > digits.len() && last[digits.len()..].starts_with(['-', '_']) {
        return Some(format!("Closes #{digits}"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{DraftCommit, closes_link, humanize, prefill};

    #[test]
    fn branch_names_become_titles_and_links() {
        assert_eq!(humanize("feature/fix-login_redirect"), "Fix login redirect");
        assert_eq!(closes_link("fix/12-login").as_deref(), Some("Closes #12"));
        assert_eq!(closes_link("feature/ABC-123-thing").as_deref(), Some("ABC-123"));
        assert_eq!(closes_link("main"), None);
    }

    #[test]
    fn a_review_is_prefilled_from_its_commits() {
        let commit = |subject: &str, body: &str| DraftCommit { short: "abc1234".into(), subject: subject.into(), body: body.into() };
        let one = [commit("Add the parser", "It parses.")];
        assert_eq!(prefill("12-parser", &one), ("Add the parser".into(), "It parses.\n\nCloses #12".into()));
        let two = [commit("Add the parser", "It parses."), commit("Test it", "")];
        assert_eq!(prefill("parser", &two), ("Parser".into(), "- Add the parser\n- Test it".into()));
        assert_eq!(prefill("parser", &[]), ("Parser".into(), String::new()));
    }
}
