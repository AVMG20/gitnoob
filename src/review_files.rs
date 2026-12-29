//! The review's Files tab, laid out like a commit's files: the changed-file list on the right
//! (path or tree, status icons, +/− counts, viewed ticks, remark counts, a filter and the
//! progress; its edge drags) and one file at a time beside it. The file shows its diff, with threads, the line
//! remark being written and the held-back remarks under their lines (the "+" beside a hovered
//! line starts a remark), or after Tab its whole text at the review's head, read-only with
//! change bars. ↑ ↓ walk the files. OWNER: core agent.
use crate::changes_list::{self, Row};
use crate::diff_style::{icon, work};
use crate::markdown::markdown;
use crate::review_conversation::{ThreadCtx, render_thread};
use crate::review_model::{LineKey, Thread};
use crate::review_ui::*;
use crate::review_view::{FileFilter, ReviewView};
use crate::shell_widgets::EdgeEvent;
use crate::theme::{u, ui};
use gitnoob_core::forge::PendingComment;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::diff::{Diff, DiffAnnotation, DiffHoverHighlight, DiffLinePosition, DiffSide};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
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

const RAIL_MIN: f32 = 200.;
/// What the diff beside the list keeps.
const DIFF_MIN: f32 = 360.;

/// The file list's width in a pane this wide: what it was dragged to, or (`dragged` 0) a share of
/// the pane. The diff always keeps its room.
fn rail_width(pane: f32, dragged: f32) -> f32 {
    let wanted = if dragged > 0. { dragged } else { (pane * 0.26).clamp(240., 460.) };
    wanted.min(pane - DIFF_MIN).max(RAIL_MIN)
}

impl ReviewView {
    pub(crate) fn render_files(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.files.is_empty() {
            return if self.loading.files {
                crate::review_view::skeleton_rows(6, cx).into_any_element()
            } else {
                empty_state("file-diff", "No files in this review.", None, cx).into_any_element()
            };
        }
        if self.selected_path.is_none() {
            if let Some(path) = self.visible_files().into_iter().next() {
                self.show_file(path, cx);
            }
        }
        let body = self.render_file_body(window, cx);
        let weak = cx.entity().downgrade();
        let edge = crate::shell_widgets::resize_edge("rv-files-resize", Axis::Horizontal, self.rail_edge.clone(), move |ev, window, cx| {
            weak.update(cx, |this, cx| this.resize_rail(ev, window, cx)).ok();
        }, cx);
        let rail = rail_width(self.width, self.rail_width);
        h_flex()
            .key_context("ReviewFiles")
            .relative()
            .size_full()
            .items_start()
            .child(v_flex().flex_1().min_w_0().h_full().child(self.render_file_bar(cx)).child(div().flex_1().min_h_0().child(body)))
            .child(self.render_file_rail(cx))
            // Over the border between the two, above both.
            .child(edge.absolute().top_0().bottom_0().right(u(rail - 4.)).w(u(8.)))
            .into_any_element()
    }

    /// The list's edge was pressed, dragged, let go or double clicked (back to its own width).
    fn resize_rail(&mut self, ev: EdgeEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            EdgeEvent::Start(x) => self.rail_grab = (x, rail_width(self.width, self.rail_width)),
            EdgeEvent::Move(x) => {
                let (x0, w0) = self.rail_grab;
                let moved = (x - x0) / u(1.).to_pixels(window.rem_size());
                self.rail_width = rail_width(self.width, (w0 - moved).max(RAIL_MIN));
            }
            EdgeEvent::End | EdgeEvent::Reset => {
                if ev == EdgeEvent::Reset {
                    self.rail_width = 0.;
                }
                let w = self.rail_width.round();
                crate::shell_store::update(cx, |s| s.review_files_width = w);
            }
        }
        cx.notify();
    }

    fn render_file_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let w = work(cx);
        let (adds, dels) = self.files.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
        let total = self.files.len();
        let viewed = self.files.iter().filter(|f| self.viewed.contains(&f.path)).count();
        let unread = total - viewed;
        let open = self.files.iter().filter(|f| self.folded.open_for(&f.path) > 0).count();
        let (entries, rows) = self.rail_rows();
        let tree = changes_list::tree_mode();
        let selected = self.selected_path.clone();
        let filter = self.filter;
        let weak = cx.entity().downgrade();
        let filter_menu = crate::shell_widgets::icon_button("rv-files-filter", ico("funnel"))
            .selected(filter != FileFilter::All)
            .tooltip("Filter the files")
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                [("All files", total, FileFilter::All), ("Not viewed yet", unread, FileFilter::Unread), ("With open threads", open, FileFilter::Open)].into_iter().fold(crate::shell_menu::menu(menu), |menu, (label, n, which)| {
                    let weak = weak.clone();
                    menu.item(crate::shell_menu::item(label).checked(filter == which).keys(n.to_string()).on_click(move |_, _, cx| {
                        weak.update(cx, |this, cx| {
                            this.filter = which;
                            cx.notify();
                        })
                        .ok();
                    }))
                })
            });
        // What the list holds: the progress, or the filter it is under.
        let summary = match filter {
            FileFilter::Unread => format!("{unread} not viewed yet"),
            FileFilter::Open => format!("{open} with open threads"),
            FileFilter::All => format!("{viewed} of {total} viewed"),
        };
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(ix, row)| match row {
                Row::Folder { path, name, depth, files, collapsed } => div()
                    .id(("rv-folder", ix))
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hover))
                    .child(changes_list::folder_row_content(&name, depth, files, collapsed, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.rail_collapsed.remove(&path) {
                            this.rail_collapsed.insert(path.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
                Row::File { entry, depth } => {
                    let e = entries[entry].clone();
                    let path = e.path.clone();
                    let is_sel = selected.as_deref() == Some(path.as_str());
                    let is_viewed = self.viewed.contains(&path);
                    let remarks = self.folded.count_for(&path) + self.pending.iter().filter(|p| p.path == path).count();
                    let (p_click, p_tick, p_menu) = (path.clone(), path.clone(), path.clone());
                    let weak = cx.entity().downgrade();
                    let old = e.from.clone();
                    div()
                        .id(("rv-file", ix))
                        .group("rv-file-row")
                        .cursor_pointer()
                        .when(is_sel, |d| d.bg(c.selected))
                        .when(!is_sel, |d| d.hover(|s| s.bg(c.hover)))
                        .child(
                            h_flex()
                                .w_full()
                                .pr(u(10.))
                                // A file marked viewed fades, like a read mail.
                                .child(div().flex_1().min_w_0().when(is_viewed, |d| d.opacity(0.45)).child(changes_list::file_row_content(&e, depth, tree, false, false, cx)))
                                .when(remarks > 0, |el| el.child(h_flex().flex_none().gap(u(3.)).mr(u(8.)).text_size(u(11.5)).text_color(c.muted).child(ico("message-square").size(u(11.))).child(remarks.to_string())))
                                .child(
                                    div()
                                        .id(("rv-file-tick", ix))
                                        .flex_none()
                                        .size(u(16.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(3.))
                                        .when(is_viewed, |d| d.child(ico("check").size(u(13.)).text_color(w.added)))
                                        .when(!is_viewed, |d| d.border_1().border_color(c.muted).invisible().group_hover("rv-file-row", |s| s.visible()))
                                        .tooltip(move |window, cx| Tooltip::new(if is_viewed { "Mark as not viewed" } else { "Mark as viewed" }).build(window, cx))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_viewed(&p_tick, cx);
                                        })),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.focus, cx);
                            this.show_file(p_click.clone(), cx);
                        }))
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
                        .into_any_element()
                }
            })
            .collect();
        let empty = rows.is_empty();
        let progress = if total == 0 { 0. } else { viewed as f32 / total as f32 };
        v_flex()
            .flex_none()
            .w(u(rail_width(self.width, self.rail_width)))
            .h_full()
            .bg(c.sidebar)
            .border_l_1()
            .border_color(c.border)
            .child(
                h_flex()
                    .flex_none()
                    .h(u(40.))
                    .pl(u(12.))
                    .pr(u(8.))
                    .gap(u(6.))
                    .when(viewed == total, |el| el.child(ico("circle-check").size(u(13.)).text_color(w.added)))
                    .child(div().min_w_0().truncate().text_size(u(13.)).text_color(c.muted).child(summary))
                    .when(adds > 0, |el| el.child(div().flex_none().text_size(u(12.)).text_color(w.added).child(format!("+{adds}"))))
                    .when(dels > 0, |el| el.child(div().flex_none().text_size(u(12.)).text_color(w.removed).child(format!("−{dels}"))))
                    .child(div().flex_1())
                    .child(filter_menu)
                    .child(
                        crate::shell_widgets::icon_button("rv-files-tree", icon(if tree { "list-tree" } else { "list" }))
                            .tooltip(if tree { "Show as a list" } else { "Show as a tree" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                changes_list::toggle_tree_mode(cx);
                                // The rows moved: keep the selected one in sight.
                                if let Some(p) = this.selected_path.clone() {
                                    this.show_file(p, cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
            // The line under it fills up as files are viewed.
            .child(div().flex_none().h(px(2.)).w_full().mb(u(6.)).bg(c.border).child(div().h_full().w(relative(progress)).bg(w.added)))
            .child(
                div()
                    .id("rv-file-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.rail_scroll)
                    .children(rows)
                    .when(empty, |el| el.child(div().p(u(14.)).text_size(u(12.5)).text_color(c.placeholder).child("Nothing left under that filter."))),
            )
            .into_any_element()
    }

    /// The selected file's bar, like a file tab's: path, counts, remarks, the layout, Diff | File,
    /// and "Viewed, next".
    fn render_file_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let w = work(cx);
        let Some(path) = self.selected_path.clone() else { return div().into_any_element() };
        let Some(file) = self.files.iter().find(|f| f.path == path).cloned() else { return div().into_any_element() };
        let (folder, name) = match path.rsplit_once('/') {
            Some((f, n)) => (f.to_string(), n.to_string()),
            None => (String::new(), path.clone()),
        };
        let viewed = self.viewed.contains(&path);
        let unread = self.files.iter().filter(|f| !self.viewed.contains(&f.path)).count();
        let remarks = self.folded.count_for(&path) + self.pending.iter().filter(|p| p.path == path).count();
        let block = self.file_block(&path);
        let as_file = self.showing_file();
        let split = self.split;
        // The file pane's width: a narrow one drops the folder and the labels.
        let pane = self.width - rail_width(self.width, self.rail_width);
        let tight = pane < 640.;
        let file_icon = if crate::editor_lang::is_image(&path) {
            "image"
        } else {
            match crate::editor_lang::for_path(&path) {
                "text" | "markdown" => "file-text",
                "json" | "toml" | "yaml" => "braces",
                _ => "file-code",
            }
        };
        let weak = cx.entity().downgrade();
        let p_viewed = path.clone();
        h_flex()
            .flex_none()
            .h(u(40.))
            .px(u(10.))
            .gap(u(8.))
            .overflow_hidden()
            .border_b_1()
            .border_color(c.border)
            .bg(c.bg)
            .child(icon(file_icon).size(u(15.)).flex_none().text_color(c.muted))
            .child(
                h_flex()
                    .min_w_0()
                    .flex_shrink(1.)
                    .gap(u(5.))
                    .text_size(u(13.))
                    .when(!folder.is_empty() && !tight, |d| d.child(div().min_w(u(24.)).flex_shrink(1.).truncate().text_color(c.muted).child(folder.clone())).child(div().flex_none().text_color(c.placeholder).child("/")))
                    .child(div().min_w(u(60.)).flex_shrink(1.).truncate().text_size(u(13.5)).font_weight(FontWeight::MEDIUM).when(file.status == "deleted", |d| d.line_through()).child(name)),
            )
            .when_some(file.old_path.clone().filter(|_| !tight), |d, from| d.child(div().flex_none().text_size(u(12.)).text_color(w.renamed).child(changes_list::moved_from(&path, &from))))
            .child(
                h_flex()
                    .flex_none()
                    .gap(u(6.))
                    .text_size(u(12.5))
                    .when(file.additions > 0, |d| d.child(div().text_color(w.added).child(format!("+{}", file.additions))))
                    .when(file.deletions > 0, |d| d.child(div().text_color(w.removed).child(format!("−{}", file.deletions)))),
            )
            .when(remarks > 0, |el| el.child(h_flex().flex_none().gap(u(4.)).text_size(u(12.)).text_color(c.muted).child(ico("message-square").size(u(12.))).child(remarks.to_string())))
            .child(div().flex_1())
            .when(!as_file, |d| {
                d.child(
                    crate::shell_widgets::icon_button("rv-diff-layout", icon("columns-2"))
                        .selected(split)
                        .tooltip(if split { "Unified diff" } else { "Side by side" })
                        .on_click(cx.listener(move |this, _, _, cx| this.set_split(!split, cx))),
                )
            })
            .child({
                let weak = weak.clone();
                crate::shell_widgets::segmented("rv-mode", &["Diff", "File"], usize::from(as_file), move |ix, window, cx| {
                    weak.update(cx, |this, cx| {
                        let file = ix == 1;
                        let blocked = this.selected_path.as_deref().is_some_and(|p| this.file_block(p).is_some());
                        if !(file && blocked) {
                            this.choose_mode(file, window, cx);
                        }
                    })
                    .ok();
                }, cx)
                .flex_none()
                .h(u(28.))
                .when_some(block, |d, why| d.opacity(0.6).tooltip(move |window, cx| Tooltip::new(why).build(window, cx)))
                .when(block.is_none(), |d| d.tooltip(|window, cx| Tooltip::new("Diff or the whole file at the review's head (Tab)").build(window, cx)))
            })
            .when(viewed, |d| {
                d.child(
                    Button::new("rv-viewed")
                        .flex_none()
                        .small()
                        .ghost()
                        .icon(ico("check").text_color(w.added))
                        .when(!tight, |b| b.label("Viewed"))
                        .tooltip("Mark as not viewed")
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_viewed(&p_viewed, cx))),
                )
            })
            // One button: it marks the file viewed and goes on, for as long as there is a next one.
            .when(!viewed || unread > 0, |d| {
                let label = match (viewed, unread) {
                    (true, _) => "Next file",
                    (false, 1) => "Mark viewed",
                    (false, _) => "Viewed, next",
                };
                d.child(
                    Button::new("rv-viewed-next")
                        .flex_none()
                        .small()
                        .outline()
                        .icon(ico(if viewed { "arrow-right" } else { "check" }))
                        .when(!tight, |b| b.label(label))
                        .tooltip(if viewed { "Open the next file not viewed yet (⌘↵)" } else { "Mark this file viewed and open the next one that is not (⌘↵)" })
                        .on_click(cx.listener(|this, _, window, cx| this.viewed_next(window, cx))),
                )
            })
            .into_any_element()
    }

    /// The selected file: its text in File mode, its diff otherwise.
    fn render_file_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(path) = self.selected_path.clone() else {
            return empty_state("file-diff", "Pick a file on the right.", None, cx).into_any_element();
        };
        if self.showing_file() {
            let editor = self.file_editor(&path, window, cx);
            // Nothing came back (the head is not here and the forge did not help): say why
            // rather than show an empty editor.
            let failed = { let e = editor.read(cx); e.loaded && e.read.is_none() }.then(|| editor.read(cx).readonly_reason.clone().unwrap_or_default());
            return match failed {
                Some(why) => empty_state("file-x", "The file could not be read", Some(why.into()), cx).into_any_element(),
                None => div().size_full().child(editor).into_any_element(),
            };
        }
        let Some(file) = self.files.iter().find(|f| f.path == path) else { return div().into_any_element() };
        if file.binary {
            return empty_state("file-diff", "A binary file", Some("There are no lines to compare.".into()), cx).into_any_element();
        }
        if file.patch.trim().is_empty() || !self.parsed.contains_key(&path) {
            return empty_state("file-diff", "No diff to show", Some("The forge sent no patch for this file: it may be too large, or only its mode changed.".into()), cx).into_any_element();
        }
        self.render_diff(&path, cx)
    }

    fn render_diff(&mut self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let tctx = ThreadCtx::of(self, cx, false);
        // Every annotation on this file and what it shows, by id.
        let mut anns: Vec<DiffAnnotation> = Vec::new();
        let mut content: HashMap<SharedString, Ann> = HashMap::new();
        for ((p, side, line), threads) in &self.folded.by_line {
            if *line <= 0 || p != path {
                continue;
            }
            let id: SharedString = format!("t:{p}:{side}:{line}").into();
            anns.push(DiffAnnotation::line(id.clone(), DiffLinePosition::new(p.clone(), side_of(side), *line as usize)));
            content.insert(id, Ann::Threads(threads.clone()));
        }
        for p in self.pending.iter().filter(|p| p.path == path) {
            if self.draft.as_ref().is_some_and(|d| d.0 == p.path && d.1 == p.side && d.2 == p.line) {
                continue;
            }
            let id: SharedString = format!("p:{}:{}:{}", p.path, p.side, p.line).into();
            anns.push(DiffAnnotation::line(id.clone(), DiffLinePosition::new(p.path.clone(), side_of(&p.side), p.line.max(1) as usize)));
            content.insert(id, Ann::Pending(p.clone()));
        }
        if let Some(key) = self.draft.as_ref().filter(|k| k.0 == path) {
            let id: SharedString = "draft".into();
            anns.push(DiffAnnotation::line(id.clone(), DiffLinePosition::new(key.0.clone(), side_of(&key.1), key.2.max(1) as usize)));
            content.insert(id, Ann::Draft(key.clone()));
        }
        let content = Rc::new(content);
        let draft_input = self.draft_input.clone();
        let weak = cx.entity().downgrade();
        let busy = self.acting.is_some();
        let weak_add = weak.clone();
        // The bar above names the file: no header of the diff's own.
        Diff::new(&self.diff)
            .size_full()
            .header_visible(false)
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

#[cfg(test)]
mod tests {
    use super::rail_width;

    #[::core::prelude::v1::test]
    fn the_file_list_keeps_what_it_was_dragged_to_while_the_diff_has_room() {
        assert_eq!(rail_width(1000., 0.), 260.);
        assert_eq!(rail_width(3000., 0.), 460.);
        assert_eq!(rail_width(1600., 700.), 700.);
        // A narrower window takes it from the list, never below its minimum.
        assert_eq!(rail_width(900., 700.), 540.);
        assert_eq!(rail_width(400., 700.), 200.);
    }
}
