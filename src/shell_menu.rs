//! Zed-style popup / context menu rows: 28px rows, a fixed icon column (labels align even when an
//! item has no icon), muted right-aligned shortcut hints, red destructive items. Build items with
//! `shell_menu::item("Label")…` and pass them to `PopupMenu::item`; finish menus with `menu(..)`.
//! OWNER: shell agent.
use crate::theme::{u, ui};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{Icon, IconName, h_flex};
use std::rc::Rc;

/// Minimum menu width.
pub const MIN_WIDTH: f32 = 220.;

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

pub struct MenuItem {
    label: SharedString,
    icon: Option<Icon>,
    keys: Option<SharedString>,
    danger: bool,
    checked: bool,
    disabled: bool,
    handler: Option<Handler>,
}

/// A menu row with `label`.
pub fn item(label: impl Into<SharedString>) -> MenuItem {
    MenuItem { label: label.into(), icon: None, keys: None, danger: false, checked: false, disabled: false, handler: None }
}

/// Applies the shared menu sizing (min width) to a menu.
pub fn menu(menu: PopupMenu) -> PopupMenu {
    menu.min_w(px(MIN_WIDTH))
}

impl MenuItem {
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }
    /// Shortcut hint shown muted on the right, e.g. "⌘T".
    pub fn keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.keys = Some(keys.into());
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    /// Shows a check mark in the icon column.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.handler = Some(Rc::new(f));
        self
    }
}

impl From<MenuItem> for PopupMenuItem {
    fn from(m: MenuItem) -> Self {
        let MenuItem { label, icon, keys, danger, checked, disabled, handler } = m;
        let item = PopupMenuItem::element(move |_, cx| {
            let c = ui(cx);
            let fg = if danger { c.danger } else if disabled { c.placeholder } else { c.text };
            let icon_el = if checked {
                Some(Icon::new(IconName::Check).size(u(14.)).text_color(c.accent))
            } else {
                icon.clone().map(|i| i.size(u(14.)).text_color(if danger { c.danger } else { c.muted }))
            };
            h_flex()
                .w_full()
                .h(u(28.))
                .px(u(2.))
                .gap(u(8.))
                .text_size(u(13.5))
                .child(div().w(u(16.)).flex_none().flex().items_center().justify_center().children(icon_el))
                .child(div().flex_1().min_w_0().truncate().text_color(fg).child(label.clone()))
                .when_some(keys.clone(), |el, k| el.child(div().flex_none().pl(u(16.)).text_size(u(12.5)).text_color(c.placeholder).child(k)))
        })
        .disabled(disabled);
        match handler {
            Some(h) => item.on_click(move |ev, window, cx| h(ev, window, cx)),
            None => item,
        }
    }
}
