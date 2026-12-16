//! Small shared UI pieces for the shell dialogs (segmented control, labeled fields, section
//! headers, key caps). OWNER: shell agent.
use crate::theme::{u, ui};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::h_flex;
use std::rc::Rc;

/// A compact segmented control. `on_select` receives the index of the clicked option.
pub fn segmented(
    id: impl Into<ElementId>,
    options: &[&'static str],
    selected: usize,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let c = ui(cx);
    let on_select = Rc::new(on_select);
    h_flex()
        .id(id)
        .h(u(32.))
        .p(px(3.))
        .gap(px(2.))
        .rounded(px(5.))
        .bg(c.bg)
        .border_1()
        .border_color(c.border)
        .children(options.iter().enumerate().map(|(ix, label)| {
            let is_sel = ix == selected;
            let on_select = on_select.clone();
            div()
                .id(ix)
                .h_full()
                .flex_1()
                .px(u(12.))
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .rounded(px(3.))
                .text_size(u(13.))
                .cursor_pointer()
                .when(is_sel, |this| this.bg(c.selected).text_color(c.text))
                .when(!is_sel, |this| this.text_color(c.muted).hover(move |s| s.text_color(c.text)))
                .child(*label)
                .on_click(move |_, window, cx| on_select(ix, window, cx))
        }))
}

/// A small muted label above a form control.
pub fn field(label: impl Into<SharedString>, child: impl IntoElement, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(u(6.))
        .min_w_0()
        .flex_1()
        .child(div().text_size(u(12.5)).text_color(ui(cx).muted).child(label.into()))
        .child(child)
}

/// Small muted section header (Delta style: sentence case, medium weight).
pub fn section_label(label: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(u(12.)).font_weight(FontWeight::MEDIUM).text_color(ui(cx).muted).child(label.into())
}

/// Muted helper text.
pub fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(u(12.5)).text_color(ui(cx).muted).child(text.into())
}

/// A key cap label like "⌘K".
pub fn keycap(keys: impl Into<SharedString>, cx: &App) -> Div {
    let c = ui(cx);
    div()
        .flex_none()
        .px(u(6.))
        .h(u(20.))
        .flex()
        .items_center()
        .rounded(px(3.))
        .border_1()
        .border_color(c.border)
        .bg(c.elevated)
        .text_size(u(12.))
        .text_color(c.muted)
        .child(keys.into())
}

/// A 1px horizontal hairline.
pub fn hairline(cx: &App) -> Div {
    div().h(px(1.)).w_full().flex_none().bg(ui(cx).border)
}

/// Vertical indent guides for a tree row (the row must be `relative()`): one 1px line per
/// `(x, strong)`, `x` in design px from the row's left edge.
pub fn indent_guides(guides: impl IntoIterator<Item = (f32, bool)>, cx: &App) -> impl Iterator<Item = Div> {
    let c = ui(cx);
    guides.into_iter().map(move |(x, strong)| div().absolute().top_0().bottom_0().left(u(x)).w(px(1.)).bg(if strong { c.guide_active } else { c.guide }))
}

/// For tree rows given by depth: the half-open row range whose guides at `level` belong to the
/// folder holding row `sel` (its siblings and their children), for drawing that guide stronger.
pub fn active_block(depths: &[usize], sel: Option<usize>) -> Option<(usize, usize, usize)> {
    let sel = sel?;
    let d = *depths.get(sel)?;
    let level = d.checked_sub(1)?;
    let mut start = sel;
    while start > 0 && depths[start - 1] > level {
        start -= 1;
    }
    let mut end = sel + 1;
    while end < depths.len() && depths[end] > level {
        end += 1;
    }
    Some((level, start, end))
}

/// A 28px ghost icon button (title bar, panel headers).
pub fn icon_button(id: impl Into<ElementId>, icon: impl Into<gpui_component::Icon>) -> gpui_component::button::Button {
    use gpui_component::button::ButtonVariants as _;
    use gpui_component::Sizable as _;
    gpui_component::button::Button::new(id).icon(icon).ghost().small().w(u(28.)).h(u(28.))
}

/// A 32px text input with 14px text (dialogs, settings).
pub fn text_input(state: &Entity<gpui_component::input::InputState>) -> gpui_component::input::Input {
    use gpui_component::Sizable as _;
    gpui_component::input::Input::new(state).large().h(u(32.))
}

/// "just now", "5m ago", "3h ago", "4d ago", or the date for older times (unix seconds).
pub fn ago(secs: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let diff = now - secs;
    if diff < 60 {
        "just now".into()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else if diff < 86400 * 30 {
        format!("{}d ago", diff / 86400)
    } else {
        date(secs)
    }
}

/// `2026-08-25` for unix seconds (UTC).
pub fn date(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    // Civil from days (Howard Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod guide_tests {
    use super::active_block;

    #[::core::prelude::v1::test]
    fn the_active_guide_spans_the_folder_holding_the_selection() {
        // feature/ (1) > a (2), b (2) > ui/ (2) > c (3); fix/ (1) > d (2)
        let depths = [0, 1, 2, 2, 2, 3, 1, 2];
        assert_eq!(active_block(&depths, Some(3)), Some((1, 2, 6)));
        assert_eq!(active_block(&depths, Some(5)), Some((2, 5, 6)));
        assert_eq!(active_block(&depths, Some(7)), Some((1, 7, 8)));
        assert_eq!(active_block(&depths, Some(0)), None);
        assert_eq!(active_block(&depths, None), None);
    }
}

/// An absolutely placed, invisible element that keeps `slot(view)` at the width (in unzoomed
/// pixels) of the element it is added to, and re-renders the view when that width changes by
/// more than 4px. Lets a pane switch to a narrow layout from its own width rather than the
/// window's. Put the parent in `relative()`.
pub fn width_probe<V: 'static>(view: WeakEntity<V>, slot: fn(&mut V) -> &mut f32) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let w = f32::from(bounds.size.width) / f32::from(window.rem_size()) * crate::theme::BASE_FONT;
            view.update(cx, |this, cx| {
                let s = slot(this);
                if (*s - w).abs() > 4. {
                    *s = w;
                    cx.notify();
                }
            })
            .ok();
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// What a [`resize_edge`] reports. Positions are window coordinates along the edge's axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EdgeEvent {
    /// The button went down on the edge.
    Start(Pixels),
    /// The pointer moved while the button is held.
    Move(Pixels),
    /// The button came up (or the press was lost).
    End,
    /// A double click on the edge.
    Reset,
}

/// A pane resize edge: an `thickness` wide band (the caller positions it), a resize cursor, a
/// 2px accent line while hovered or dragged.
///
/// It does not use GPUI's drag and drop: the press, the moves and the release are read in the
/// capture phase of the window's mouse events, so nothing painted around it (a list row that
/// starts its own drag, a scrollbar, a focus change on press) can keep a press that landed on the
/// edge from resizing, and no drag threshold or drop target is involved. `dragging` is the
/// caller's (it lives across frames); `on` hears every event.
pub fn resize_edge(
    id: impl Into<ElementId>,
    axis: Axis,
    dragging: Rc<std::cell::Cell<bool>>,
    on: impl Fn(EdgeEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let accent = ui(cx).accent;
    let on = Rc::new(on);
    let vertical = axis == Axis::Vertical;
    let style = if vertical { CursorStyle::ResizeUpDown } else { CursorStyle::ResizeLeftRight };
    let along = move |p: Point<Pixels>| if vertical { p.y } else { p.x };
    div().id(id).occlude().child(
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _cx| {
                let active = dragging.get();
                let hovered = hitbox.is_hovered(window);
                if active || hovered {
                    let line = if vertical {
                        Bounds::new(point(bounds.left(), bounds.center().y - px(1.)), size(bounds.size.width, px(2.)))
                    } else {
                        Bounds::new(point(bounds.center().x - px(1.), bounds.top()), size(px(2.), bounds.size.height))
                    };
                    window.paint_quad(fill(line, accent));
                }
                window.set_cursor_style(style, &hitbox);
                if active {
                    window.set_window_cursor_style(style);
                }
                window.on_mouse_event({
                    let (hitbox, dragging, on) = (hitbox.clone(), dragging.clone(), on.clone());
                    move |ev: &MouseDownEvent, phase, window, cx| {
                        if phase.capture() && ev.button == MouseButton::Left && hitbox.is_hovered(window) {
                            if ev.click_count >= 2 {
                                dragging.set(false);
                                on(EdgeEvent::Reset, window, cx);
                            } else {
                                dragging.set(true);
                                on(EdgeEvent::Start(along(ev.position)), window, cx);
                            }
                            window.prevent_default();
                            cx.stop_propagation();
                            window.refresh();
                        }
                    }
                });
                window.on_mouse_event({
                    let (hitbox, dragging, on) = (hitbox.clone(), dragging.clone(), on.clone());
                    move |ev: &MouseMoveEvent, phase, window, cx| {
                        if !phase.capture() {
                            return;
                        }
                        if dragging.get() {
                            if ev.pressed_button == Some(MouseButton::Left) {
                                on(EdgeEvent::Move(along(ev.position)), window, cx);
                            } else {
                                dragging.set(false);
                                on(EdgeEvent::End, window, cx);
                                window.refresh();
                            }
                            cx.stop_propagation();
                        } else if hitbox.is_hovered(window) != hovered {
                            window.refresh();
                        }
                    }
                });
                window.on_mouse_event({
                    let (dragging, on) = (dragging.clone(), on.clone());
                    move |ev: &MouseUpEvent, phase, window, cx| {
                        if phase.capture() && ev.button == MouseButton::Left && dragging.get() {
                            dragging.set(false);
                            on(EdgeEvent::End, window, cx);
                            cx.stop_propagation();
                            window.refresh();
                        }
                    }
                });
            },
        )
        .size_full(),
    )
}

/// The × of a card, toast or banner: a 22px square ghost button with a hover background and a
/// "Dismiss" tooltip. Give its row `items_center` and some right padding.
pub fn dismiss_button(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let c = ui(cx);
    div()
        .id(id)
        .flex_none()
        .size(u(22.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(c.muted)
        .hover(|s| s.bg(c.hover).text_color(c.text))
        .child(gpui_component::Icon::new(crate::assets::Lucide("x")).size(u(14.)))
        .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Dismiss").build(window, cx))
}
