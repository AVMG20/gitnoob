//! Two small dialogs around conflicts. `open_discard`: throw the named conflicts away, back to
//! what the branch had. `open_compare`: an editor's file changed on disk while it was being
//! edited; pick, difference by difference, yours, the disk's or both, then save the result
//! through `on_save`. OWNER: core agent.
use crate::project::Project;
use crate::review_model::Tone;
use crate::review_ui::*;
use crate::theme::{u, ui};
use gitnoob_core::commands;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use std::rc::Rc;

/// "Throw these conflicts away?": back to what HEAD had, for each path.
pub fn open_discard(project: Entity<Project>, paths: Vec<String>, window: &mut Window, cx: &mut App) {
    if paths.is_empty() {
        return;
    }
    let head = project.read(cx).info.as_ref().map(|i| i.head.clone()).unwrap_or_else(|| "the branch".into());
    let n = paths.len();
    let title = if n == 1 { "Throw this conflict away?".to_string() } else { format!("Throw {n} conflicts away?") };
    let paths = Rc::new(paths);
    window.open_dialog(cx, move |d, _, cx| {
        let c = ui(cx);
        let project = project.clone();
        let paths = paths.clone();
        let shown: Vec<String> = paths.iter().take(8).cloned().collect();
        let more = n.saturating_sub(8);
        d.title(title.clone()).w(px(520.)).child(
            v_flex()
                .gap(u(12.))
                .child(div().text_size(u(13.5)).text_color(c.muted).child(format!("Back to what {head} had. Whatever the other side brought into {} is dropped.", if n == 1 { "this file" } else { "these files" })))
                .child(v_flex().gap(u(2.)).children(shown.into_iter().map(|p| mono_chip(p, cx))).when(more > 0, |el| el.child(div().text_size(u(12.5)).text_color(c.muted).child(format!("…and {more} more")))))
                .child(
                    h_flex()
                        .gap(u(8.))
                        .justify_end()
                        .child(Button::new("discard-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("discard-go").danger().label(if n == 1 { "Throw it away".to_string() } else { format!("Throw {n} away") }).on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let list = (*paths).clone();
                            project.update(cx, |p, cx| p.op("Throwing the conflicts away…", move |s| commands::conflict_discard(s, list), |_, _, _| {}, cx));
                        })),
                ),
        )
    });
}

/// A run of lines that are the same on both sides, or differ.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Same(Vec<String>),
    Differ { mine: Vec<String>, theirs: Vec<String> },
}

/// Lines of `mine` and `theirs` in runs of same and different (LCS; one big difference when
/// the files are too large to compare line by line).
pub fn compare(mine: &str, theirs: &str) -> Vec<Part> {
    let a: Vec<&str> = mine.lines().collect();
    let b: Vec<&str> = theirs.lines().collect();
    let (n, m) = (a.len(), b.len());
    if n.saturating_mul(m) > 4_000_000 {
        return vec![Part::Differ { mine: a.iter().map(|s| s.to_string()).collect(), theirs: b.iter().map(|s| s.to_string()).collect() }];
    }
    // lcs[i][j] = LCS length of a[i..], b[j..].
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let mut parts: Vec<Part> = Vec::new();
    let (mut i, mut j) = (0, 0);
    let push_same = |parts: &mut Vec<Part>, l: &str| match parts.last_mut() {
        Some(Part::Same(v)) => v.push(l.to_string()),
        _ => parts.push(Part::Same(vec![l.to_string()])),
    };
    let push_diff = |parts: &mut Vec<Part>, mine: Option<&str>, theirs: Option<&str>| {
        if !matches!(parts.last(), Some(Part::Differ { .. })) {
            parts.push(Part::Differ { mine: vec![], theirs: vec![] });
        }
        if let Some(Part::Differ { mine: m, theirs: t }) = parts.last_mut() {
            if let Some(l) = mine {
                m.push(l.to_string());
            }
            if let Some(l) = theirs {
                t.push(l.to_string());
            }
        }
    };
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            push_same(&mut parts, a[i]);
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            push_diff(&mut parts, None, Some(b[j]));
            j += 1;
        } else {
            push_diff(&mut parts, Some(a[i]), None);
            i += 1;
        }
    }
    parts
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Keep {
    Mine,
    Theirs,
    Both,
}

struct CompareDialog {
    parts: Vec<Part>,
    picks: Vec<Option<Keep>>,
    on_save: Rc<dyn Fn(String, &mut Window, &mut App)>,
}

impl CompareDialog {
    fn result(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        let mut di = 0;
        for p in &self.parts {
            match p {
                Part::Same(l) => out.extend(l.iter().cloned()),
                Part::Differ { mine, theirs } => {
                    match self.picks.get(di).copied().flatten() {
                        Some(Keep::Mine) => out.extend(mine.iter().cloned()),
                        Some(Keep::Theirs) => out.extend(theirs.iter().cloned()),
                        Some(Keep::Both) => {
                            out.extend(mine.iter().cloned());
                            out.extend(theirs.iter().cloned());
                        }
                        None => {}
                    }
                    di += 1;
                }
            }
        }
        let mut text = out.join("\n");
        text.push('\n');
        text
    }
}

impl Render for CompareDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let font = code_font(cx);
        let size = code_size(cx);
        let row = code_row(cx);
        let left = self.picks.iter().filter(|p| p.is_none()).count();
        let mut di = 0usize;
        let mut col = v_flex().gap(u(8.));
        for p in &self.parts {
            match p {
                Part::Same(lines) => {
                    let shown = if lines.len() > 6 { format!("{} unchanged lines", lines.len()) } else { lines.join("\n") };
                    col = col.child(div().px(u(10.)).py(u(4.)).rounded(px(4.)).bg(c.status_bar).font_family(font.clone()).text_size(size).text_color(c.muted).whitespace_nowrap().child(shown));
                }
                Part::Differ { mine, theirs } => {
                    let ix = di;
                    di += 1;
                    let pick = self.picks[ix];
                    let side = |lines: &Vec<String>, color: Hsla| {
                        v_flex().flex_1().min_w_0().font_family(font.clone()).text_size(size).children(lines.iter().map(|l| div().h(row).px(u(8.)).flex().items_center().bg(color.opacity(0.10)).whitespace_nowrap().overflow_hidden().child(SharedString::from(l.clone())))).when(lines.is_empty(), |el| el.child(div().h(row).px(u(8.)).text_color(c.placeholder).child("(nothing)")))
                    };
                    let label = match pick {
                        Some(Keep::Mine) => "keeps yours",
                        Some(Keep::Theirs) => "keeps what is on disk",
                        Some(Keep::Both) => "keeps both",
                        None => "not decided yet",
                    };
                    let btn = |id: &'static str, text: &'static str, k: Keep, cx: &mut Context<Self>| {
                        Button::new((id, ix)).small().when(pick == Some(k), |b| b.primary()).when(pick != Some(k), |b| b.ghost()).label(text).on_click(cx.listener(move |this, _, _, cx| {
                            this.picks[ix] = Some(k);
                            cx.notify();
                        }))
                    };
                    col = col.child(
                        v_flex()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(if pick.is_some() { c.border } else { c.warning.opacity(0.5) })
                            .overflow_hidden()
                            .child(
                                h_flex()
                                    .h(u(34.))
                                    .px(u(10.))
                                    .gap(u(6.))
                                    .bg(c.title_bar)
                                    .child(div().flex_1().text_size(u(12.5)).text_color(if pick.is_some() { c.muted } else { c.warning }).child(format!("Difference {} · {label}", ix + 1)))
                                    .child(btn("cmp-mine", "Yours", Keep::Mine, cx))
                                    .child(btn("cmp-theirs", "On disk", Keep::Theirs, cx))
                                    .child(btn("cmp-both", "Both", Keep::Both, cx)),
                            )
                            .child(h_flex().items_start().child(side(mine, c.match_fg)).child(div().w(px(1.)).self_stretch().bg(c.border)).child(side(theirs, c.warning))),
                    );
                }
            }
        }
        v_flex()
            .gap(u(12.))
            .child(h_flex().text_size(u(12.5)).text_color(c.muted).child(div().flex_1().child("Your edits")).child(div().flex_1().child("On disk now")))
            .child(div().id("cmp-body").max_h(u(460.)).overflow_y_scroll().child(col))
            .child(
                h_flex()
                    .gap(u(8.))
                    .child(div().flex_1().text_size(u(13.)).text_color(if left > 0 { c.warning } else { c.muted }).child(if left > 0 { format!("{left} difference{} left to decide", if left == 1 { "" } else { "s" }) } else { "All decided".into() }))
                    .child(Button::new("cmp-cancel").outline().label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("cmp-save").primary().label("Save the result").disabled(left > 0).on_click(cx.listener(|this, _, window, cx| {
                        let text = this.result();
                        let save = this.on_save.clone();
                        window.close_dialog(cx);
                        save(text, window, cx);
                    }))),
            )
    }
}

/// Compares the editor's text with the disk's, difference by difference.
pub fn open_compare(path: &str, mine: String, theirs: String, on_save: impl Fn(String, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
    let parts = compare(&mine, &theirs);
    let n = parts.iter().filter(|p| matches!(p, Part::Differ { .. })).count();
    if n == 0 {
        crate::shell_toasts::info(cx, "Nothing differs: the disk has your text");
        return;
    }
    let dialog = cx.new(|_| CompareDialog { parts, picks: vec![None; n], on_save: Rc::new(on_save) });
    let title = format!("Compare {}", path.rsplit('/').next().unwrap_or(path));
    let _ = Tone::None;
    window.open_dialog(cx, move |d, _, _| d.title(title.clone()).w(px(900.)).child(dialog.clone()));
}

#[cfg(test)]
mod tests {
    use super::{Part, compare};

    #[test]
    fn differences_come_in_runs() {
        let parts = compare("a\nb\nc\nd\n", "a\nB\nc\nd\ne\n");
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0], Part::Same(vec!["a".into()]));
        assert_eq!(parts[1], Part::Differ { mine: vec!["b".into()], theirs: vec!["B".into()] });
        assert_eq!(parts[3], Part::Differ { mine: vec![], theirs: vec!["e".into()] });
    }
}
