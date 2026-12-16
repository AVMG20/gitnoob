//! The review's Files tab: a rail of the changed files (filter, viewed ticks, remark counts,
//! progress) next to one continuous diff with every file. Threads, the line remark being
//! written and the held-back remarks are annotations under their lines; the "+" beside a
//! hovered line starts a remark. Marking a file viewed folds it away, like on GitHub.
//! OWNER: core agent.
use crate::markdown::markdown;
use crate::review_conversation::{ThreadCtx, render_thread};
use crate::review_model::{LineKey, Thread};
use crate::review_ui::*;
use crate::review_view::{FileFilter, ReviewView, icon_btn};
use crate::theme::{u, ui};
use gitnoob_core::forge::PendingComment;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::diff::{Diff, DiffAnnotation, DiffHoverHighlight, DiffLinePosition, DiffSide};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu};
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};
use std::collections::HashMap;
use std::rc::Rc;

/// What one annotation shows.
enum Ann {
    Threads(Vec<Thread>),
    Draft(LineKey),
    Pending(PendingComment),
}

fn side_of(side: &str) -> DiffSide {
    if side == "old" { DiffSide::Original } else { DiffSide::Modified }
}

impl ReviewView {
    pub(crate) fn render_files(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.files.is_empty() {
            return if self.loading.files {
                crate::review_view::skeleton_rows(6, cx).into_any_element()
            } else {
                empty_state("file-diff", "No files in this review.", None, cx).into_any_element()
            };
        }
        h_flex()
            .size_full()
            .items_start()
            .child(v_flex().flex_1().min_w_0().h_full().child(self.render_file_bar(cx)).child(div().flex_1().min_h_0().child(self.render_diff(cx))))
            .child(self.render_file_rail(cx))
            .into_any_element()
    }

    fn render_file_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let (adds, dels) = self.files.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
        let total = self.files.len();
        let viewed = self.files.iter().filter(|f| self.viewed.contains(&f.path)).count();
        let unread = total - viewed;
        let open = self.files.iter().filter(|f| self.folded.open_for(&f.path) > 0).count();
        let visible: Vec<String> = self.visible_files();
        let selected = self.selected_path.clone();
        let filter = self.filter;
        let chip = |label: &'static str, n: usize, which: FileFilter, cx: &mut Context<Self>| {
            let active = filter == which;
            h_flex()
                .id(SharedString::from(format!("rv-filter-{label}")))
                .gap(u(5.))
                .px(u(9.))
                .h(u(26.))
                .rounded(px(13.))
                .cursor_pointer()
                .text_size(u(12.5))
                .bg(if active { c.selected } else { transparent_black() })
                .text_color(if active { c.text } else { c.muted })
                .hover(|s| s.text_color(c.text))
                .child(label)
                .child(div().text_color(c.placeholder).child(n.to_string()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.filter = which;
                    cx.notify();
                }))
        };
        let chips = h_flex().flex_wrap().gap(u(4.)).child(chip("All", total, FileFilter::All, cx)).child(chip("Unread", unread, FileFilter::Unread, cx)).child(chip("Open", open, FileFilter::Open, cx));
        let rows = visible.iter().enumerate().map(|(ix, path)| {
            let file = self.files.iter().find(|f| &f.path == path).cloned().unwrap_or_else(|| self.files[0].clone());
            let is_sel = selected.as_deref() == Some(path.as_str());
            let is_viewed = self.viewed.contains(path);
            let remarks = self.folded.count_for(path) + self.pending.iter().filter(|p| &p.path == path).count();
            let (dir, name) = match path.rsplit_once('/') {
                Some((d, n)) => (format!("{d}/"), n.to_string()),
                None => (String::new(), path.clone()),
            };
            let (letter, color) = match file.status.as_str() {
                "added" => ("A", c.success),
                "deleted" => ("D", c.danger),
                "renamed" => ("R", hsla(286. / 360., 0.6, 0.66, 1.)),
                _ => ("M", c.match_fg),
            };
            let p_click = path.clone();
            let p_tick = path.clone();
            let p_menu = path.clone();
            let weak = cx.entity().downgrade();
            let old = file.old_path.clone();
            h_flex()
                .id(("rv-file", ix))
                .h(u(30.))
                .px(u(10.))
                .gap(u(8.))
                .cursor_pointer()
                .bg(if is_sel { c.selected } else { transparent_black() })
                .hover(|s| if is_sel { s } else { s.bg(c.hover) })
                .child(div().w(u(12.)).flex_none().text_size(u(12.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(letter))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(u(4.))
                        .text_size(u(13.))
                        .child(div().flex_none().text_color(if is_viewed { c.muted } else { c.text }).child(name))
                        .child(div().min_w_0().truncate().text_color(c.placeholder).text_size(u(12.)).child(dir)),
                )
                .when(remarks > 0, |el| el.child(h_flex().gap(u(3.)).text_size(u(11.5)).text_color(c.muted).child(ico("message-square").size(u(11.))).child(remarks.to_string())))
                .child(
                    div()
                        .id(("rv-file-tick", ix))
                        .size(u(18.))
                        .flex_none()
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(if is_viewed { c.success } else { c.border })
                        .bg(if is_viewed { c.success.opacity(0.15) } else { transparent_black() })
                        .when(is_viewed, |el| el.child(ico("check").size(u(12.)).text_color(c.success)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_viewed(&p_tick, cx);
                        })),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.reveal_file(p_click.clone(), cx)))
                .context_menu(move |menu: PopupMenu, _, _| {
                    let w = weak.clone();
                    let p = p_menu.clone();
                    let menu = crate::shell_menu::menu(menu)
                        .item(crate::shell_menu::item(if is_viewed { "Mark as not viewed" } else { "Mark as viewed" }).icon(ico("eye")).on_click({
                            let w = w.clone();
                            let p = p.clone();
                            move |_, _, cx| {
                                w.update(cx, |this, cx| this.toggle_viewed(&p, cx)).ok();
                            }
                        }))
                        .item(crate::shell_menu::item("Copy path").icon(ico("copy")).on_click({
                            let p = p.clone();
                            move |_, _, cx| copy(p.clone(), cx)
                        }));
                    match old.clone() {
                        Some(o) => menu.item(crate::shell_menu::item("Copy the path it moved from").icon(ico("copy")).on_click(move |_, _, cx| copy(o.clone(), cx))),
                        None => menu,
                    }
                })
        });
        let progress = if total == 0 { 0. } else { viewed as f32 / total as f32 };
        // 300px, or 40% of a narrow pane (never under 170px) so the diff keeps room.
        let list_w = (self.width * 0.4).clamp(170., 300.);
        v_flex()
            .flex_none()
            .w(u(list_w))
            .h_full()
            .bg(c.sidebar)
            .border_l_1()
            .border_color(c.border)
            .child(
                v_flex()
                    .px(u(12.))
                    .pt(u(12.))
                    .pb(u(8.))
                    .gap(u(8.))
                    .child(
                        h_flex()
                            .gap(u(6.))
                            .text_size(u(13.))
                            .child(div().text_color(c.text).child(format!("{total} file{}", if total == 1 { "" } else { "s" })))
                            .child(div().text_color(c.success).child(format!("+{adds}")))
                            .child(div().text_color(c.danger).child(format!("−{dels}"))),
                    )
                    .child(chips),
            )
            .child(
                div().id("rv-file-list").flex_1().min_h_0().overflow_y_scroll().child(v_flex().children(rows)).when(visible.is_empty(), |el| {
                    el.child(div().p(u(14.)).text_size(u(13.)).text_color(c.muted).child("Nothing left under that filter."))
                }),
            )
            .child(
                v_flex()
                    .px(u(12.))
                    .py(u(10.))
                    .gap(u(6.))
                    .border_t_1()
                    .border_color(c.border)
                    .child(div().h(u(4.)).w_full().rounded(px(2.)).bg(c.elevated).child(div().h_full().w(relative(progress)).rounded(px(2.)).bg(c.success)))
                    .child(
                        h_flex()
                            .gap(u(6.))
                            .text_size(u(12.5))
                            .text_color(c.muted)
                            .when(viewed == total, |el| el.child(ico("circle-check").size(u(13.)).text_color(c.success)))
                            .child(format!("{viewed} of {total} viewed")),
                    ),
            )
            .into_any_element()
    }

    fn render_file_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let total = self.files.len();
        let at = self.selected_path.as_ref().and_then(|p| self.files.iter().position(|f| &f.path == p));
        let viewed = self.files.iter().filter(|f| self.viewed.contains(&f.path)).count();
        let split = self.split;
        let sel_viewed = self.selected_path.as_ref().is_some_and(|p| self.viewed.contains(p));
        // The diff pane's width: a narrow one drops the count and the button's label.
        let tight = self.width - (self.width * 0.4).clamp(170., 300.) < 600.;
        h_flex()
            .flex_none()
            .h(u(44.))
            .px(u(12.))
            .gap(u(6.))
            .border_b_1()
            .border_color(c.border)
            .child(icon_btn("rv-prev-file", "chevron-up", "The file above (⌥←)").disabled(at.is_none_or(|i| i == 0)).on_click(cx.listener(|this, _, _, cx| this.step_file(-1, cx))))
            .child(icon_btn("rv-next-file", "chevron-down", "The file below (⌥→)").disabled(at.is_some_and(|i| i + 1 >= total)).on_click(cx.listener(|this, _, _, cx| this.step_file(1, cx))))
            .when(!tight, |el| el.child(div().text_size(u(13.)).text_color(c.muted).child(format!("{} of {total} · {viewed} read", at.map(|i| i + 1).unwrap_or(0)))))
            .child(div().flex_1())
            .child(crate::shell_widgets::segmented("rv-diff-mode", &["Unified", "Split"], if split { 1 } else { 0 }, {
                let weak = cx.entity().downgrade();
                move |ix, _, cx| {
                    weak.update(cx, |this, cx| this.set_split(ix == 1, cx)).ok();
                }
            }, cx).w(u(if tight { 130. } else { 170. })))
            .child(
                Button::new("rv-viewed-next")
                    .small()
                    .primary()
                    .icon(ico("eye"))
                    .when(!tight, |b| b.label(if sel_viewed { "Next unread" } else { "Read, next" }))
                    .tooltip("Mark this file read and open the next one that is not (⌘↵)")
                    .on_click(cx.listener(|this, _, window, cx| this.viewed_next(window, cx))),
            )
            .into_any_element()
    }

    fn render_diff(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tctx = ThreadCtx::of(self, cx, false);
        // Every annotation and what it shows, by id.
        let mut anns: Vec<DiffAnnotation> = Vec::new();
        let mut content: HashMap<SharedString, Ann> = HashMap::new();
        for ((path, side, line), threads) in &self.folded.by_line {
            if *line <= 0 {
                continue;
            }
            let id: SharedString = format!("t:{path}:{side}:{line}").into();
            anns.push(DiffAnnotation::line(id.clone(), DiffLinePosition::new(path.clone(), side_of(side), *line as usize)));
            content.insert(id, Ann::Threads(threads.clone()));
        }
        for p in &self.pending {
            if self.draft.as_ref().is_some_and(|d| d.0 == p.path && d.1 == p.side && d.2 == p.line) {
                continue;
            }
            let id: SharedString = format!("p:{}:{}:{}", p.path, p.side, p.line).into();
            anns.push(DiffAnnotation::line(id.clone(), DiffLinePosition::new(p.path.clone(), side_of(&p.side), p.line.max(1) as usize)));
            content.insert(id, Ann::Pending(p.clone()));
        }
        if let Some(key) = &self.draft {
            let id: SharedString = "draft".into();
            anns.push(DiffAnnotation::line(id.clone(), DiffLinePosition::new(key.0.clone(), side_of(&key.1), key.2.max(1) as usize)));
            content.insert(id, Ann::Draft(key.clone()));
        }
        let content = Rc::new(content);
        let draft_input = self.draft_input.clone();
        let weak = cx.entity().downgrade();
        let busy = self.acting.is_some();
        let counts: Rc<HashMap<String, (usize, bool)>> = Rc::new(
            self.files.iter().map(|f| (f.path.clone(), (self.folded.count_for(&f.path), self.viewed.contains(&f.path)))).collect(),
        );
        let weak_tick = weak.clone();
        let weak_add = weak.clone();
        let font_size = crate::state::config(cx).global.editor_font_size;
        let _ = font_size;
        Diff::new(&self.diff)
            .size_full()
            .hover_highlight(DiffHoverHighlight::Line)
            .annotations(anns)
            .render_annotation(move |ann, _window, cx| {
                let Some(item) = content.get(&element_key(ann.id())) else { return div().into_any_element() };
                match item {
                    Ann::Threads(threads) => v_flex()
                        .px(u(12.))
                        .py(u(8.))
                        .gap(u(8.))
                        .max_w(u(860.))
                        .children(threads.iter().map(|t| render_thread(t, &tctx, cx)))
                        .into_any_element(),
                    Ann::Pending(p) => pending_card(p, weak.clone(), cx),
                    Ann::Draft(key) => draft_box(key, &draft_input, weak.clone(), busy, cx),
                }
            })
            .render_header_suffix(move |file, _window, cx| {
                let c = ui(cx);
                let path = file.path().to_string();
                let (remarks, viewed) = counts.get(&path).copied().unwrap_or((0, false));
                let w = weak_tick.clone();
                h_flex()
                    .gap(u(10.))
                    .when(remarks > 0, |el| el.child(h_flex().gap(u(4.)).text_size(u(12.)).text_color(c.muted).child(ico("message-square").size(u(12.))).child(remarks.to_string())))
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("viewed-{path}")))
                            .gap(u(6.))
                            .px(u(8.))
                            .h(u(24.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if viewed { c.success.opacity(0.5) } else { c.border })
                            .cursor_pointer()
                            .text_size(u(12.5))
                            .text_color(if viewed { c.success } else { c.muted })
                            .hover(|s| s.text_color(c.text))
                            .child(ico(if viewed { "square-check" } else { "square" }).size(u(13.)))
                            .child("Viewed")
                            .on_click(move |_, _, cx| {
                                w.update(cx, |this, cx| this.toggle_viewed(&path, cx)).ok();
                            }),
                    )
            })
            .on_add_annotation(move |range, window, cx| {
                let side = if range.end_side() == DiffSide::Original { "old" } else { "new" };
                let key: LineKey = (range.path().to_string(), side.to_string(), range.end() as i64);
                weak_add.update(cx, |this, cx| this.begin_draft(key, window, cx)).ok();
            })
            .into_any_element()
    }
}

fn element_key(id: &ElementId) -> SharedString {
    match id {
        ElementId::Name(name) => name.clone(),
        other => other.to_string().into(),
    }
}

fn pending_card(p: &PendingComment, view: WeakEntity<ReviewView>, cx: &mut App) -> AnyElement {
    let c = ui(cx);
    let key: LineKey = (p.path.clone(), p.side.clone(), p.line);
    let edit_key = key.clone();
    let edit_view = view.clone();
    v_flex()
        .mx(u(12.))
        .my(u(8.))
        .max_w(u(860.))
        .rounded(px(6.))
        .border_1()
        .border_color(c.warning.opacity(0.5))
        .bg(c.bg)
        .child(
            h_flex()
                .gap(u(8.))
                .px(u(12.))
                .py(u(8.))
                .border_b_1()
                .border_color(c.border)
                .child(pill("Pending", c.warning))
                .child(div().flex_1().text_size(u(12.5)).text_color(c.muted).child("goes out with your review"))
                .child(Button::new(SharedString::from(format!("pend-edit-{}-{}", p.path, p.line))).small().ghost().label("Edit").on_click(move |_, window, cx| {
                    edit_view.update(cx, |this, cx| this.begin_draft(edit_key.clone(), window, cx)).ok();
                }))
                .child(Button::new(SharedString::from(format!("pend-drop-{}-{}", p.path, p.line))).small().ghost().label("Discard").on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.drop_pending(&key, cx)).ok();
                })),
        )
        .child(div().px(u(14.)).py(u(10.)).child(markdown(SharedString::from(format!("pend-body-{}-{}-{}", p.path, p.side, p.line)), &p.body)))
        .into_any_element()
}

fn draft_box(_key: &LineKey, input: &Entity<TextareaState>, view: WeakEntity<ReviewView>, busy: bool, cx: &mut App) -> AnyElement {
    let c = ui(cx);
    let (v1, v2, v3) = (view.clone(), view.clone(), view);
    v_flex()
        .mx(u(12.))
        .my(u(8.))
        .max_w(u(860.))
        .p(u(10.))
        .gap(u(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(c.accent.opacity(0.6))
        .bg(c.bg)
        .child(Textarea::new(input).h(u(96.)))
        .child(
            h_flex()
                .gap(u(8.))
                .child(div().flex_1().text_size(u(12.)).text_color(c.placeholder).child("⌘↵ adds it to your review · Esc cancels"))
                .child(Button::new("draft-cancel").small().ghost().label("Cancel").on_click(move |_, _, cx| {
                    v1.update(cx, |this, cx| this.cancel_draft(cx)).ok();
                }))
                .child(Button::new("draft-now").small().outline().label("Comment now").disabled(busy).on_click(move |_, window, cx| {
                    v2.update(cx, |this, cx| this.send_draft(window, cx)).ok();
                }))
                .child(Button::new("draft-queue").small().primary().label("Add to review").on_click(move |_, window, cx| {
                    v3.update(cx, |this, cx| this.queue_draft(window, cx)).ok();
                })),
        )
        .into_any_element()
}
