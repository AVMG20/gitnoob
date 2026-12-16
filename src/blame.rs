//! The blame column beside the editor and its popover. Runs come from `blame::of` (the committed
//! file plus, for the working tree, the bytes on disk), so the column numbers the lines you see;
//! uncommitted lines say "Not committed yet". OWNER: work agent.
use crate::diff_style::{code_font, icon, work};
use crate::graph_util::{self, copy, freshness, relative_time, with_alpha};
use crate::project::Project;
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gitnoob_core::blame::BlameRun;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::EditorState;
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{IconName, Sizable as _, h_flex, v_flex};
use std::rc::Rc;

/// Width of the column (design px).
pub const WIDTH: f32 = 210.;

pub enum BlameEvent {
    Open(CenterItem),
    Close,
}

pub struct BlameColumn {
    project: Entity<Project>,
    path: String,
    at: Option<String>,
    editor: Entity<EditorState>,
    runs: Rc<Vec<BlameRun>>,
    /// Line (0-based) → index into `runs`.
    by_line: Rc<Vec<u32>>,
    error: Option<String>,
    popup: Option<(usize, Pixels, Option<String>)>,
    menu_line: Option<usize>,
    seq: u64,
}

impl EventEmitter<BlameEvent> for BlameColumn {}

impl BlameColumn {
    pub fn new(project: Entity<Project>, path: String, at: Option<String>, editor: Entity<EditorState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        let mut this = Self { project, path, at, editor, runs: Rc::new(Vec::new()), by_line: Rc::new(Vec::new()), error: None, popup: None, menu_line: None, seq: 0 };
        this.reload(cx);
        this
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let (path, at) = (self.path.clone(), self.at.clone());
        self.seq += 1;
        let seq = self.seq;
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::blame::of(s, &path, at.as_deref()));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.seq != seq {
                    return;
                }
                match result {
                    Ok(runs) => {
                        let mut by_line = Vec::new();
                        for (i, r) in runs.iter().enumerate() {
                            let start = r.start.saturating_sub(1);
                            if by_line.len() < start + r.lines {
                                by_line.resize(start + r.lines, u32::MAX);
                            }
                            for l in start..start + r.lines {
                                by_line[l] = i as u32;
                            }
                        }
                        this.runs = Rc::new(runs);
                        this.by_line = Rc::new(by_line);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn line_at(&self, y: Pixels, cx: &App) -> Option<usize> {
        let st = self.editor.read(cx);
        let lh = st.line_height()?;
        let top = st.text_bounds()?.origin.y + st.scroll_offset().y;
        let row = ((y - top) / lh).floor();
        (row >= 0.).then_some(row as usize)
    }

    fn run_at(&self, line: usize) -> Option<usize> {
        self.by_line.get(line).copied().filter(|&i| i != u32::MAX).map(|i| i as usize)
    }

    fn click(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(line) = self.line_at(ev.position.y, cx) else { return };
        let Some(i) = self.run_at(line) else { return };
        if self.runs[i].uncommitted {
            return;
        }
        let y = ev.position.y;
        self.popup = Some((i, y, None));
        // The whole message.
        let oid = self.runs[i].oid.clone();
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::diff::commit_detail(s, &oid));
        cx.spawn(async move |this, cx| {
            if let Ok(d) = task.await {
                this.update(cx, |this, cx| {
                    if let Some(p) = this.popup.as_mut().filter(|p| p.0 == i) {
                        p.2 = Some(if d.body.trim().is_empty() { d.summary } else { format!("{}\n\n{}", d.summary, d.body.trim()) });
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    fn render_popup(&self, i: usize, top: Pixels, message: Option<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let r = &self.runs[i];
        let face = crate::avatar::face(&r.author, &r.email, 32., cx);
        let (oid, oid2, oid3, path) = (r.oid.clone(), r.oid.clone(), r.oid.clone(), self.path.clone());
        let project = self.project.clone();
        deferred(
            anchored().position(point(px(0.), top)).snap_to_window_with_margin(px(8.)).child(
                v_flex()
                    .id("blame-popup")
                    .occlude()
                    .ml(u(WIDTH + 8.))
                    .w(u(400.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c.border)
                    .bg(c.popover)
                    .shadow_lg()
                    .text_size(u(13.))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.popup = None;
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .gap(u(10.))
                            .p(u(12.))
                            .child(face)
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(r.author.clone()))
                                    .child(div().text_size(u(12.)).text_color(c.muted).truncate().child(format!("{} · {} · {}", r.email, graph_util::full_time(r.time), relative_time(r.time)))),
                            ),
                    )
                    .child(
                        div()
                            .id("blame-msg")
                            .px(u(12.))
                            .pb(u(10.))
                            .max_h(u(200.))
                            .overflow_y_scroll()
                            .whitespace_normal()
                            .child(message.unwrap_or_else(|| r.summary.clone())),
                    )
                    .child(
                        h_flex()
                            .p(u(8.))
                            .gap(u(6.))
                            .border_t_1()
                            .border_color(c.border)
                            .child(
                                Button::new("blame-hash")
                                    .label(r.short.clone())
                                    .icon(IconName::Copy)
                                    .ghost()
                                    .small()
                                    .tooltip("Copy hash")
                                    .on_click(move |_, _, cx| copy(oid.clone(), cx)),
                            )
                            .child(div().flex_1())
                            .child(Button::new("blame-change").label("Show this file's change").small().on_click(cx.listener(move |this, _, _, cx| {
                                this.popup = None;
                                cx.emit(BlameEvent::Open(CenterItem::CommitFile { oid: oid2.clone(), path: path.clone(), diff: true, keep: false }));
                            })))
                            .child(Button::new("blame-graph").label("Show in graph").ghost().small().on_click(cx.listener(move |this, _, _, cx| {
                                this.popup = None;
                                project.update(cx, |p, cx| p.reveal_commit(oid3.clone(), cx));
                            }))),
                    ),
            ),
        )
        .with_priority(3)
    }
}

impl Render for BlameColumn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let runs = self.runs.clone();
        let by_line = self.by_line.clone();
        let editor = self.editor.clone();
        let font = code_font(cx);
        let font_size = px(f32::from(crate::diff_style::code_size(cx)) * 0.9);
        let muted = c.muted;
        let faint = c.placeholder;
        let border = c.border;
        let recessed = w.recessed;
        let weak = cx.entity().downgrade();
        div()
            .id("blame")
            .size_full()
            .relative()
            .bg(recessed)
            .border_r_1()
            .border_color(border)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| this.click(ev, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, _, cx| this.menu_line = this.line_at(ev.position.y, cx)))
            .on_scroll(cx.listener(|this, _, _, cx| {
                if this.popup.take().is_some() {
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let st = editor.read(cx);
                        let (Some(lh), Some(text)) = (st.line_height(), st.text_bounds()) else { return };
                        let lines = gpui_component::input::RopeExt::lines_len(st.text());
                        let top = text.origin.y + st.scroll_offset().y;
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            let first = (((bounds.origin.y - top) / lh).floor().max(0.)) as usize;
                            let last = ((((bounds.bottom() - top) / lh).ceil()) as usize).min(lines);
                            for line in first..last {
                                let y = top + lh * line as f32;
                                let run = by_line.get(line).copied().filter(|&i| i != u32::MAX).map(|i| &runs[i as usize]);
                                let first_of_run = run.is_some_and(|r| r.start.saturating_sub(1) == line);
                                let color = run.map(|r| if r.uncommitted { faint } else { crate::avatar::tint(&r.email) }).unwrap_or(faint);
                                // A faint wash, stronger for newer commits, and a bar in the author's colour.
                                if let Some(r) = run {
                                    if !r.uncommitted {
                                        let wash = with_alpha(color, 0.03 + 0.07 * freshness(r.time));
                                        window.paint_quad(fill(Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, lh)), wash));
                                    }
                                }
                                window.paint_quad(fill(Bounds::new(point(bounds.right() - px(4.), y), gpui::size(px(3.), lh)), with_alpha(color, 0.85)));
                                let label: SharedString = match run {
                                    None => "".into(),
                                    Some(r) if !first_of_run => {
                                        let _ = r;
                                        "".into()
                                    }
                                    Some(r) if r.uncommitted => "Not committed yet".into(),
                                    Some(r) => format!("{:<10} {}", graph_util::short_date(r.time).replace(' ', "\u{a0}"), r.author).into(),
                                };
                                if label.is_empty() {
                                    continue;
                                }
                                let run_style = TextRun { len: label.len(), font: gpui::font(font.clone()), color: if run.is_some_and(|r| r.uncommitted) { faint } else { muted }, background_color: None, underline: None, strikethrough: None };
                                let shaped = window.text_system().shape_line(label, font_size, &[run_style], None);
                                let _ = shaped.paint(point(bounds.origin.x + px(8.), y + (lh - font_size * 1.2) / 2.), font_size * 1.2, TextAlign::Left, None, window, cx);
                            }
                        });
                    },
                )
                .size_full(),
            )
            .when_some(self.popup.clone(), |d, (i, top, msg)| d.child(self.render_popup(i, top, msg, cx)))
            .context_menu(move |menu, _, cx| {
                use crate::shell_menu::item;
                let Some(this) = weak.upgrade() else { return menu };
                let (run, project) = {
                    let t = this.read(cx);
                    (t.menu_line.and_then(|l| t.run_at(l)).map(|i| t.runs[i].clone()), t.project.clone())
                };
                let mut menu = crate::shell_menu::menu(menu);
                if let Some(r) = run.filter(|r| !r.uncommitted) {
                    let (o1, o2) = (r.oid.clone(), r.oid.clone());
                    menu = menu
                        .item(item("Copy commit hash").icon(IconName::Copy).on_click(move |_, _, cx| copy(o1.clone(), cx)))
                        .item(item("Show in graph").icon(icon("git-commit-horizontal")).on_click(move |_, _, cx| project.update(cx, |p, cx| p.reveal_commit(o2.clone(), cx))))
                        .separator();
                }
                let w = weak.clone();
                menu.item(item("Close Annotations").on_click(move |_, _, cx| {
                    w.update(cx, |_, cx| cx.emit(BlameEvent::Close)).ok();
                }))
            })
    }
}
