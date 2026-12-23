//! Small shell dialogs: confirm, text prompt (PromptDialog), type-to-confirm, choice.
//! OWNER: shell agent.
use crate::shell_widgets::{hint, text_input};
use crate::theme::{u, ui};
use gpui::*;
use gpui_component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_component::dialog::AlertDialog;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{WindowExt as _, h_flex, v_flex};
use std::cell::Cell;
use std::rc::Rc;

/// Confirmation dialog; `on_ok` runs when confirmed.
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    ok_text: impl Into<SharedString>,
    danger: bool,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
) {
    let (title, description, ok_text) = (title.into(), description.into(), ok_text.into());
    let on_ok = Rc::new(on_ok);
    window.open_alert_dialog(cx, move |alert: AlertDialog, _, _| {
        let on_ok = on_ok.clone();
        let alert = alert.confirm().width(px(440.)).title(title.clone()).description(description.clone()).ok_text(ok_text.clone());
        let alert = if danger { alert.ok_variant(ButtonVariant::Danger) } else { alert };
        alert.on_ok(move |_, window, cx| {
            on_ok(window, cx);
            true
        })
    });
}

/// Options for a text prompt.
#[derive(Clone, Default)]
pub struct Prompt {
    pub title: SharedString,
    pub label: Option<SharedString>,
    pub hint: Option<SharedString>,
    pub placeholder: SharedString,
    pub initial: SharedString,
    pub ok: SharedString,
    pub danger: bool,
    /// The value must equal this to enable OK (type-to-confirm).
    pub must_equal: Option<String>,
}

impl Prompt {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Prompt { title: title.into(), ok: "OK".into(), ..Default::default() }
    }
    pub fn label(mut self, l: impl Into<SharedString>) -> Self {
        self.label = Some(l.into());
        self
    }
    pub fn hint(mut self, h: impl Into<SharedString>) -> Self {
        self.hint = Some(h.into());
        self
    }
    pub fn initial(mut self, i: impl Into<SharedString>) -> Self {
        self.initial = i.into();
        self
    }
    pub fn ok(mut self, o: impl Into<SharedString>) -> Self {
        self.ok = o.into();
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn must_equal(mut self, v: impl Into<String>) -> Self {
        self.must_equal = Some(v.into());
        self
    }
}

/// Single-line text prompt; `on_ok` gets the trimmed value (never empty).
pub fn prompt(window: &mut Window, cx: &mut App, p: Prompt, on_ok: impl Fn(String, &mut Window, &mut App) + 'static) {
    let on_ok: Rc<dyn Fn(String, &mut Window, &mut App)> = Rc::new(on_ok);
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(p.placeholder.clone()).default_value(p.initial.clone()));
    let must = p.must_equal.clone();
    let accept = move |v: &str| -> bool {
        let v = v.trim();
        !v.is_empty() && must.as_deref().is_none_or(|m| m == v)
    };
    let accept = Rc::new(accept);
    let sub = {
        let (on_ok, accept) = (on_ok.clone(), accept.clone());
        window.subscribe(&input, cx, move |input, ev: &InputEvent, window, cx: &mut App| {
            if let InputEvent::PressEnter { .. } = ev {
                let value = input.read(cx).value().trim().to_string();
                if accept(&value) {
                    window.close_dialog(cx);
                    on_ok(value, window, cx);
                }
            }
        })
    };
    let sub = Rc::new(Cell::new(Some(sub)));
    let first = Cell::new(true);
    window.open_alert_dialog(cx, move |alert: AlertDialog, window, cx| {
        if first.replace(false) {
            input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        let value = input.read(cx).value().to_string();
        let enabled = accept(&value);
        let (input_ok, on_ok, sub) = (input.clone(), on_ok.clone(), sub.clone());
        let c = ui(cx);
        let mut body = v_flex().w_full().pt(u(4.)).gap(u(6.));
        if let Some(l) = p.label.clone() {
            body = body.child(div().text_size(u(12.5)).text_color(c.muted).child(l));
        }
        body = body.child(text_input(&input));
        if let Some(h) = p.hint.clone() {
            body = body.child(hint(h, cx));
        }
        let alert = alert.confirm().width(px(460.)).title(p.title.clone()).child(body).ok_text(p.ok.clone());
        let alert = if p.danger { alert.ok_variant(ButtonVariant::Danger) } else { alert };
        let accept2 = accept.clone();
        let _ = enabled;
        alert
            .on_ok(move |_, window, cx| {
                let value = input_ok.read(cx).value().trim().to_string();
                if !accept2(&value) {
                    return false;
                }
                on_ok(value, window, cx);
                true
            })
            .on_close(move |_, _, _| {
                sub.take();
            })
    });
}

/// A dialog with several buttons; `choices` are (label, danger, run). Cancel closes.
pub fn choose(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    choices: Vec<(SharedString, bool, Rc<dyn Fn(&mut Window, &mut App)>)>,
) {
    let (title, description) = (title.into(), description.into());
    let choices = Rc::new(choices);
    window.open_dialog(cx, move |dialog, _, cx| {
        let c = ui(cx);
        let choices = choices.clone();
        dialog
            .w(px(560.))
            .title(title.clone())
            .child(
                v_flex()
                    .gap(u(16.))
                    .child(div().text_size(u(14.)).text_color(c.muted).whitespace_normal().child(description.clone()))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(u(8.))
                            .child(Button::new("choose-cancel").label("Cancel").outline().on_click(|_, w, cx| w.close_dialog(cx)))
                            .children(choices.iter().enumerate().map(|(ix, (label, danger, run))| {
                                let run = run.clone();
                                let b = Button::new(("choose", ix)).label(label.clone());
                                let b = if *danger { b.danger() } else if ix + 1 == choices.len() { b.primary() } else { b.outline() };
                                b.on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    run(window, cx);
                                })
                            })),
                    ),
            )
    });
}

/// Copies `text` and confirms with a toast.
pub fn copy(cx: &mut App, text: impl Into<String>, what: &str) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    crate::shell_toasts::info(cx, format!("{what} copied"));
}
