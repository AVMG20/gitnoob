//! Images are drawn, not read as text: `ImageView` (File mode: fit, 100%, zoom by button, ⌘+/⌘−/⌘0
//! and ⌘-wheel, drag to pan) and `ImageDiff` (Diff mode: before | after side by side, or an onion
//! skin with a slider). Bytes come from `image::image_read` (work tree, index, HEAD, a commit or
//! its parent), sniffed, capped at 30 MB, LFS pointers reported. OWNER: work agent.
use crate::diff_style::{icon, work};
use crate::project::{Project, ProjectEvent};
use crate::theme::{u, ui};
use base64::Engine as _;
use gitnoob_core::image::Source;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_component::{Selectable as _, Sizable as _, h_flex, v_flex};
use std::sync::Arc;

const STEPS: [f32; 13] = [0.1, 0.25, 0.5, 0.75, 1., 1.5, 2., 3., 4., 6., 8., 12., 16.];

actions!(image_view, [ZoomIn, ZoomOut, ZoomFit]);

fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([
            KeyBinding::new("cmd-=", ZoomIn, Some("ImageView")),
            KeyBinding::new("cmd-+", ZoomIn, Some("ImageView")),
            KeyBinding::new("cmd--", ZoomOut, Some("ImageView")),
            KeyBinding::new("cmd-0", ZoomFit, Some("ImageView")),
        ]);
    });
}

/// One side of an image, read.
#[derive(Clone)]
pub struct Picture {
    pub image: Option<Arc<RenderImage>>,
    pub size: Option<(u32, u32)>,
    pub bytes: u64,
    pub mime: Option<String>,
    pub note: Option<SharedString>,
    pub missing: bool,
}

impl Picture {
    pub fn facts(&self) -> String {
        let mut parts = Vec::new();
        if let Some((w, h)) = self.size {
            parts.push(format!("{w} × {h}"));
        }
        if self.bytes > 0 {
            parts.push(human_size(self.bytes));
        }
        if let Some(m) = &self.mime {
            parts.push(m.trim_start_matches("image/").trim_end_matches("+xml").to_uppercase());
        }
        parts.join(" · ")
    }
}

pub fn human_size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.)
    } else {
        format!("{:.1} MB", n as f64 / (1024. * 1024.))
    }
}

fn read(read: gitnoob_core::image::ImageRead, svg: &SvgRenderer) -> Picture {
    let mut p = Picture { image: None, size: None, bytes: read.size, mime: read.mime.clone(), note: None, missing: read.missing };
    if read.missing {
        p.note = Some("Not there.".into());
    } else if read.too_large {
        p.note = Some(format!("Too large to preview: {}, over the 30 MB the viewer reads.", human_size(read.size)).into());
    } else if read.lfs.is_some() {
        p.note = Some("Stored with Git LFS: this is the pointer, not the image.".into());
    } else if let Some(data) = read.data {
        match base64::engine::general_purpose::STANDARD.decode(data) {
            Ok(bytes) => {
                p.size = dimensions(&bytes);
                match crate::avatar::sniff(&bytes) {
                    Some(format) => match Image::from_bytes(format, bytes).to_image_data(svg.clone()) {
                        Ok(img) => p.image = Some(img),
                        Err(_) => p.note = Some("Not an image this viewer can show.".into()),
                    },
                    None => p.note = Some("Not an image this viewer can show.".into()),
                }
            }
            Err(_) => p.note = Some("Not an image this viewer can show.".into()),
        }
    } else {
        p.note = Some("Not an image this viewer can show.".into());
    }
    p
}

fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if let Ok(r) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() {
        if let Ok(d) = r.into_dimensions() {
            return Some(d);
        }
    }
    // An SVG's width/height attributes.
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]);
    let attr = |name: &str| -> Option<u32> {
        let at = head.find(&format!(" {name}=\""))? + name.len() + 3;
        let rest = &head[at..];
        let num: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        num.parse::<f32>().ok().map(|f| f as u32)
    };
    Some((attr("width")?, attr("height")?))
}

/// Reads one side on a background thread.
pub fn load(project: &Entity<Project>, path: &str, source: Source, commit: Option<String>, cx: &App) -> Task<Result<Picture, String>> {
    let path = path.to_string();
    // Decoded on the background thread too, so drawing it never waits.
    let svg = cx.svg_renderer();
    project.read(cx).call(cx, move |s| gitnoob_core::image::image_read(s, &path, source, commit.as_deref()).map(|r| read(r, &svg)))
}

/// Takes a picture out of the windows' sprite atlas. GPUI keeps every image it has drawn there
/// until told otherwise, so a view that goes (or reads its file again) has to say so, or a long
/// session keeps every image it ever showed.
fn forget(p: Option<Picture>, cx: &mut App) {
    if let Some(img) = p.and_then(|p| p.image) {
        cx.drop_image(img, None);
    }
}

fn checkerboard(cx: &App) -> Hsla {
    if crate::graph_util::is_dark(cx) { rgb(0x1a1c20).into() } else { rgb(0xf0f0f2).into() }
}

pub struct ImageView {
    project: Entity<Project>,
    path: String,
    source: Source,
    commit: Option<String>,
    picture: Option<Picture>,
    error: Option<String>,
    /// `None` = fit.
    zoom: Option<f32>,
    pan: Point<Pixels>,
    drag_from: Option<Point<Pixels>>,
    viewport: Bounds<Pixels>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl ImageView {
    pub fn new(project: Entity<Project>, path: String, source: Source, commit: Option<String>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let mut subs = Vec::new();
        if source == Source::Work {
            subs.push(cx.subscribe(&project, |this: &mut Self, _, ev: &ProjectEvent, cx| {
                if matches!(ev, ProjectEvent::Refreshed(r) if r.status) {
                    this.reload(cx);
                }
            }));
        }
        subs.push(cx.on_release(|this: &mut Self, cx| forget(this.picture.take(), cx)));
        let mut this = Self { project, path, source, commit, picture: None, error: None, zoom: None, pan: Point::default(), drag_from: None, viewport: Bounds::default(), focus: cx.focus_handle(), _subs: subs };
        this.reload(cx);
        this
    }

    pub fn picture(&self) -> Option<&Picture> {
        self.picture.as_ref()
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let task = load(&self.project, &self.path, self.source, self.commit.clone(), cx);
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| {
                match r {
                    Ok(p) => {
                        let old = this.picture.replace(p);
                        forget(old, cx);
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

    fn fit_scale(&self) -> f32 {
        let Some((w, h)) = self.picture.as_ref().and_then(|p| p.size) else { return 1. };
        let vw = f32::from(self.viewport.size.width) - 48.;
        let vh = f32::from(self.viewport.size.height) - 48.;
        if vw <= 0. || vh <= 0. {
            return 1.;
        }
        (vw / w as f32).min(vh / h as f32).min(1.)
    }

    fn scale(&self) -> f32 {
        self.zoom.unwrap_or_else(|| self.fit_scale())
    }

    fn step(&mut self, up: bool, cx: &mut Context<Self>) {
        let cur = self.scale();
        let next = if up { STEPS.iter().copied().find(|&s| s > cur + 0.001).unwrap_or(16.) } else { STEPS.iter().rev().copied().find(|&s| s < cur - 0.001).unwrap_or(0.1) };
        self.zoom = Some(next);
        cx.notify();
    }
}

impl Focusable for ImageView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ImageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let scale = self.scale();
        let pct = format!("{}%", (scale * 100.).round());
        let picture = self.picture.clone();
        let facts = picture.as_ref().map(|p| p.facts()).unwrap_or_default();
        let weak = cx.entity().downgrade();
        let body: AnyElement = match (&picture, &self.error) {
            (_, Some(e)) => div().p(u(24.)).text_color(c.danger).child(e.clone()).into_any_element(),
            (None, _) => div().into_any_element(),
            (Some(p), _) if p.image.is_none() => div().p(u(24.)).text_color(c.muted).child(p.note.clone().unwrap_or_default()).into_any_element(),
            (Some(p), _) => {
                let img_el = gpui::img(p.image.clone().unwrap());
                let img_el = match p.size {
                    Some((w, h)) => img_el.w(px(w as f32 * scale)).h(px(h as f32 * scale)),
                    None => img_el.size_full().object_fit(ObjectFit::Contain),
                };
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(div().relative().left(self.pan.x).top(self.pan.y).child(img_el))
                    .into_any_element()
            }
        };
        v_flex()
            .id("image-view")
            .key_context("ImageView")
            .track_focus(&self.focus)
            .size_full()
            .bg(c.bg)
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &ZoomFit, _, cx| {
                this.zoom = None;
                this.pan = Point::default();
                cx.notify();
            }))
            .child(
                h_flex()
                    .flex_none()
                    .h(u(36.))
                    .px(u(10.))
                    .gap(u(4.))
                    .border_b_1()
                    .border_color(c.border)
                    .text_size(u(12.5))
                    .child(div().text_color(c.muted).child(facts))
                    .child(div().flex_1())
                    .child(Button::new("fit").label("Fit").ghost().xsmall().selected(self.zoom.is_none()).tooltip("Fit (⌘0)").on_click(cx.listener(|this, _, _, cx| {
                        this.zoom = None;
                        this.pan = Point::default();
                        cx.notify();
                    })))
                    .child(Button::new("actual").label("100%").ghost().xsmall().on_click(cx.listener(|this, _, _, cx| {
                        this.zoom = Some(1.);
                        cx.notify();
                    })))
                    .child(Button::new("zoom-out").icon(icon("minus")).ghost().xsmall().tooltip("Zoom out (⌘−)").on_click(cx.listener(|this, _, _, cx| this.step(false, cx))))
                    .child(div().w(u(48.)).text_center().text_color(c.muted).child(pct))
                    .child(Button::new("zoom-in").icon(icon("plus")).ghost().xsmall().tooltip("Zoom in (⌘+)").on_click(cx.listener(|this, _, _, cx| this.step(true, cx)))),
            )
            .child(
                div()
                    .id("image-body")
                    .flex_1()
                    .min_h_0()
                    .bg(checkerboard(cx))
                    .cursor_grab()
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                        if ev.modifiers.platform || ev.modifiers.control {
                            let dy = f32::from(ev.delta.pixel_delta(px(16.)).y);
                            let cur = this.scale();
                            this.zoom = Some((cur * (1. + dy * 0.005)).clamp(0.05, 16.));
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.drag_from = Some(ev.position);
                    }))
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        if let (Some(from), Some(MouseButton::Left)) = (this.drag_from, ev.pressed_button) {
                            this.pan = this.pan + (ev.position - from);
                            this.drag_from = Some(ev.position);
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag_from = None))
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                weak.update(cx, |this, _| this.viewport = bounds).ok();
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(body),
            )
    }
}

/// Before and after of an image change.
pub struct ImageDiff {
    before: Option<Picture>,
    after: Option<Picture>,
    onion: bool,
    slider: Entity<SliderState>,
    opacity: f32,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl ImageDiff {
    /// `staged`: HEAD → index; unstaged: index → work; `commit`: parent → commit.
    pub fn new(project: Entity<Project>, path: String, staged: bool, commit: Option<String>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let slider = cx.new(|_| SliderState::new().min(0.).max(100.).default_value(50.));
        let subs = vec![
            cx.on_release(|this: &mut Self, cx| {
                forget(this.before.take(), cx);
                forget(this.after.take(), cx);
            }),
            cx.subscribe(&slider, |this: &mut Self, _, ev: &SliderEvent, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = ev;
            this.opacity = match v {
                SliderValue::Single(x) => *x / 100.,
                SliderValue::Range(_, b) => *b / 100.,
            };
            cx.notify();
        }),
        ];
        let (b, a) = match &commit {
            Some(_) => ((Source::Parent, commit.clone()), (Source::Commit, commit.clone())),
            None if staged => ((Source::Head, None), (Source::Index, None)),
            None => ((Source::Index, None), (Source::Work, None)),
        };
        let tb = load(&project, &path, b.0, b.1, cx);
        let ta = load(&project, &path, a.0, a.1, cx);
        cx.spawn(async move |this, cx| {
            let (b, a) = (tb.await, ta.await);
            this.update(cx, |this, cx| {
                this.before = Some(b.unwrap_or_else(|e| Picture { image: None, size: None, bytes: 0, mime: None, note: Some(e.into()), missing: true }));
                this.after = Some(a.unwrap_or_else(|e| Picture { image: None, size: None, bytes: 0, mime: None, note: Some(e.into()), missing: true }));
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self { before: None, after: None, onion: false, slider, opacity: 0.5, focus: cx.focus_handle(), _subs: subs }
    }

    fn figure(p: &Option<Picture>, caption_missing: &str, cx: &App) -> AnyElement {
        let c = ui(cx);
        let Some(p) = p else { return div().flex_1().into_any_element() };
        let caption = if p.missing { caption_missing.to_string() } else { p.facts() };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(u(8.))
            .p(u(16.))
            .child(
                div().flex_1().min_h_0().rounded(px(4.)).bg(checkerboard(cx)).flex().items_center().justify_center().overflow_hidden().map(|d| match &p.image {
                    // Small images at their own size (scaled up they only blur); big ones fitted.
                    Some(img) => match p.size {
                        Some((w, h)) if w <= 480 && h <= 360 => d.child(gpui::img(img.clone()).w(px(w as f32)).h(px(h as f32))),
                        _ => d.child(gpui::img(img.clone()).size_full().object_fit(ObjectFit::Contain)),
                    },
                    None => d.child(div().p(u(16.)).text_color(c.muted).child(p.note.clone().unwrap_or_default())),
                }),
            )
            .child(div().text_center().text_size(u(12.5)).text_color(c.muted).child(caption))
            .into_any_element()
    }
}

impl Focusable for ImageDiff {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ImageDiff {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let both = self.before.as_ref().is_some_and(|p| p.image.is_some()) && self.after.as_ref().is_some_and(|p| p.image.is_some());
        let onion = self.onion && both;
        v_flex()
            .id("image-diff")
            .track_focus(&self.focus)
            .size_full()
            .bg(c.bg)
            .child(
                h_flex()
                    .flex_none()
                    .h(u(36.))
                    .px(u(10.))
                    .gap(u(8.))
                    .border_b_1()
                    .border_color(c.border)
                    .child(crate::shell_widgets::segmented("image-mode", &["Side by side", "Onion skin"], usize::from(onion), {
                        let weak = cx.entity().downgrade();
                        move |ix, _, cx| {
                            weak.update(cx, |this, cx| {
                                this.onion = ix == 1;
                                cx.notify();
                            })
                            .ok();
                        }
                    }, cx))
                    .when(onion, |d| {
                        d.child(div().text_size(u(12.)).text_color(c.muted).child("Before"))
                            .child(div().w(u(200.)).child(Slider::new(&self.slider)))
                            .child(div().text_size(u(12.)).text_color(c.muted).child("After"))
                    })
                    .when(!both && self.onion, |d| d.child(div().text_size(u(12.)).text_color(w.warning).child("Onion skin needs both sides"))),
            )
            .child(div().flex_1().min_h_0().map(|d| {
                if onion {
                    let (b, a) = (self.before.clone().unwrap(), self.after.clone().unwrap());
                    d.p(u(16.)).child(
                        div()
                            .relative()
                            .size_full()
                            .rounded(px(4.))
                            .bg(checkerboard(cx))
                            .child(gpui::img(b.image.unwrap()).absolute().size_full().object_fit(ObjectFit::Contain))
                            .child(gpui::img(a.image.unwrap()).absolute().size_full().object_fit(ObjectFit::Contain).opacity(self.opacity)),
                    )
                } else {
                    d.flex().child(Self::figure(&self.before, "Not there before", cx)).child(div().w(px(1.)).h_full().bg(c.border)).child(Self::figure(&self.after, "Deleted", cx))
                }
            }))
    }
}
