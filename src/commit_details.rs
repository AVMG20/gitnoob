//! The selected commit in the right panel: hash, message (reword when it is the branch tip),
//! author and committer, signature, parents, the open pull/merge request its branch is the head
//! of, and the files it changed (path or tree, click to preview the diff, double-click to keep).
use crate::changes_list::{self, Entry, Row};
use crate::diff_style::{code_font, icon, work};
use crate::graph_util::{copy, full_time, relative_time};
use crate::project::{Project, ProjectEvent, Reviews};
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gitnoob_core::diff::CommitDetail;
use gitnoob_core::forge::Review;
use gitnoob_core::sign::{Signature, Verdict};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{IconName, Sizable as _, h_flex, tooltip::Tooltip, v_flex};
use std::collections::HashSet;

pub struct CommitDetails {
    project: Entity<Project>,
    oid: Option<String>,
    detail: Option<CommitDetail>,
    signature: Option<Signature>,
    error: Option<String>,
    loading: bool,
    collapsed: HashSet<String>,
    selected: Option<String>,
    menu_path: Option<String>,
    seq: u64,
    /// The file list takes ↑ ↓ once a file in it was clicked.
    focus: FocusHandle,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl CommitDetails {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![
            cx.observe(&project, |this, project, cx| {
                let oid = project.read(cx).selected_commit.clone();
                if oid != this.oid {
                    this.load(oid, cx);
                }
            }),
            // ↑ ↓ in one of this commit's diffs walk its files; switching a file to Diff gives the keys back here.
            cx.subscribe_in(&project, window, |this, _, ev: &ProjectEvent, window, cx| {
                let ProjectEvent::StepCommitFile { oid, path, delta } = ev else { return };
                if this.detail.as_ref().is_none_or(|d| &d.oid != oid) {
                    return;
                }
                this.selected = Some(path.clone());
                if *delta == 0 {
                    let focus = this.focus.clone();
                    window.on_next_frame(move |window, cx| window.focus(&focus, cx));
                    cx.notify();
                } else {
                    this.step(*delta, window, cx);
                }
            }),
        ];
        let oid = project.read(cx).selected_commit.clone();
        let mut this = Self { project, oid: None, detail: None, signature: None, error: None, loading: false, collapsed: HashSet::new(), selected: None, menu_path: None, seq: 0, focus: cx.focus_handle(), scroll: ScrollHandle::new(), _subs: subs };
        this.load(oid, cx);
        this
    }

    /// Opens the file `delta` rows from the selected one, as a preview, and keeps the keys here.
    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.detail else { return };
        let entries: Vec<Entry> = d.files.iter().map(|f| Entry { path: f.path.clone(), from: f.old_path.clone(), kind: f.status.clone(), additions: f.additions, deletions: f.deletions }).collect();
        let rows = changes_list::rows(&entries, changes_list::tree_mode(), &self.collapsed);
        // (row index, path) of each file in the order they are shown.
        let files: Vec<(usize, String)> = rows
            .iter()
            .enumerate()
            .filter_map(|(ix, row)| match row {
                Row::File { entry, .. } => Some((ix, entries[*entry].path.clone())),
                _ => None,
            })
            .collect();
        if files.is_empty() {
            return;
        }
        let at = self.selected.as_ref().and_then(|p| files.iter().position(|(_, f)| f == p));
        let next = match at {
            Some(i) => (i as isize + delta).clamp(0, files.len() as isize - 1) as usize,
            None if delta < 0 => files.len() - 1,
            None => 0,
        };
        if at == Some(next) {
            return;
        }
        let (row, path) = files[next].clone();
        self.selected = Some(path.clone());
        self.scroll_to_row(row, window);
        self.open_file(path, false, window, cx);
    }

    /// How far down the rows start, and the height of one. The scroll area holds its scrollbar, the
    /// header, a rule and the files' title before them.
    fn rows_at(&self, window: &Window) -> (Pixels, Pixels) {
        let top = self.scroll.bounds_for_item(3).map_or(px(0.), |title| title.bottom() - self.scroll.bounds().top());
        (top, changes_list::ROW.to_pixels(window.rem_size()))
    }

    fn scroll_to_row(&self, row: usize, window: &Window) {
        let (top, height) = self.rows_at(window);
        let at = top + height * row as f32;
        let mut offset = self.scroll.offset();
        let view = self.scroll.bounds().size.height;
        if at < -offset.y {
            offset.y = -at;
        } else if at + height > view - offset.y {
            offset.y = view - at - height;
        }
        self.scroll.set_offset(offset);
    }

    /// The rows worth building: the ones in view and some around them. A merge that brings in a
    /// folder of dependencies lists thousands.
    fn rows_in_view(&self, count: usize, window: &Window) -> std::ops::Range<usize> {
        const AROUND: usize = 30;
        let (top, height) = self.rows_at(window);
        let above = ((-self.scroll.offset().y - top) / height).max(0.) as usize;
        // The height is not known before the first draw: enough for any screen.
        let fit = ((self.scroll.bounds().size.height / height) as usize).max(100);
        // Never past the end: folding a folder shortens the list under the scroll position.
        let above = above.min(count.saturating_sub(fit));
        let from = above.saturating_sub(AROUND);
        from..(above + fit + AROUND).min(count)
    }

    fn open_file(&mut self, path: String, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(oid) = self.detail.as_ref().map(|d| d.oid.clone()) else { return };
        let diff = !self.project.read(cx).commit_files_as_file;
        let item = CenterItem::CommitFile { oid, path, diff, keep };
        self.project.update(cx, |p, cx| p.open(item, cx));
        // Opening focuses the new tab; the list takes the keys back once it has.
        let focus = self.focus.clone();
        window.on_next_frame(move |window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    /// The open review this commit is the head of: its recorded head, or the tip of a branch
    /// (local or on a remote) a review comes from. From the project's list of open reviews.
    fn review(&self, cx: &App) -> Option<Review> {
        let oid = self.oid.as_ref()?;
        // Debug (screenshots): a sample open review on the selected commit, without a forge.
        if cfg!(debug_assertions) && std::env::var("GITNOOB_COMMIT_REVIEW").is_ok() {
            return Some(Review { number: 128, title: "Check Belgian postal codes before a return label is made".into(), author: "arno".into(), state: "open".into(), draft: false, source_branch: "feature/postal-codes".into(), target_branch: "master".into(), url: String::new(), updated_at: String::new(), is_current: false, head_sha: oid.clone(), source: None, warning: None, checks: Some("success".into()), review_state: None });
        }
        let p = self.project.read(cx);
        let Reviews::Loaded(list) = &p.reviews else { return None };
        if let Some(r) = list.iter().find(|r| &r.head_sha == oid) {
            return Some(r.clone());
        }
        let refs = p.refs.clone()?;
        let mut tips = refs.locals.iter().filter(|b| &b.oid == oid).map(|b| b.name.as_str()).chain(refs.remotes.iter().filter(|b| &b.oid == oid).map(|b| b.name.as_str()));
        tips.find_map(|b| p.review_for(b))
    }

    fn review_card(&self, r: Review, cx: &App) -> AnyElement {
        let c = ui(cx);
        let w = work(cx);
        let number_ref = self.project.read(cx).review_ref(r.number);
        let (state, color) = if r.draft { ("Draft", c.muted) } else { ("Open", w.added) };
        let checks = r.checks.as_deref().and_then(|k| match k {
            "success" => Some(("circle-check", w.added, "Checks passed")),
            "failure" => Some(("circle-x", w.removed, "Checks failed")),
            "pending" => Some(("circle-dashed", w.warning, "Checks running")),
            _ => None,
        });
        let project = self.project.clone();
        let number = r.number.max(0) as u64;
        v_flex()
            .id("commit-review")
            .gap(u(4.))
            .p(u(10.))
            .rounded(px(4.))
            .border_1()
            .border_color(c.border)
            .cursor_pointer()
            .hover(|s| s.bg(c.hover))
            .child(
                h_flex()
                    .gap(u(6.))
                    .text_size(u(12.5))
                    .text_color(c.muted)
                    .child(icon("git-pull-request").size(u(14.)).text_color(color))
                    .child(div().font_family(code_font(cx)).child(number_ref))
                    .child(crate::review_ui::pill(state, color))
                    .when_some(checks, |el, (ic, col, tip)| el.child(div().id("review-checks").child(icon(ic).size(u(13.)).text_color(col)).tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))))
            )
            .child(div().text_size(u(13.5)).font_weight(FontWeight::MEDIUM).text_color(c.text).whitespace_normal().child(r.title.clone()))
            .child(div().min_w_0().truncate().text_size(u(12.)).text_color(c.muted).child(format!("{} → {}", r.source_branch, r.target_branch)))
            .tooltip(|window, cx| Tooltip::new("Open the review").build(window, cx))
            .on_click(move |_, _, cx| project.update(cx, |p, cx| p.open(CenterItem::Review { number }, cx)))
            .into_any_element()
    }

    fn load(&mut self, oid: Option<String>, cx: &mut Context<Self>) {
        self.oid = oid.clone();
        self.selected = None;
        // Also when nothing is selected any more: a read still running is not for this.
        self.seq += 1;
        let Some(oid) = oid else {
            self.detail = None;
            self.loading = false;
            cx.notify();
            return;
        };
        self.loading = true;
        let seq = self.seq;
        let verify = crate::state::config(cx).global.verify_signatures;
        let task = self.project.read(cx).call(cx, move |s| {
            let d = gitnoob_core::diff::commit_detail(s, &oid)?;
            let sig = if verify { gitnoob_core::sign::of(s, &oid).ok() } else { None };
            Ok((d, sig))
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| {
                if this.seq != seq {
                    return;
                }
                this.loading = false;
                match r {
                    Ok((d, sig)) => {
                        this.detail = Some(d);
                        this.scroll.set_offset(Point::default());
                        this.signature = sig;
                        this.error = None;
                    }
                    // Not the last commit's details under this one's name.
                    Err(e) => {
                        this.detail = None;
                        this.error = Some(e);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn is_head_tip(&self, cx: &App) -> bool {
        let p = self.project.read(cx);
        let Some(oid) = &self.oid else { return false };
        p.refs.as_ref().is_some_and(|r| r.locals.iter().any(|b| b.is_head && &b.oid == oid))
    }

    fn stash_index(&self, cx: &App) -> Option<usize> {
        let oid = self.oid.as_ref()?;
        self.project.read(cx).graph.as_ref()?.rows.iter().find(|r| &r.oid == oid)?.stash
    }

    fn signature_line(&self, cx: &App) -> Option<AnyElement> {
        let s = self.signature.as_ref()?;
        let w = work(cx);
        let c = ui(cx);
        let (ic, color, title) = match s.verdict? {
            Verdict::Good => ("shield-check", w.added, "Signed"),
            Verdict::Untrusted => ("shield", w.warning, "Signed with a key nothing here vouches for"),
            Verdict::Bad => ("shield-x", w.removed, "Bad signature"),
            Verdict::Unchecked => ("shield-alert", c.muted, "Signed, but the key is not on this machine"),
            Verdict::None => return None,
        };
        Some(
            h_flex()
                .gap(u(6.))
                .text_size(u(12.5))
                .text_color(color)
                .child(icon(ic).size(u(13.)))
                .child(title)
                .when_some(s.signer.clone(), |d, who| d.child(div().text_color(c.muted).child(format!("by {who}"))))
                .into_any_element(),
        )
    }
}

impl Render for CommitDetails {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let Some(d) = self.detail.clone() else {
            let msg = self.error.clone().unwrap_or_else(|| if self.loading { String::new() } else { "Select a commit to see what it changed.".into() });
            return v_flex().size_full().bg(c.sidebar).p(u(16.)).text_size(u(13.)).text_color(if self.error.is_some() { c.danger } else { c.muted }).child(msg).into_any_element();
        };
        let stash = self.stash_index(cx);
        let review = if stash.is_none() { self.review(cx) } else { None };
        let head_tip = self.is_head_tip(cx);
        let face = crate::avatar::face(&d.author, &d.email, 30., cx);
        let entries: Vec<Entry> = d.files.iter().map(|f| Entry { path: f.path.clone(), from: f.old_path.clone(), kind: f.status.clone(), additions: f.additions, deletions: f.deletions }).collect();
        let tree = changes_list::tree_mode();
        let rows = changes_list::rows(&entries, tree, &self.collapsed);
        let in_view = self.rows_in_view(rows.len(), window);
        let (above, below) = (changes_list::ROW * in_view.start as f32, changes_list::ROW * (rows.len() - in_view.end) as f32);
        let adds: usize = d.files.iter().map(|f| f.additions).sum();
        let dels: usize = d.files.iter().map(|f| f.deletions).sum();
        let oid = d.oid.clone();
        let project = self.project.clone();
        let weak = cx.entity().downgrade();
        let (oid_copy, oid_edit) = (d.oid.clone(), d.oid.clone());
        let work_changes = self.project.read(cx).status.as_ref().map(|s| (s.staged.len() + s.unstaged.len(), s.conflicted.len())).unwrap_or((0, 0));
        v_flex()
            .id("commit-details")
            .key_context("CommitFiles")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &crate::actions::SwitchFileMode, window, cx| {
                // Tab: the open file switches Diff/File (and takes the focus) further up; the list
                // keeps the keys.
                if this.selected.is_some() {
                    let focus = this.focus.clone();
                    window.on_next_frame(move |window, cx| window.focus(&focus, cx));
                }
                cx.propagate();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                if k.modifiers.modified() {
                    return;
                }
                let delta = match k.key.as_str() {
                    "down" => 1,
                    "up" => -1,
                    _ => return,
                };
                this.step(delta, window, cx);
                cx.stop_propagation();
            }))
            .size_full()
            .bg(c.sidebar)
            .text_color(c.text)
            .when(self.loading, |d| d.opacity(0.7))
            .when(work_changes.0 + work_changes.1 > 0, |el| {
                let (n, conflicts) = work_changes;
                let project = project.clone();
                el.child(
                    h_flex()
                        .id("wip-banner")
                        .flex_none()
                        .h(u(34.))
                        .px(u(12.))
                        .gap(u(6.))
                        .border_b_1()
                        .border_color(c.border)
                        .text_size(u(12.5))
                        .cursor_pointer()
                        .hover(|s| s.bg(c.hover))
                        .when(conflicts > 0, |d| d.text_color(c.danger).child(icon("triangle-alert").size(u(13.))).child(format!("{conflicts} conflict{}", if conflicts == 1 { "" } else { "s" })))
                        .when(conflicts == 0, |d| d.text_color(c.accent).child(format!("{n} change{} in your working tree", if n == 1 { "" } else { "s" })))
                        .child(div().flex_1())
                        .child(div().px(u(8.)).h(u(20.)).flex().items_center().rounded(px(10.)).bg(c.elevated).text_color(c.text).child("View"))
                        .on_click(move |_, _, cx| project.update(cx, |p, cx| p.select_commit(None, cx))),
                )
            })
            .child(
                div().id("commit-scroll").flex_1().min_h_0().relative().overflow_y_scroll().track_scroll(&self.scroll).vertical_scrollbar(&self.scroll).child(
                    v_flex()
                        .p(u(14.))
                        .gap(u(10.))
                        .child(
                            h_flex()
                                .gap(u(6.))
                                .child(
                                    Button::new("hash")
                                        .label(format!("# {}", d.short))
                                        .ghost()
                                        .xsmall()
                                        .tooltip("Copy the full hash")
                                        .on_click(move |_, _, cx| copy(oid_copy.clone(), cx)),
                                )
                                .child(div().flex_1())
                                .when(head_tip && stash.is_none(), |el| {
                                    let project = self.project.clone();
                                    el.child(
                                        crate::shell_widgets::icon_button("reword", icon("pencil-line"))
                                            .tooltip("Amend this commit's message")
                                            .on_click(move |_, window, cx| crate::rewrite_dialogs::open(&project, crate::rewrite_dialogs::Rewrite::Reword { oid: oid_edit.clone() }, window, cx)),
                                    )
                                })
                                .child({
                                    let project = self.project.clone();
                                    let oid = oid.clone();
                                    crate::shell_widgets::icon_button("show-graph", icon("locate")).tooltip("Show in graph").on_click(move |_, _, cx| project.update(cx, |p, cx| p.reveal_commit(oid.clone(), cx)))
                                }),
                        )
                        .child(
                            h_flex()
                                .gap(u(8.))
                                .items_start()
                                .when(stash.is_some(), |d| d.child(icon("archive").size(u(16.)).mt(u(2.)).text_color(c.muted)))
                                .child(div().flex_1().min_w_0().text_size(u(15.)).font_weight(FontWeight::SEMIBOLD).whitespace_normal().child(d.summary.clone())),
                        )
                        .when(!d.body.trim().is_empty(), |el| el.child(div().text_size(u(13.)).text_color(c.muted).whitespace_normal().child(d.body.trim().to_string())))
                        .when(stash.is_some(), |el| el.child(div().text_size(u(12.5)).text_color(c.muted).child("A stash — apply, pop or drop it from its menu in the graph.")))
                        .child(
                            h_flex()
                                .gap(u(10.))
                                .child(face)
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .child(h_flex().gap(u(6.)).child(div().text_size(u(13.)).font_weight(FontWeight::MEDIUM).child(d.author.clone())).child(div().min_w_0().truncate().text_size(u(12.)).text_color(c.muted).child(format!("<{}>", d.email))))
                                        .child({
                                            let full = full_time(d.time);
                                            div().id("when").text_size(u(12.)).text_color(c.muted).child(format!("{} · {}", relative_time(d.time), full)).tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                                        })
                                        .when(d.committer != d.author, |el| el.child(div().text_size(u(12.)).text_color(c.placeholder).child(format!("committed by {}", d.committer)))),
                                ),
                        )
                        .children(self.signature_line(cx))
                        .child(
                            h_flex().gap(u(6.)).flex_wrap().text_size(u(12.)).text_color(c.muted).child(if d.parents.is_empty() { "Root commit" } else if d.parents.len() > 1 { "Parents" } else { "Parent" }).children(d.parents.iter().enumerate().map(|(i, p)| {
                                let (jump, full) = (p.clone(), p.clone());
                                let project = self.project.clone();
                                h_flex()
                                    .h(u(22.))
                                    .rounded(px(4.))
                                    .bg(c.elevated)
                                    .font_family(code_font(cx))
                                    .child(
                                        div()
                                            .id(("parent", i))
                                            .h_full()
                                            .flex()
                                            .items_center()
                                            .pl(u(7.))
                                            .pr(u(4.))
                                            .cursor_pointer()
                                            .hover(|s| s.text_color(c.text))
                                            .child(p[..7.min(p.len())].to_string())
                                            .tooltip(|window, cx| Tooltip::new("Select in the graph").build(window, cx))
                                            .on_click(move |_, _, cx| project.update(cx, |pr, cx| pr.reveal_commit(jump.clone(), cx))),
                                    )
                                    .child(
                                        div()
                                            .id(("parent-copy", i))
                                            .h_full()
                                            .flex()
                                            .items_center()
                                            .pl(u(2.))
                                            .pr(u(6.))
                                            .cursor_pointer()
                                            .hover(|s| s.text_color(c.text))
                                            .child(icon("copy").size(u(11.)))
                                            .tooltip(|window, cx| Tooltip::new("Copy the full hash").build(window, cx))
                                            .on_click(move |_, _, cx| copy(full.clone(), cx)),
                                    )
                            })),
                        )
                        .children(review.map(|r| self.review_card(r, cx))),
                )
                .child(div().h(px(1.)).bg(c.border))
                .child(
                    h_flex()
                        .h(u(36.))
                        .px(u(12.))
                        .gap(u(6.))
                        .child(div().text_size(u(12.5)).font_weight(FontWeight::MEDIUM).text_color(c.muted).child(format!("{} file{}", d.files.len(), if d.files.len() == 1 { "" } else { "s" })))
                        .when(adds > 0, |el| el.child(div().text_size(u(11.5)).text_color(w.added).child(format!("+{adds}"))))
                        .when(dels > 0, |el| el.child(div().text_size(u(11.5)).text_color(w.removed).child(format!("−{dels}"))))
                        .child(div().flex_1())
                        .child(
                            crate::shell_widgets::icon_button("files-tree", icon(if tree { "list-tree" } else { "list" }))
                                .tooltip(if tree { "Show as a list" } else { "Show as a tree" })
                                .on_click(cx.listener(|_, _, _, cx| {
                                    changes_list::toggle_tree_mode(cx);
                                    cx.notify();
                                })),
                        ),
                )
                .when(entries.is_empty(), |el| el.child(div().px(u(14.)).text_size(u(12.5)).text_color(c.placeholder).child("No files in this commit.")))
                .child(div().flex_none().h(above))
                .children(rows.into_iter().enumerate().skip(in_view.start).take(in_view.len()).map(|(ix, row)| match row {
                    Row::Folder { path, name, depth, files, collapsed } => div()
                        .id(("cfolder", ix))
                        .cursor_pointer()
                        .hover(|s| s.bg(c.hover))
                        .child(changes_list::folder_row_content(&name, depth, files, collapsed, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.collapsed.remove(&path) {
                                this.collapsed.insert(path.clone());
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                    Row::File { entry, depth } => {
                        let e = entries[entry].clone();
                        let selected = self.selected.as_deref() == Some(e.path.as_str());
                        let (p1, p2) = (e.path.clone(), e.path.clone());
                        div()
                            .id(("cfile", ix))
                            .group("file-row")
                            .cursor_pointer()
                            .when(!selected, |d| d.hover(|s| s.bg(c.hover)))
                            .child(changes_list::file_row_content(&e, depth, tree, false, selected, cx))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, _| this.menu_path = Some(p1.clone())))
                            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                this.selected = Some(p2.clone());
                                this.open_file(p2.clone(), ev.click_count() > 1, window, cx);
                            }))
                            .into_any_element()
                    }
                }))
                .child(div().flex_none().h(below))
                .child(div().h(u(16.))),
            )
            .context_menu(move |menu, _, cx| {
                use crate::shell_menu::item;
                let Some(this) = weak.upgrade() else { return menu };
                let Some(path) = this.read(cx).menu_path.clone() else { return menu };
                let project = this.read(cx).project.clone();
                let p2 = path.clone();
                let (hp, hpath) = (project.clone(), path.clone());
                crate::shell_menu::menu(menu)
                    .item(item("File history").icon(icon("history")).on_click(move |_, window, cx| crate::file_tree_history::open(hp.clone(), hpath.clone(), false, window, cx)))
                    .separator()
                    .item(item("Copy path").icon(IconName::Copy).on_click(move |_, _, cx| copy(path.clone(), cx))).item(item(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Reveal in file manager" }).on_click(move |_, _, cx| {
                    let p = p2.clone();
                    project.read(cx).call(cx, move |s| gitnoob_core::work::reveal(s, &p)).detach();
                }))
            })
            .into_any_element()
    }
}
