//! File history and folder history (the Files tree's and the changes list's Git menu): the last
//! commits that touched a path, in a small dialog. A file's commit opens what it did to that file;
//! a folder's commit is selected in the graph. ↑ ↓ ↵ work, Esc closes.
use crate::diff_style::code_font;
use crate::graph_util::relative_time;
use crate::project::Project;
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gitnoob_core::blame::FileCommit;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{WindowExt as _, h_flex};

const LIMIT: usize = 200;

pub fn open(project: Entity<Project>, path: String, folder: bool, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| FileHistory::new(project, path.clone(), folder, cx));
    let title = SharedString::from(if folder { format!("{}/", path.trim_end_matches('/')) } else { path });
    window.open_dialog(cx, move |d, window, cx| {
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
        d.w(px(620.)).title(title.clone()).child(view.clone())
    });
}

pub struct FileHistory {
    project: Entity<Project>,
    path: String,
    folder: bool,
    commits: Option<Result<Vec<FileCommit>, String>>,
    selected: usize,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl FileHistory {
    fn new(project: Entity<Project>, path: String, folder: bool, cx: &mut Context<Self>) -> Self {
        let p = path.clone();
        let task = project.read(cx).call(cx, move |s| gitnoob_core::blame::history_of(s, &p, LIMIT, folder));
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                this.commits = Some(res);
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self { project, path, folder, commits: None, selected: 0, scroll: ScrollHandle::new(), focus: cx.focus_handle() }
    }

    fn pick(&mut self, ix: usize, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(list)) = &self.commits else { return };
        let Some(fc) = list.get(ix) else { return };
        let oid = fc.oid.clone();
        let (path, folder) = (self.path.clone(), self.folder);
        window.close_dialog(cx);
        self.project.update(cx, |p, cx| {
            if folder {
                p.reveal_commit(oid, cx);
            } else {
                p.open(CenterItem::CommitFile { oid, path, diff: true, keep }, cx);
            }
        });
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = match &self.commits {
            Some(Ok(l)) if !l.is_empty() => l.len(),
            _ => return,
        };
        self.selected = (self.selected as isize + by).clamp(0, n as isize - 1) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }
}

impl Focusable for FileHistory {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FileHistory {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let height = (f32::from(window.viewport_size().height) - 220.).clamp(160., 480.);
        let body: AnyElement = match &self.commits {
            None => div().h(u(32.)).into_any_element(),
            Some(Err(e)) => div().py(u(8.)).text_size(u(13.)).text_color(c.danger).whitespace_normal().child(e.clone()).into_any_element(),
            Some(Ok(list)) if list.is_empty() => div().py(u(8.)).text_size(u(13.)).text_color(c.muted).child("No commits touch this yet.").into_any_element(),
            Some(Ok(list)) => div()
                .id("history-list")
                .max_h(px(height))
                .track_scroll(&self.scroll)
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .children(list.iter().enumerate().map(|(ix, fc)| {
                    let on = ix == self.selected;
                    // One line per commit: message, author, date, hash. The meta columns never wrap.
                    h_flex()
                        .id(("hist", ix))
                        .flex_none()
                        .h(u(30.))
                        .px(u(8.))
                        .gap(u(10.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(u(13.))
                        .whitespace_nowrap()
                        .when(on, |d| d.bg(c.selected))
                        .when(!on, |d| d.hover(|s| s.bg(c.hover)))
                        .child(div().flex_1().min_w_0().truncate().child(if fc.summary.is_empty() { fc.short.clone() } else { fc.summary.clone() }))
                        .child(div().flex_none().w(u(110.)).truncate().text_size(u(12.)).text_color(c.muted).child(fc.author.clone()))
                        .child(div().flex_none().w(u(82.)).text_right().text_size(u(12.)).text_color(c.muted).child(relative_time(fc.time)))
                        .child(div().flex_none().w(u(56.)).text_right().text_size(u(12.)).font_family(code_font(cx)).text_color(c.placeholder).child(fc.short.clone()))
                        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| this.pick(ix, ev.click_count() > 1, window, cx)))
                }))
                .into_any_element(),
        };
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| match ev.keystroke.key.as_str() {
                "up" => this.step(-1, cx),
                "down" => this.step(1, cx),
                "enter" => this.pick(this.selected, true, window, cx),
                _ => {}
            }))
            .child(body)
    }
}

/// Opens a working-tree file in File mode with the blame column on (the column stays on for files
/// opened after it, as the file tab's own toggle does).
pub fn blame(project: &Entity<Project>, path: String, cx: &mut App) {
    crate::shell_store::update(cx, |s| s.blame = true);
    project.update(cx, |p, cx| p.open(CenterItem::WorkFile { path, diff: false, staged: false, line: None, keep: true }, cx));
}
