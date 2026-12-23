//! The diff as rows to draw: unified and side-by-side layouts, word-level changes, per-hunk
//! syntax highlighting. Pure data (plus the highlighter), no views. OWNER: work agent.
use gitnoob_core::diff::FileDiff;
use gpui::{HighlightStyle, combine_highlights};
use gpui_component::highlighter::HighlightTheme;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
    /// "No newline at end of file".
    Remark,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub kind: Kind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// Tabs expanded to spaces.
    pub text: String,
    /// Byte ranges of `text` that changed against the paired line (word diff).
    pub words: Vec<Range<usize>>,
}

#[derive(Clone, Debug)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<Line>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Hunk(usize),
    Line { hunk: usize, line: usize },
    /// Side by side: a removed (or context) line on the left, an added (or context) on the right.
    Pair { hunk: usize, left: Option<usize>, right: Option<usize> },
}

impl Row {
    pub fn hunk(&self) -> usize {
        match *self {
            Row::Hunk(h) | Row::Line { hunk: h, .. } | Row::Pair { hunk: h, .. } => h,
        }
    }
}

pub struct Doc {
    pub from: Option<String>,
    pub binary: bool,
    pub truncated: usize,
    pub hunks: Vec<Hunk>,
    pub additions: usize,
    pub deletions: usize,
    /// Highlights per hunk per line, worked out when first drawn.
    styles: Vec<Option<Vec<Vec<(Range<usize>, HighlightStyle)>>>>,
    pub language: &'static str,
}

pub fn expand_tabs(s: &str) -> String {
    if !s.contains('\t') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    let mut col = 0;
    for ch in s.chars() {
        if ch == '\t' {
            let n = 4 - col % 4;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else {
            out.push(ch);
            col += 1;
        }
    }
    out
}

impl Doc {
    pub fn new(diff: &FileDiff, path: &str) -> Doc {
        let mut additions = 0;
        let mut deletions = 0;
        let mut hunks: Vec<Hunk> = diff
            .hunks
            .iter()
            .map(|h| Hunk {
                header: h.header.trim_end().to_string(),
                lines: h
                    .lines
                    .iter()
                    .map(|l| {
                        let kind = match l.origin {
                            '+' => {
                                additions += 1;
                                Kind::Added
                            }
                            '-' => {
                                deletions += 1;
                                Kind::Removed
                            }
                            '\\' => Kind::Remark,
                            _ => Kind::Context,
                        };
                        Line { kind, old: l.old_lineno, new: l.new_lineno, text: expand_tabs(l.content.trim_end_matches(['\n', '\r'])), words: Vec::new() }
                    })
                    .collect(),
            })
            .collect();
        for h in &mut hunks {
            word_diff(h);
        }
        let n = hunks.len();
        Doc {
            from: diff.from.clone(),
            binary: diff.binary,
            truncated: diff.truncated,
            hunks,
            additions,
            deletions,
            styles: vec![None; n],
            language: crate::editor_lang::for_path(path),
        }
    }

    pub fn unified_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (hi, h) in self.hunks.iter().enumerate() {
            rows.push(Row::Hunk(hi));
            rows.extend((0..h.lines.len()).map(|li| Row::Line { hunk: hi, line: li }));
        }
        rows
    }

    /// Side by side: context lines on both sides; within a change block, removed lines pair up
    /// with added lines in order, the longer side running on alone.
    pub fn split_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (hi, h) in self.hunks.iter().enumerate() {
            rows.push(Row::Hunk(hi));
            let mut i = 0;
            while i < h.lines.len() {
                match h.lines[i].kind {
                    Kind::Context | Kind::Remark => {
                        rows.push(Row::Pair { hunk: hi, left: Some(i), right: Some(i) });
                        i += 1;
                    }
                    _ => {
                        let mut removed = Vec::new();
                        let mut added = Vec::new();
                        while i < h.lines.len() && matches!(h.lines[i].kind, Kind::Added | Kind::Removed) {
                            if h.lines[i].kind == Kind::Removed {
                                removed.push(i);
                            } else {
                                added.push(i);
                            }
                            i += 1;
                        }
                        for k in 0..removed.len().max(added.len()) {
                            rows.push(Row::Pair { hunk: hi, left: removed.get(k).copied(), right: added.get(k).copied() });
                        }
                    }
                }
            }
        }
        rows
    }

    /// The highlights of one line, highlighting its hunk on first use (old and new side each as
    /// one text, so strings and comments that span lines colour right).
    pub fn styles(&mut self, hunk: usize, line: usize, theme: &HighlightTheme) -> Vec<(Range<usize>, HighlightStyle)> {
        if self.language == "text" {
            return Vec::new();
        }
        if self.styles[hunk].is_none() {
            self.styles[hunk] = Some(highlight_hunk(&self.hunks[hunk], self.language, theme));
        }
        self.styles[hunk].as_ref().and_then(|s| s.get(line).cloned()).unwrap_or_default()
    }

    /// Forgets the highlights (the theme changed).
    pub fn clear_styles(&mut self) {
        self.styles.iter_mut().for_each(|s| *s = None);
    }

    /// The longest line (for the list's width).
    pub fn longest(&self, rows: &[Row]) -> Option<usize> {
        let len = |r: &Row| match *r {
            Row::Hunk(h) => self.hunks[h].header.len(),
            Row::Line { hunk, line } => self.hunks[hunk].lines[line].text.len(),
            Row::Pair { hunk, left, right } => left.map(|l| self.hunks[hunk].lines[l].text.len()).unwrap_or(0).max(right.map(|l| self.hunks[hunk].lines[l].text.len()).unwrap_or(0)),
        };
        rows.iter().enumerate().max_by_key(|(_, r)| len(r)).map(|(i, _)| i)
    }

    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty()
    }
}

/// Merges syntax and word highlights (both sorted).
pub fn merge(a: Vec<(Range<usize>, HighlightStyle)>, b: Vec<(Range<usize>, HighlightStyle)>) -> Vec<(Range<usize>, HighlightStyle)> {
    if b.is_empty() {
        return a;
    }
    if a.is_empty() {
        return b;
    }
    combine_highlights(a, b).collect()
}

fn highlight_hunk(h: &Hunk, language: &str, theme: &HighlightTheme) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    let mut out = vec![Vec::new(); h.lines.len()];
    for side_new in [false, true] {
        // A PHP hunk from the middle of a file has no `<?php`: without one tree-sitter reads it
        // as HTML text and nothing gets coloured.
        let mut text = if language == "php" && !h.lines.iter().any(|l| l.text.contains("<?")) { "<?php\n".to_string() } else { String::new() };
        let lead = text.len();
        let mut spans: Vec<(usize, Range<usize>)> = Vec::new();
        for (i, l) in h.lines.iter().enumerate() {
            let on_side = match l.kind {
                Kind::Context => true,
                Kind::Added => side_new,
                Kind::Removed => !side_new,
                Kind::Remark => false,
            };
            if !on_side {
                continue;
            }
            let start = text.len();
            text.push_str(&l.text);
            spans.push((i, start..text.len()));
            text.push('\n');
        }
        if text.len() == lead {
            continue;
        }
        let styles = crate::editor_lang::highlight(language, &text, 0..text.len(), theme);
        // Both run from the top of the text down: each line starts looking where the one before it
        // stopped. Starting over for every line took seconds on a new file of ten thousand.
        let mut from = 0;
        for (i, span) in spans {
            while styles.get(from).is_some_and(|(r, _)| r.end <= span.start) {
                from += 1;
            }
            let line_kind = h.lines[i].kind;
            // Context lines are taken from the new side only.
            if line_kind == Kind::Context && !side_new {
                continue;
            }
            let mut v = Vec::new();
            for (r, s) in styles[from..].iter().take_while(|(r, _)| r.start < span.end) {
                let a = r.start.max(span.start) - span.start;
                let b = r.end.min(span.end) - span.start;
                if a < b && *s != HighlightStyle::default() {
                    v.push((a..b, *s));
                }
            }
            out[i] = v;
        }
    }
    out
}

fn tokens(s: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut kind: Option<u8> = None;
    for (i, ch) in s.char_indices() {
        let k = if ch.is_alphanumeric() || ch == '_' {
            0
        } else if ch.is_whitespace() {
            1
        } else {
            2
        };
        match kind {
            Some(prev) if prev == k && k != 2 => {}
            Some(_) => {
                out.push(start..i);
                start = i;
            }
            None => {}
        }
        kind = Some(k);
    }
    if start < s.len() {
        out.push(start..s.len());
    }
    out
}

/// Marks the words that differ between paired removed/added lines of each change block.
fn word_diff(h: &mut Hunk) {
    let mut i = 0;
    while i < h.lines.len() {
        if !matches!(h.lines[i].kind, Kind::Added | Kind::Removed) {
            i += 1;
            continue;
        }
        let mut removed = Vec::new();
        let mut added = Vec::new();
        while i < h.lines.len() && matches!(h.lines[i].kind, Kind::Added | Kind::Removed) {
            if h.lines[i].kind == Kind::Removed {
                removed.push(i);
            } else {
                added.push(i);
            }
            i += 1;
        }
        for (&r, &a) in removed.iter().zip(added.iter()) {
            let (rw, aw) = changed_words(&h.lines[r].text, &h.lines[a].text);
            // A line rewritten whole is not worth marking word by word.
            let rl = h.lines[r].text.trim().len().max(1);
            let al = h.lines[a].text.trim().len().max(1);
            let rsum: usize = rw.iter().map(|x| x.len()).sum();
            let asum: usize = aw.iter().map(|x| x.len()).sum();
            if rsum * 10 > rl * 7 && asum * 10 > al * 7 {
                continue;
            }
            h.lines[r].words = rw;
            h.lines[a].words = aw;
        }
    }
}

/// LCS over tokens; returns the changed byte ranges on each side.
pub fn changed_words(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let a = tokens(old);
    let b = tokens(new);
    if a.len() * b.len() > 60_000 {
        return (Vec::new(), Vec::new());
    }
    let ta: Vec<&str> = a.iter().map(|r| &old[r.clone()]).collect();
    let tb: Vec<&str> = b.iter().map(|r| &new[r.clone()]).collect();
    let (n, m) = (ta.len(), tb.len());
    let mut dp = vec![0u32; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * (m + 1) + j] = if ta[i] == tb[j] { dp[(i + 1) * (m + 1) + j + 1] + 1 } else { dp[(i + 1) * (m + 1) + j].max(dp[i * (m + 1) + j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut keep_a = vec![false; n];
    let mut keep_b = vec![false; m];
    while i < n && j < m {
        if ta[i] == tb[j] {
            keep_a[i] = true;
            keep_b[j] = true;
            i += 1;
            j += 1;
        } else if dp[(i + 1) * (m + 1) + j] >= dp[i * (m + 1) + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let ranges = |toks: &[Range<usize>], keep: &[bool], text: &str| {
        let mut out: Vec<Range<usize>> = Vec::new();
        for (t, k) in toks.iter().zip(keep) {
            if *k || text[t.clone()].trim().is_empty() && out.last().is_none_or(|l| l.end != t.start) {
                continue;
            }
            match out.last_mut() {
                Some(last) if last.end == t.start => last.end = t.end,
                _ => out.push(t.clone()),
            }
        }
        out
    };
    (ranges(&a, &keep_a, old), ranges(&b, &keep_b, new))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn words_differ() {
        let (a, b) = changed_words("let total = price * 2;", "let total = price * 3;");
        assert_eq!(a.len(), 1);
        assert_eq!(&"let total = price * 2;"[a[0].clone()], "2");
        assert_eq!(&"let total = price * 3;"[b[0].clone()], "3");
    }
    /// Every line of a long hunk gets its own colours, in order, both sides.
    #[::core::prelude::v1::test]
    fn a_long_hunk_is_coloured_to_the_end() {
        let theme = HighlightTheme::default_dark();
        let line = |kind, n: usize| Line { kind, old: None, new: None, text: format!("    let name_{n} = \"text\"; // note"), words: Vec::new() };
        let lines = (0..3000).map(|n| line(if n % 3 == 0 { Kind::Removed } else if n % 3 == 1 { Kind::Added } else { Kind::Context }, n)).collect();
        let styles = highlight_hunk(&Hunk { header: String::new(), lines }, "rust", &theme);
        assert!(!styles[0].is_empty());
        for (n, s) in styles.iter().enumerate() {
            assert!(s.iter().any(|(r, _)| r.start == 4 && r.end == 7), "`let` of line {n}: {s:?}");
        }
    }
    #[::core::prelude::v1::test]
    fn tabs_expand() {
        assert_eq!(expand_tabs("\tx"), "    x");
        assert_eq!(expand_tabs("ab\tx"), "ab  x");
    }
}
