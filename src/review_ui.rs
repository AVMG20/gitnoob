//! Small drawing pieces shared by the core agent's views (review, conflict, rebase, home and the
//! rewrite dialogs): icons by asset path, initials avatars, pills, cards, quiet empty states.
//! OWNER: core agent.
use crate::review_model::{Tone, hue, initials};
use crate::theme::{u, ui};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{ActiveTheme as _, Icon, h_flex, v_flex};

/// An icon from `assets/icons/` by file name without extension: `ico("git-merge")`.
pub fn ico(name: &str) -> Icon {
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

/// An icon from a full asset path (`icons/x.svg`), as `review_model::Look` names them.
pub fn ico_path(path: &'static str) -> Icon {
    Icon::empty().path(path)
}

/// The color of a tone.
pub fn tone_color(tone: Tone, cx: &App) -> Hsla {
    let c = ui(cx);
    match tone {
        Tone::Good => c.success,
        Tone::Bad => c.danger,
        Tone::Wait => c.warning,
        Tone::None => c.muted,
    }
}

/// A round initials avatar with a stable hue per name.
pub fn initials_avatar(name: &str, size: f32, cx: &App) -> Div {
    let dark = cx.theme().is_dark();
    let h = hue(name);
    let bg = if dark { hsla(h, 0.35, 0.32, 1.) } else { hsla(h, 0.45, 0.82, 1.) };
    let fg = if dark { hsla(h, 0.5, 0.86, 1.) } else { hsla(h, 0.5, 0.28, 1.) };
    div()
        .flex_none()
        .size(u(size))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(u((size * 0.42).max(9.)))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials(name))
}

/// A small rounded label: `pill("draft", color)`. Tinted background, colored text.
pub fn pill(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .px(u(7.))
        .h(u(20.))
        .flex()
        .items_center()
        .rounded(px(10.))
        .bg(color.opacity(0.14))
        .text_color(color)
        .text_size(u(12.))
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
}

/// A monospaced chip (hashes, branch names).
pub fn mono_chip(text: impl Into<SharedString>, cx: &App) -> Div {
    let c = ui(cx);
    div()
        .flex_none()
        .px(u(6.))
        .h(u(20.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .bg(c.elevated)
        .text_color(c.text)
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(u(12.))
        .child(text.into())
}

/// A bordered card with roomy padding.
pub fn card(cx: &App) -> Div {
    let c = ui(cx);
    v_flex().rounded(px(6.)).border_1().border_color(c.border).bg(c.bg)
}

/// A small muted heading over a group ("Reviewers", "Labels").
pub fn heading(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(u(12.)).font_weight(FontWeight::MEDIUM).text_color(ui(cx).muted).child(text.into())
}

/// A quiet centered message for an empty or failed state.
pub fn empty_state(icon: &str, title: impl Into<SharedString>, detail: Option<SharedString>, cx: &App) -> Div {
    let c = ui(cx);
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap(u(8.))
        .p(u(24.))
        .child(ico(icon).size(u(28.)).text_color(c.placeholder))
        .child(div().text_size(u(15.)).text_color(c.text).child(title.into()))
        .when_some(detail, |el, d| el.child(div().max_w(u(520.)).text_center().text_size(u(13.)).text_color(c.muted).child(d)))
}

/// A one-line notice bar (warning / error) inside a view.
pub fn notice_bar(text: impl Into<SharedString>, tone: Tone, cx: &App) -> Div {
    let color = tone_color(tone, cx);
    h_flex()
        .gap(u(8.))
        .px(u(12.))
        .py(u(8.))
        .rounded(px(5.))
        .bg(color.opacity(0.10))
        .border_1()
        .border_color(color.opacity(0.35))
        .text_size(u(13.))
        .text_color(ui(cx).text)
        .child(ico(match tone {
            Tone::Bad => "circle-alert",
            Tone::Wait => "triangle-alert",
            _ => "info",
        })
        .size(u(14.))
        .text_color(color))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// Grey placeholder bar for loading skeletons (static: no animation).
pub fn skeleton_bar(width: f32, cx: &App) -> Div {
    div().h(u(12.)).w(u(width)).rounded(px(3.)).bg(ui(cx).elevated)
}

/// A count badge ("12") next to a tab label.
pub fn count_badge(n: usize, active: bool, cx: &App) -> Div {
    let c = ui(cx);
    div()
        .flex_none()
        .px(u(6.))
        .h(u(18.))
        .min_w(u(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .bg(if active { c.accent_soft } else { c.elevated })
        .text_color(if active { c.text } else { c.muted })
        .text_size(u(11.5))
        .child(n.to_string())
}

/// Copies text to the clipboard.
pub fn copy(text: impl Into<String>, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
}

/// The first line of a commit message.
pub fn subject(message: &str) -> &str {
    message.lines().next().unwrap_or("")
}

/// `#12` on GitHub, `!12` on GitLab.
pub fn review_ref(number: i64, gitlab: bool) -> String {
    if gitlab { format!("!{number}") } else { format!("#{number}") }
}

/// Opens an http(s) link in the browser, through the core's guarded opener.
pub fn open_url(url: &str, cx: &mut App) {
    let url = url.to_string();
    crate::state::run(cx, move |_| {
        let _ = gitnoob_core::commands::open_external(url);
    })
    .detach();
}

/// The code font family (the theme's mono font).
pub fn code_font(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// The code font size from Settings → Editor (`editor_font_size`), scaled by zoom.
pub fn code_size(cx: &App) -> Pixels {
    let g = &crate::state::config(cx).global;
    let zoom = if g.ui_zoom > 0.3 { g.ui_zoom } else { 1. };
    px(g.editor_font_size.clamp(9, 24) as f32 * zoom)
}

/// A code row: ~1.45 × the code font.
pub fn code_row(cx: &App) -> Pixels {
    px((f32::from(code_size(cx)) * 1.45).round())
}
