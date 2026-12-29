//! Delta-like themes (Zed Delta palette): "gitnoob Dark" (default) and "gitnoob Light".
//! OWNER: shell agent. Other modules may use the pub helpers below.
//!
//! - `ui(cx)` returns the shell colors of the active theme (use these instead of `palette::*`
//!   for custom-drawn elements so the light theme works too).
//! - `u(px)` converts a design size (at 100% zoom) to rems, so it follows the zoom setting.
use gpui::{App, Hsla, Rems, rgb, rgba};
use gpui_component::input::CursorBlink;
use gpui_component::{Theme, ThemeConfig, ThemeMode};
use std::rc::Rc;

/// Dark palette from DESIGN.md (kept for compatibility; prefer `ui(cx)`).
#[allow(dead_code)]
pub mod palette {
    pub const BG: u32 = 0x131519;
    pub const ELEVATED: u32 = 0x24282d;
    pub const SELECTED: u32 = 0x2e3339;
    pub const BORDER: u32 = 0x23262b;
    pub const TEXT: u32 = 0xdee0e2;
    pub const MUTED: u32 = 0x8b8e90;
    pub const PLACEHOLDER: u32 = 0x5c5e62;
    pub const ACCENT: u32 = 0x4f8ff7;
}

/// Base UI font size at 100% zoom; `rem` = BASE_FONT * zoom.
pub const BASE_FONT: f32 = 14.;

/// A design size in px (at 100% zoom) as rems: scales with the zoom setting.
pub const fn u(px: f32) -> Rems {
    gpui::rems(px / BASE_FONT)
}

/// Shell colors of the active theme.
#[derive(Clone, Copy)]
pub struct Ui {
    pub bg: Hsla,
    pub sidebar: Hsla,
    pub title_bar: Hsla,
    pub status_bar: Hsla,
    pub elevated: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub border: Hsla,
    /// Structural hairlines: between sidebar sections, around the panes, under the sidebar's
    /// switch and above its toolbar (a step stronger than `border`).
    pub border_strong: Hsla,
    /// Indent guides in trees; `guide_active` for the folder holding the selection.
    pub guide: Hsla,
    pub guide_active: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub placeholder: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub popover: Hsla,
    pub danger: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub match_fg: Hsla,
}

pub fn ui(cx: &App) -> Ui {
    if cx.global::<Theme>().is_dark() {
        Ui {
            bg: rgb(0x131519).into(),
            sidebar: rgb(0x191c20).into(),
            title_bar: rgb(0x17191d).into(),
            status_bar: rgb(0x131519).into(),
            elevated: rgb(0x24282d).into(),
            hover: rgb(0x22262b).into(),
            selected: rgb(0x2e3339).into(),
            border: rgb(0x23262b).into(),
            border_strong: rgb(0x2c3036).into(),
            guide: rgb(0x272a30).into(),
            guide_active: rgb(0x40454d).into(),
            text: rgb(0xdee0e2).into(),
            muted: rgb(0x8b8e90).into(),
            placeholder: rgb(0x5c5e62).into(),
            accent: rgb(0x4f8ff7).into(),
            accent_soft: rgba(0x4f8ff726).into(),
            popover: rgb(0x1b1e22).into(),
            danger: rgb(0xe06c75).into(),
            success: rgb(0x7ec699).into(),
            warning: rgb(0xe5c07b).into(),
            match_fg: rgb(0x74a6f9).into(),
        }
    } else {
        Ui {
            bg: rgb(0xffffff).into(),
            sidebar: rgb(0xf7f7f8).into(),
            title_bar: rgb(0xf4f5f6).into(),
            status_bar: rgb(0xffffff).into(),
            elevated: rgb(0xeff0f2).into(),
            hover: rgb(0xeceef0).into(),
            selected: rgb(0xe3e6ea).into(),
            border: rgb(0xe4e5e8).into(),
            border_strong: rgb(0xd9dbdf).into(),
            guide: rgb(0xe2e4e7).into(),
            guide_active: rgb(0xbfc3c9).into(),
            text: rgb(0x24272b).into(),
            muted: rgb(0x6b6e73).into(),
            placeholder: rgb(0xa0a3a8).into(),
            accent: rgb(0x2f6fe4).into(),
            accent_soft: rgba(0x2f6fe41f).into(),
            popover: rgb(0xffffff).into(),
            danger: rgb(0xd73a49).into(),
            success: rgb(0x2f9e5b).into(),
            warning: rgb(0xb7791f).into(),
            match_fg: rgb(0x2f6fe4).into(),
        }
    }
}

pub(crate) const THEME_JSON: &str = r##"{
  "name": "gitnoob Dark",
  "mode": "dark",
  "font.size": 14,
  "mono_font.family": "Menlo",
  "mono_font.size": 13.5,
  "radius": 4,
  "radius.lg": 6,
  "shadow": false,
  "colors": {
    "background": "#131519",
    "foreground": "#dee0e2",
    "border": "#23262b",
    "input.border": "#2a2e33",
    "caret": "#dee0e2",
    "ring": "#4f8ff7",
    "selection.background": "#74ade840",
    "overlay": "#0000004d",
    "window.border": "#23262b",

    "muted.background": "#24282d",
    "muted.foreground": "#8b8e90",
    "accent.background": "#2e3339",
    "accent.foreground": "#dee0e2",
    "popover.background": "#1b1e22",
    "popover.foreground": "#dee0e2",

    "primary.background": "#4f8ff7",
    "primary.hover.background": "#639cf8",
    "primary.active.background": "#3f7fe6",
    "primary.foreground": "#ffffff",
    "secondary.background": "#24282d",
    "secondary.hover.background": "#2e3339",
    "secondary.active.background": "#353a41",
    "secondary.foreground": "#dee0e2",

    "button.background": "#00000000",
    "button.hover.background": "#2e3339",
    "button.active.background": "#353a41",
    "button.foreground": "#dee0e2",
    "button.primary.background": "#4f8ff7",
    "button.primary.hover.background": "#639cf8",
    "button.primary.active.background": "#3f7fe6",
    "button.primary.foreground": "#ffffff",
    "button.secondary.background": "#24282d",
    "button.secondary.hover.background": "#2e3339",
    "button.secondary.active.background": "#353a41",
    "button.secondary.foreground": "#dee0e2",
    "button.danger.background": "#e06c75",
    "button.danger.hover.background": "#e57e86",
    "button.danger.active.background": "#c95c65",
    "button.danger.foreground": "#ffffff",

    "danger.background": "#e06c75",
    "danger.foreground": "#ffffff",
    "success.background": "#7ec699",
    "success.foreground": "#17191d",
    "warning.background": "#e5c07b",
    "warning.foreground": "#17191d",
    "info.background": "#74ade8",
    "info.foreground": "#17191d",

    "link": "#4f8ff7",
    "link.hover": "#74a6f9",
    "link.active": "#3f7fe6",
    "drag.border": "#4f8ff7",
    "drop_target.background": "#4f8ff726",

    "list.background": "#131519",
    "list.hover.background": "#24282d",
    "list.active.background": "#2e3339",
    "list.active.border": "#4f8ff700",
    "list.even.background": "#131519",
    "list.head.background": "#17191d",
    "list.highlight.foreground": "#4f8ff7",

    "table.background": "#131519",
    "table.head.background": "#17191d",
    "table.head.foreground": "#8b8e90",
    "table.hover.background": "#24282d",
    "table.active.background": "#2e3339",
    "table.row.border": "#23262b",

    "sidebar.background": "#191c20",
    "sidebar.foreground": "#dee0e2",
    "sidebar.border": "#23262b",
    "sidebar.accent.background": "#2e3339",
    "sidebar.accent.foreground": "#dee0e2",
    "sidebar.primary.background": "#4f8ff7",
    "sidebar.primary.foreground": "#ffffff",

    "title_bar.background": "#17191d",
    "title_bar.border": "#23262b",
    "status_bar.background": "#131519",
    "status_bar.border": "#23262b",

    "tab_bar.background": "#17191d",
    "tab_bar.segmented.background": "#24282d",
    "tab.background": "#00000000",
    "tab.foreground": "#8b8e90",
    "tab.active.background": "#131519",
    "tab.active.foreground": "#dee0e2",

    "scrollbar.background": "#00000000",
    "scrollbar.thumb.background": "#dee0e24d",
    "scrollbar.thumb.hover.background": "#dee0e273",

    "switch.background": "#3a3d43",
    "switch.thumb.background": "#dee0e2",
    "slider.background": "#4f8ff7",
    "slider.thumb.background": "#dee0e2",
    "progress.bar.background": "#4f8ff7",
    "skeleton.background": "#24282d",
    "accordion.background": "#131519",
    "group_box.background": "#111216",
    "group_box.foreground": "#dee0e2",
    "description_list.label.background": "#17191d",
    "description_list.label.foreground": "#8b8e90",

    "base.red": "#e06c75",
    "base.red.light": "#e88b92",
    "base.green": "#7ec699",
    "base.green.light": "#9dd6b2",
    "base.blue": "#74ade8",
    "base.blue.light": "#95c1ee",
    "base.yellow": "#e5c07b",
    "base.yellow.light": "#ecd09c",
    "base.magenta": "#c678dd",
    "base.magenta.light": "#d498e5",
    "base.cyan": "#56b6c2",
    "base.cyan.light": "#7dc8d1"
  },
  "highlight": {
    "editor.foreground": "#dee0e2",
    "editor.background": "#131519",
    "editor.active_line.background": "#181b1f",
    "editor.line_number": "#4e5157",
    "editor.active_line_number": "#a9acb3",
    "editor.invisible": "#5c5e6266",
    "conflict": "#e5c07b",
    "created": "#7ec699",
    "created.background": "#1f3327",
    "deleted": "#e06c75",
    "deleted.background": "#3a2023",
    "error": "#e06c75",
    "error.background": "#3a2023",
    "error.border": "#e06c75",
    "hidden": "#5c5e62",
    "hint": "#8b8e90",
    "hint.background": "#24282d",
    "hint.border": "#23262b",
    "info": "#74ade8",
    "info.background": "#1f2b3a",
    "info.border": "#4f8ff7",
    "modified": "#e5c07b",
    "modified.background": "#3a3222",
    "predictive": "#5c5e62",
    "success": "#7ec699",
    "success.background": "#1f3327",
    "warning": "#e5c07b",
    "warning.background": "#3a3222",
    "warning.border": "#e5c07b",
    "syntax": {
      "attribute": { "color": "#74ade8" },
      "boolean": { "color": "#d19a66" },
      "comment": { "color": "#5c6370", "font_style": "italic" },
      "comment.doc": { "color": "#6b7280", "font_style": "italic" },
      "constant": { "color": "#d19a66" },
      "constructor": { "color": "#74ade8" },
      "embedded": { "color": "#dee0e2" },
      "emphasis": { "font_style": "italic" },
      "emphasis.strong": { "font_weight": 700 },
      "enum": { "color": "#e5c07b" },
      "function": { "color": "#74ade8" },
      "hint": { "color": "#c6b6ee", "font_style": "italic" },
      "keyword": { "color": "#c678dd" },
      "label": { "color": "#c678dd", "font_style": "italic" },
      "link_text": { "color": "#74ade8", "font_style": "normal" },
      "link_uri": { "color": "#56b6c2", "font_style": "italic" },
      "number": { "color": "#d19a66" },
      "operator": { "color": "#56b6c2" },
      "preproc": { "color": "#c678dd" },
      "primary": { "color": "#c8ae80" },
      "property": { "color": "#e06c75" },
      "punctuation": { "color": "#8b8e90" },
      "punctuation.bracket": { "color": "#8b8e90" },
      "punctuation.delimiter": { "color": "#8b8e90" },
      "punctuation.special": { "color": "#c678dd" },
      "string": { "color": "#98c379" },
      "string.escape": { "color": "#56b6c2" },
      "string.regex": { "color": "#56b6c2" },
      "string.special": { "color": "#56b6c2" },
      "string.special.symbol": { "color": "#98c379" },
      "tag": { "color": "#e06c75" },
      "tag.doctype": { "color": "#c678dd" },
      "text.literal": { "color": "#98c379" },
      "title": { "color": "#e5c07b", "font_weight": 600 },
      "type": { "color": "#e5c07b" },
      "variable": { "color": "#c6b6ee" },
      "variable.special": { "color": "#c678dd", "font_style": "italic" },
      "variant": { "color": "#d19a66" }
    }
  }
}"##;

pub(crate) const LIGHT_JSON: &str = r##"{
  "name": "gitnoob Light",
  "mode": "light",
  "font.size": 14,
  "mono_font.family": "Menlo",
  "mono_font.size": 13.5,
  "radius": 4,
  "radius.lg": 6,
  "shadow": false,
  "colors": {
    "background": "#ffffff",
    "foreground": "#24272b",
    "border": "#e4e5e8",
    "input.border": "#d9dbdf",
    "caret": "#24272b",
    "ring": "#4f8ff7",
    "selection.background": "#4f8ff733",
    "overlay": "#00000026",
    "window.border": "#e4e5e8",

    "muted.background": "#eff0f2",
    "muted.foreground": "#6b6e73",
    "accent.background": "#e6e8eb",
    "accent.foreground": "#24272b",
    "popover.background": "#ffffff",
    "popover.foreground": "#24272b",

    "primary.background": "#4f8ff7",
    "primary.hover.background": "#639cf8",
    "primary.active.background": "#3f7fe6",
    "primary.foreground": "#ffffff",
    "secondary.background": "#eff0f2",
    "secondary.hover.background": "#e6e8eb",
    "secondary.active.background": "#dcdfe3",
    "secondary.foreground": "#24272b",

    "button.background": "#00000000",
    "button.hover.background": "#e6e8eb",
    "button.active.background": "#dcdfe3",
    "button.foreground": "#24272b",
    "button.primary.background": "#4f8ff7",
    "button.primary.hover.background": "#639cf8",
    "button.primary.active.background": "#3f7fe6",
    "button.primary.foreground": "#ffffff",
    "button.secondary.background": "#eff0f2",
    "button.secondary.hover.background": "#e6e8eb",
    "button.secondary.active.background": "#dcdfe3",
    "button.secondary.foreground": "#24272b",
    "button.danger.background": "#e45649",
    "button.danger.hover.background": "#e57e86",
    "button.danger.active.background": "#c95c65",
    "button.danger.foreground": "#ffffff",

    "danger.background": "#e45649",
    "danger.foreground": "#ffffff",
    "success.background": "#3f9f5f",
    "success.foreground": "#f4f5f6",
    "warning.background": "#c18401",
    "warning.foreground": "#f4f5f6",
    "info.background": "#4078f2",
    "info.foreground": "#f4f5f6",

    "link": "#4f8ff7",
    "link.hover": "#74a6f9",
    "link.active": "#3f7fe6",
    "drag.border": "#4f8ff7",
    "drop_target.background": "#4f8ff726",

    "list.background": "#ffffff",
    "list.hover.background": "#eff0f2",
    "list.active.background": "#e6e8eb",
    "list.active.border": "#4f8ff700",
    "list.even.background": "#ffffff",
    "list.head.background": "#f4f5f6",
    "list.highlight.foreground": "#4f8ff7",

    "table.background": "#ffffff",
    "table.head.background": "#f4f5f6",
    "table.head.foreground": "#6b6e73",
    "table.hover.background": "#eff0f2",
    "table.active.background": "#e6e8eb",
    "table.row.border": "#e4e5e8",

    "sidebar.background": "#f7f7f8",
    "sidebar.foreground": "#24272b",
    "sidebar.border": "#e4e5e8",
    "sidebar.accent.background": "#e6e8eb",
    "sidebar.accent.foreground": "#24272b",
    "sidebar.primary.background": "#4f8ff7",
    "sidebar.primary.foreground": "#ffffff",

    "title_bar.background": "#f4f5f6",
    "title_bar.border": "#e4e5e8",
    "status_bar.background": "#ffffff",
    "status_bar.border": "#e4e5e8",

    "tab_bar.background": "#f4f5f6",
    "tab_bar.segmented.background": "#eff0f2",
    "tab.background": "#00000000",
    "tab.foreground": "#6b6e73",
    "tab.active.background": "#ffffff",
    "tab.active.foreground": "#24272b",

    "scrollbar.background": "#00000000",
    "scrollbar.thumb.background": "#24272b40",
    "scrollbar.thumb.hover.background": "#24272b66",

    "switch.background": "#c9ccd1",
    "switch.thumb.background": "#24272b",
    "slider.background": "#4f8ff7",
    "slider.thumb.background": "#24272b",
    "progress.bar.background": "#4f8ff7",
    "skeleton.background": "#eff0f2",
    "accordion.background": "#ffffff",
    "group_box.background": "#f7f7f8",
    "group_box.foreground": "#24272b",
    "description_list.label.background": "#f4f5f6",
    "description_list.label.foreground": "#6b6e73",

    "base.red": "#e45649",
    "base.red.light": "#e88b92",
    "base.green": "#3f9f5f",
    "base.green.light": "#9dd6b2",
    "base.blue": "#4078f2",
    "base.blue.light": "#95c1ee",
    "base.yellow": "#c18401",
    "base.yellow.light": "#ecd09c",
    "base.magenta": "#a626a4",
    "base.magenta.light": "#d498e5",
    "base.cyan": "#0184bc",
    "base.cyan.light": "#7dc8d1"
  },
  "highlight": {
    "editor.foreground": "#24272b",
    "editor.background": "#ffffff",
    "editor.active_line.background": "#f6f8fa",
    "editor.line_number": "#b3b6bb",
    "editor.active_line_number": "#5c5f64",
    "editor.invisible": "#a0a3a866",
    "conflict": "#c18401",
    "created": "#3f9f5f",
    "created.background": "#e3f4e8",
    "deleted": "#e45649",
    "deleted.background": "#fbe6e8",
    "error": "#e45649",
    "error.background": "#fbe6e8",
    "error.border": "#e45649",
    "hidden": "#a0a3a8",
    "hint": "#6b6e73",
    "hint.background": "#eff0f2",
    "hint.border": "#e4e5e8",
    "info": "#4078f2",
    "info.background": "#e3eefc",
    "info.border": "#4f8ff7",
    "modified": "#c18401",
    "modified.background": "#fbf1dc",
    "predictive": "#a0a3a8",
    "success": "#3f9f5f",
    "success.background": "#e3f4e8",
    "warning": "#c18401",
    "warning.background": "#fbf1dc",
    "warning.border": "#c18401",
    "syntax": {
      "attribute": { "color": "#4078f2" },
      "boolean": { "color": "#986801" },
      "comment": { "color": "#a0a1a7", "font_style": "italic" },
      "comment.doc": { "color": "#8a8c92", "font_style": "italic" },
      "constant": { "color": "#986801" },
      "constructor": { "color": "#4078f2" },
      "embedded": { "color": "#24272b" },
      "emphasis": { "font_style": "italic" },
      "emphasis.strong": { "font_weight": 700 },
      "enum": { "color": "#c18401" },
      "function": { "color": "#4078f2" },
      "hint": { "color": "#6a4fb0", "font_style": "italic" },
      "keyword": { "color": "#a626a4" },
      "label": { "color": "#a626a4", "font_style": "italic" },
      "link_text": { "color": "#4078f2", "font_style": "normal" },
      "link_uri": { "color": "#0184bc", "font_style": "italic" },
      "number": { "color": "#986801" },
      "operator": { "color": "#0184bc" },
      "preproc": { "color": "#a626a4" },
      "primary": { "color": "#8a6d2f" },
      "property": { "color": "#e45649" },
      "punctuation": { "color": "#6b6e73" },
      "punctuation.bracket": { "color": "#6b6e73" },
      "punctuation.delimiter": { "color": "#6b6e73" },
      "punctuation.special": { "color": "#a626a4" },
      "string": { "color": "#50a14f" },
      "string.escape": { "color": "#0184bc" },
      "string.regex": { "color": "#0184bc" },
      "string.special": { "color": "#0184bc" },
      "string.special.symbol": { "color": "#50a14f" },
      "tag": { "color": "#e45649" },
      "tag.doctype": { "color": "#a626a4" },
      "text.literal": { "color": "#50a14f" },
      "title": { "color": "#c18401", "font_weight": 600 },
      "type": { "color": "#c18401" },
      "variable": { "color": "#6a4fb0" },
      "variable.special": { "color": "#a626a4", "font_style": "italic" },
      "variant": { "color": "#986801" }
    }
  }
}"##;

struct Configs {
    dark: Rc<ThemeConfig>,
    light: Rc<ThemeConfig>,
}
impl gpui::Global for Configs {}

fn parse(json: &str) -> Option<Rc<ThemeConfig>> {
    match serde_json::from_str::<ThemeConfig>(json) {
        Ok(c) => Some(Rc::new(c)),
        Err(err) => {
            eprintln!("gitnoob: invalid built-in theme: {err}");
            None
        }
    }
}

/// Installs the themes and applies the one from the settings.
pub fn init(cx: &mut App) {
    // Load the default themes first (the base our configs are applied on).
    Theme::change(ThemeMode::Dark, None, cx);
    if let (Some(dark), Some(light)) = (parse(THEME_JSON), parse(LIGHT_JSON)) {
        cx.set_global(Configs { dark, light });
    }
    apply(cx);
}

/// Whether the settings ask for the dark theme ("system" follows the OS appearance).
pub fn wants_dark(cx: &App) -> bool {
    match crate::state::config(cx).global.ui_theme.as_str() {
        "light" => false,
        "system" => matches!(cx.window_appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark),
        _ => true,
    }
}

/// The theme's mono size that makes the component library's diff (a review's Files tab) draw its
/// code at `code` px. It takes the size as a share of a 16px rem, while ours is `BASE_FONT` times
/// the zoom, so the zoom comes in by itself. Everything else sets `diff_style::code_size`.
fn diff_mono_size(code: f32) -> f32 {
    code * 16. / BASE_FONT
}

/// Applies theme, zoom and code font size from the settings (call after changing one, or when
/// the system appearance changes).
pub fn apply(cx: &mut App) {
    let dark = wants_dark(cx);
    let zoom = crate::state::config(cx).global.ui_zoom.clamp(0.7, 1.6);
    let code = crate::state::config(cx).global.editor_font_size.clamp(9, 24) as f32;
    let config = cx.try_global::<Configs>().map(|c| if dark { c.dark.clone() } else { c.light.clone() });
    Theme::update(cx, |theme| {
        match config {
            Some(config) => theme.apply_config(&config),
            None => theme.mode = if dark { ThemeMode::Dark } else { ThemeMode::Light },
        }
    });
    Theme::update(cx, |theme| {
        theme.font_size = gpui::px(BASE_FONT * zoom);
        theme.mono_font_size = gpui::px(diff_mono_size(code));
        theme.radius = gpui::px(4.);
        theme.radius_lg = gpui::px(6.);
        theme.shadow = false;
        theme.focus_ring = false;
        // Thin scrollbars that show while a list scrolls and fade out after.
        // Debug builds can pin them on for screenshots with `GITNOOB_SCROLLBARS=always`.
        theme.scrollbar_mode = if cfg!(debug_assertions) && std::env::var("GITNOOB_SCROLLBARS").is_ok_and(|v| v == "always") {
            gpui_component::scroll::ScrollbarMode::Always
        } else {
            gpui_component::scroll::ScrollbarMode::Scrolling
        };
        // Blink briefly after activity, then keep the caret steady: no timer while idle.
        theme.cursor_blink = CursorBlink::blinking(std::time::Duration::from_millis(530))
            .with_idle_timeout(std::time::Duration::from_secs(6));
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reviews_diff_draws_at_the_code_font_size() {
        // As the library computes it: rem × mono size / 16.
        for zoom in [1., 1.25] {
            let drawn = super::BASE_FONT * zoom * super::diff_mono_size(15.) / 16.;
            assert!((drawn - 15. * zoom).abs() < 0.001);
        }
    }

    #[test]
    fn built_in_themes_parse() {
        let config: gpui_component::ThemeConfig = serde_json::from_str(super::THEME_JSON).unwrap();
        assert!(config.mode.is_dark());
        let config: gpui_component::ThemeConfig = serde_json::from_str(super::LIGHT_JSON).unwrap();
        assert!(!config.mode.is_dark());
    }
}
