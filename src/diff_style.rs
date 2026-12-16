//! Colours and code metrics for the work area (diffs, code, change bars, file status).
//! OWNER: work agent. Others may use these (e.g. the review diff).
use gpui::{App, Hsla, Pixels, SharedString, px, rgb, rgba};
use gpui_component::{ActiveTheme as _, Icon};

#[derive(Clone, Copy)]
pub struct Work {
    /// Recessed surfaces: code, inputs, gutters, the commit box.
    pub recessed: Hsla,
    pub gutter_text: Hsla,
    pub added: Hsla,
    pub removed: Hsla,
    pub modified: Hsla,
    pub renamed: Hsla,
    pub warning: Hsla,
    pub orange: Hsla,
    pub added_bg: Hsla,
    pub removed_bg: Hsla,
    pub added_word: Hsla,
    pub removed_word: Hsla,
    pub picked_bg: Hsla,
    pub find_bg: Hsla,
    pub find_current: Hsla,
}

pub fn work(cx: &App) -> Work {
    if cx.theme().is_dark() {
        Work {
            recessed: rgb(0x111216).into(),
            gutter_text: rgb(0x5c5e62).into(),
            added: rgb(0x7ec699).into(),
            removed: rgb(0xe06c75).into(),
            modified: rgb(0x74ade8).into(),
            renamed: rgb(0xc678dd).into(),
            warning: rgb(0xe5c07b).into(),
            orange: rgb(0xd19a66).into(),
            added_bg: rgba(0x7ec6991a).into(),
            removed_bg: rgba(0xe06c751a).into(),
            added_word: rgba(0x7ec69940).into(),
            removed_word: rgba(0xe06c7540).into(),
            picked_bg: rgba(0x4f8ff733).into(),
            find_bg: rgba(0xe5c07b33).into(),
            find_current: rgba(0xe5c07b80).into(),
        }
    } else {
        Work {
            recessed: rgb(0xf6f7f8).into(),
            gutter_text: rgb(0xa0a3a8).into(),
            added: rgb(0x2f9e5b).into(),
            removed: rgb(0xd73a49).into(),
            modified: rgb(0x2f6fe4).into(),
            renamed: rgb(0x8a4fc7).into(),
            warning: rgb(0xb7791f).into(),
            orange: rgb(0xc06a1b).into(),
            added_bg: rgba(0x2f9e5b1f).into(),
            removed_bg: rgba(0xd73a491a).into(),
            added_word: rgba(0x2f9e5b45).into(),
            removed_word: rgba(0xd73a4940).into(),
            picked_bg: rgba(0x2f6fe42e).into(),
            find_bg: rgba(0xe5b00040).into(),
            find_current: rgba(0xe5b00090).into(),
        }
    }
}

/// The code font family (the theme's mono font).
pub fn code_font(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// The code font size from Settings → Editor (`editor_font_size`, default 12-13), scaled by zoom.
pub fn code_size(cx: &App) -> Pixels {
    let size = crate::state::config(cx).global.editor_font_size.clamp(9, 24) as f32;
    let zoom = crate::state::config(cx).global.ui_zoom;
    let zoom = if zoom > 0.3 { zoom } else { 1. };
    px(size * zoom)
}

/// A code row: ~1.45 × the font.
pub fn code_row(cx: &App) -> Pixels {
    px((f32::from(code_size(cx)) * 1.45).round())
}

/// An icon from `assets/icons/<name>.svg`.
pub fn icon(name: &str) -> Icon {
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

/// Colour and icon for a status kind ("added", "modified", "deleted", "renamed", "conflicted",
/// "untracked"...).
pub fn status_look(kind: &str, cx: &App) -> (Hsla, &'static str, &'static str) {
    let w = work(cx);
    match kind {
        "added" | "new" | "untracked" | "A" => (w.added, "plus", "New file"),
        "deleted" | "D" => (w.removed, "minus", "Deleted"),
        "renamed" | "R" | "copied" => (w.renamed, "move-right", "Renamed"),
        "conflicted" | "CONFLICTED" | "U" => (w.warning, "triangle-alert", "Conflicted — resolve it"),
        "typechange" => (w.orange, "pencil", "Type changed"),
        _ => (w.modified, "pencil", "Edited"),
    }
}
