//! A small Zed-style find bar (query · Aa · ab · n of m · ↑ ↓ · ×) for lists, diffs and the
//! editor: the graph, the diff viewer and the file editor embed one. OWNER: work agent.
use crate::diff_style::icon;
use crate::theme::{u, ui};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{IconName, Selectable as _, Sizable as _, button::{Button, ButtonVariants as _}, h_flex};
use std::ops::Range;

pub enum FindEvent {
    /// The query or the options changed (the query as typed; read the options with
    /// `FindBar::options`).
    Query(String),
    Next,
    Previous,
    Close,
}

/// Match case / whole words. Only shown when the owner asks for them (`with_toggles`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub case: bool,
    pub word: bool,
}

pub struct FindBar {
    pub input: Entity<InputState>,
    /// (current 0-based, total) as the owner last reported it.
    count: Option<(usize, usize)>,
    options: FindOptions,
    toggles: bool,
    _sub: Subscription,
}

impl EventEmitter<FindEvent> for FindBar {}

actions!(find_bar, [FindNext, FindPrevious, FindClose, ToggleCase, ToggleWord]);

impl FindBar {
    pub fn new(placeholder: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        static KEYS: std::sync::Once = std::sync::Once::new();
        KEYS.call_once(|| {
            cx.bind_keys([
                KeyBinding::new("shift-enter", FindPrevious, Some("WorkFindBar")),
                KeyBinding::new("up", FindPrevious, Some("WorkFindBar")),
                KeyBinding::new("down", FindNext, Some("WorkFindBar")),
                KeyBinding::new("escape", FindClose, Some("WorkFindBar")),
                KeyBinding::new("alt-cmd-c", ToggleCase, Some("WorkFindBar")),
                KeyBinding::new("alt-cmd-w", ToggleWord, Some("WorkFindBar")),
            ]);
        });
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.to_string()));
        let sub = cx.subscribe_in(&input, window, |_: &mut Self, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::Change => {
                let q = input.read(cx).value().to_string();
                cx.emit(FindEvent::Query(q));
            }
            InputEvent::PressEnter { shift, .. } => cx.emit(if *shift { FindEvent::Previous } else { FindEvent::Next }),
            _ => {}
        });
        Self { input, count: None, options: FindOptions::default(), toggles: false, _sub: sub }
    }

    /// Show the match-case and whole-word toggles.
    pub fn with_toggles(mut self) -> Self {
        self.toggles = true;
        self
    }

    pub fn options(&self) -> FindOptions {
        self.options
    }

    pub fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_query(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.set_value(q.to_string(), window, cx));
        // `set_value` does not report a change: tell the owner ourselves.
        cx.emit(FindEvent::Query(q.to_string()));
    }

    /// Focus the query and select it (⌘F again re-selects).
    pub fn focus_query(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let input = this.read(cx).input.clone();
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
    }

    pub fn set_count(&mut self, count: Option<(usize, usize)>, cx: &mut Context<Self>) {
        if self.count != count {
            self.count = count;
            cx.notify();
        }
    }

    fn toggle(&mut self, word: bool, cx: &mut Context<Self>) {
        if !self.toggles {
            return;
        }
        if word {
            self.options.word = !self.options.word;
        } else {
            self.options.case = !self.options.case;
        }
        let q = self.query(cx);
        cx.emit(FindEvent::Query(q));
        cx.notify();
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Byte ranges of `query` in `text` under `opts` (non-overlapping, left to right).
pub fn matches(text: &str, query: &str, opts: FindOptions) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if query.is_empty() {
        return out;
    }
    let (hay, needle) = if opts.case { (text.to_string(), query.to_string()) } else { (text.to_lowercase(), query.to_lowercase()) };
    // Lowercasing can change byte lengths (rare scripts): fall back to exact matching there.
    let (hay, needle) = if hay.len() == text.len() { (hay, needle) } else { (text.to_string(), query.to_string()) };
    let mut from = 0;
    while let Some(at) = hay[from..].find(&needle) {
        let s = from + at;
        let e = s + needle.len();
        let whole = !opts.word || (!text[..s].chars().next_back().is_some_and(is_word) && !text[e..].chars().next().is_some_and(is_word));
        if whole {
            out.push(s..e);
            from = e;
        } else {
            from = s + text[s..].chars().next().map_or(1, char::len_utf8);
        }
        if from >= hay.len() {
            break;
        }
    }
    out
}

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let has_query = !self.input.read(cx).value().is_empty();
        let label: SharedString = match self.count {
            _ if !has_query => "".into(),
            Some((_, 0)) | None => "No matches".into(),
            Some((i, n)) => format!("{} of {n}", i + 1).into(),
        };
        let opts = self.options;
        let toggle = |id: &'static str, name: &'static str, on: bool, tip: &'static str, word: bool, cx: &mut Context<Self>| {
            crate::shell_widgets::icon_button(id, icon(name))
                .selected(on)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(word, cx)))
        };
        h_flex()
            .key_context("WorkFindBar")
            .on_action(cx.listener(|_, _: &FindNext, _, cx| cx.emit(FindEvent::Next)))
            .on_action(cx.listener(|_, _: &FindPrevious, _, cx| cx.emit(FindEvent::Previous)))
            .on_action(cx.listener(|_, _: &FindClose, _, cx| cx.emit(FindEvent::Close)))
            .on_action(cx.listener(|this, _: &ToggleCase, _, cx| this.toggle(false, cx)))
            .on_action(cx.listener(|this, _: &ToggleWord, _, cx| this.toggle(true, cx)))
            .h(u(40.))
            .flex_none()
            .pl(u(12.))
            .pr(u(8.))
            .gap(u(4.))
            .border_b_1()
            .border_color(c.border)
            .bg(c.title_bar)
            .child(gpui_component::Icon::new(IconName::Search).size(u(14.)).text_color(c.muted).mr(u(4.)))
            .child(div().flex_1().min_w_0().child(Input::new(&self.input).appearance(false).small()))
            .when(self.toggles, |d| {
                d.child(toggle("find-case", "case-sensitive", opts.case, "Match case (⌥⌘C)", false, cx)).child(toggle("find-word", "whole-word", opts.word, "Whole words (⌥⌘W)", true, cx))
            })
            .child(
                div()
                    .flex_none()
                    .min_w(u(78.))
                    .px(u(6.))
                    .text_right()
                    .text_size(u(12.5))
                    .text_color(if has_query && self.count.is_none_or(|(_, n)| n == 0) { c.danger } else { c.muted })
                    .child(label),
            )
            .child(
                Button::new("find-prev")
                    .icon(icon("chevron-up"))
                    .ghost()
                    .small()
                    .tooltip("Previous match (⇧↵)")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FindEvent::Previous))),
            )
            .child(
                Button::new("find-next")
                    .icon(icon("chevron-down"))
                    .ghost()
                    .small()
                    .tooltip("Next match (↵)")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FindEvent::Next))),
            )
            .child(
                Button::new("find-close")
                    .icon(IconName::Close)
                    .ghost()
                    .small()
                    .tooltip("Close (Esc)")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FindEvent::Close))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{FindOptions, matches};

    #[test]
    fn finds_with_case_and_words() {
        let none = FindOptions::default();
        assert_eq!(matches("Foo foo food", "foo", none), vec![0..3, 4..7, 8..11]);
        assert_eq!(matches("Foo foo food", "foo", FindOptions { case: true, word: false }), vec![4..7, 8..11]);
        assert_eq!(matches("Foo foo food", "foo", FindOptions { case: false, word: true }), vec![0..3, 4..7]);
        assert_eq!(matches("a_foo foo", "foo", FindOptions { case: false, word: true }), vec![6..9]);
        assert!(matches("abc", "", none).is_empty());
    }
}
