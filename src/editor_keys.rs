//! What the editor's line and multi-caret keys do, worked out on plain text: duplicate, delete,
//! move and comment lines, and selecting the next occurrence. Nothing here knows about the
//! editor; `editor.rs` applies the results.
use std::ops::Range;

/// A selection as the editor hands it out: a byte range, and whether its caret is at the start.
/// Lists of them have the active one first.
pub type Sel = (Range<usize>, bool);

/// One edit (so one undo step) and the selections after it.
#[derive(Debug, PartialEq)]
pub struct Change {
    pub range: Range<usize>,
    pub text: String,
    pub sels: Vec<Sel>,
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

/// Several edits (in text order, not overlapping) as one that spans them all.
fn join(text: &str, edits: Vec<(Range<usize>, String)>, sels: Vec<Sel>) -> Option<Change> {
    let range = edits.first()?.0.start..edits.last()?.0.end;
    let mut out = String::new();
    let mut at = range.start;
    for (r, new) in edits {
        out.push_str(&text[at..r.start]);
        out.push_str(&new);
        at = r.end;
    }
    Some(Change { range, text: out, sels })
}

/// The lines the selections touch, as ranges without their last newline. Lines next to each other
/// come back as one range. A selection that ends at the very start of a line leaves that line out.
fn blocks(text: &str, sels: &[Sel]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = sels.iter().map(|(r, _)| r.clone()).collect();
    ranges.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        let last = if r.end > r.start && text[..r.end].ends_with('\n') { r.end - 1 } else { r.end };
        let (start, end) = (line_start(text, r.start), line_end(text, last));
        match out.last_mut() {
            Some(b) if start <= b.end + 1 => b.end = b.end.max(end),
            _ => out.push(start..end),
        }
    }
    out
}

/// With nothing selected, the caret's line again under itself. A selection is copied in after
/// itself, and the copy is what is selected then.
pub fn duplicate(text: &str, sels: &[Sel]) -> Option<Change> {
    let mut order: Vec<usize> = (0..sels.len()).collect();
    order.sort_by_key(|&i| sels[i].0.start);
    let mut edits = Vec::new();
    let mut after = sels.to_vec();
    let mut added = 0;
    let mut done_line = None;
    for i in order {
        let r = &sels[i].0;
        if r.is_empty() {
            let (start, end) = (line_start(text, r.start), line_end(text, r.start));
            // Two carets on one line copy it once.
            if done_line != Some(start) {
                done_line = Some(start);
                // Put in at the caret instead of at the line's end: the text comes out the same,
                // and undo has the caret where it was.
                let new = format!("{}\n{}", &text[r.start..end], &text[start..r.start]);
                added += new.len();
                edits.push((r.clone(), new));
            }
        } else {
            added += r.len();
            edits.push((r.end..r.end, text[r.clone()].to_string()));
        }
        after[i].0 = r.start + added..r.end + added;
    }
    join(text, edits, after)
}

/// Takes out the lines the selections touch. The caret keeps its column on the line that follows.
pub fn delete_lines(text: &str, sels: &[Sel]) -> Option<Change> {
    let blocks = blocks(text, sels);
    let mut edits = Vec::new();
    let mut left = String::new();
    let mut at = 0;
    for b in &blocks {
        let cut = if b.end < text.len() { b.start..b.end + 1 } else { b.start.saturating_sub(1)..b.end };
        left.push_str(&text[at..cut.start]);
        at = cut.end;
        edits.push((cut, String::new()));
    }
    left.push_str(&text[at..]);
    let mut after: Vec<Sel> = Vec::new();
    for (r, reversed) in sels {
        let i = blocks.iter().rposition(|b| b.start <= r.start)?;
        let head = if *reversed { r.start } else { r.end };
        let column = text[line_start(text, head)..head].chars().count();
        let gone: usize = edits[..i].iter().map(|(cut, _)| cut.len()).sum();
        let start = line_start(&left, (blocks[i].start - gone).min(left.len()));
        let line = &left[start..line_end(&left, start)];
        let caret = start + line.char_indices().nth(column).map_or(line.len(), |(i, _)| i);
        if !after.iter().any(|(r, _)| r.start == caret) {
            after.push((caret..caret, false));
        }
    }
    join(text, edits, after)
}

/// Swaps the lines the selections touch with the line above or below. `None` at the edge.
pub fn move_lines(text: &str, sels: &[Sel], up: bool) -> Option<Change> {
    let blocks = blocks(text, sels);
    let mut edits = Vec::new();
    let mut shifts = Vec::new();
    for b in &blocks {
        if up {
            let above = line_start(text, b.start.checked_sub(1)?);
            edits.push((above..b.end, format!("{}\n{}", &text[b.clone()], &text[above..b.start - 1])));
            shifts.push(b.start - above);
        } else {
            if b.end >= text.len() {
                return None;
            }
            let below = line_end(text, b.end + 1);
            edits.push((b.start..below, format!("{}\n{}", &text[b.end + 1..below], &text[b.clone()])));
            shifts.push(below - b.end);
        }
    }
    let after = sels
        .iter()
        .filter_map(|(r, reversed)| {
            let by = shifts[blocks.iter().rposition(|b| b.start <= r.start)?];
            let to = |o: usize| if up { o - by } else { (o + by).min(text.len()) };
            Some((to(r.start)..to(r.end), *reversed))
        })
        .collect();
    join(text, edits, after)
}

/// Comments the lines the selections touch, or uncomments them when every one is commented.
/// `marks` gives the comment's opening and closing text for the line at an offset (the closing one
/// is empty for a line comment); `None` where the file has no comments.
pub fn toggle_comment(text: &str, sels: &[Sel], marks: impl Fn(usize) -> Option<(&'static str, &'static str)>) -> Option<Change> {
    struct Line {
        code: Range<usize>,
        open: &'static str,
        close: &'static str,
        indent: usize,
    }
    let mut lines = Vec::new();
    for b in blocks(text, sels) {
        let (open, close) = marks(b.start)?;
        let mut group = Vec::new();
        let mut start = b.start;
        for line in text[b.clone()].split('\n') {
            let code = line.trim();
            if !code.is_empty() {
                let indent = line.len() - line.trim_start().len();
                group.push(Line { code: start + indent..start + indent + code.len(), open, close, indent });
            }
            start += line.len() + 1;
        }
        // The marks go in one column, at the line that is indented least.
        let indent = group.iter().map(|l| l.indent).min().unwrap_or(0);
        group.iter_mut().for_each(|l| l.indent -= indent);
        lines.extend(group);
    }
    let commented = |l: &Line| {
        let code = &text[l.code.clone()];
        code.len() >= l.open.len() + l.close.len() && code.starts_with(l.open) && code.ends_with(l.close)
    };
    let off = lines.iter().all(commented);
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for l in &lines {
        let Range { start, end } = l.code;
        if off {
            let inner = &text[start + l.open.len()..end - l.close.len()];
            let lead = inner.starts_with(' ') as usize;
            edits.push((start..start + l.open.len() + lead, String::new()));
            if !l.close.is_empty() {
                let tail = (inner.len() > lead && inner.ends_with(' ')) as usize;
                edits.push((end - l.close.len() - tail..end, String::new()));
            }
        } else {
            let at = start - l.indent;
            edits.push((at..at, format!("{} ", l.open)));
            if !l.close.is_empty() {
                edits.push((end..end, format!(" {}", l.close)));
            }
        }
    }
    // Where an offset ends up. A caret at a mark that goes in stays with the code after it, except
    // at the closing one.
    let moved = |o: usize| {
        let mut to = o;
        for (r, new) in &edits {
            if r.end <= o && !(new.starts_with(' ') && r.end == o) {
                to = to + new.len() - r.len();
            } else if r.start < o {
                to -= o - r.start;
            }
        }
        to
    };
    let after = sels.iter().map(|(r, reversed)| (moved(r.start)..moved(r.end), *reversed)).collect();
    join(text, edits, after)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The word a caret is in or at the end of.
pub fn word_at(text: &str, at: usize) -> Option<Range<usize>> {
    let start = at - text[..at].chars().rev().take_while(|c| is_word(*c)).map(char::len_utf8).sum::<usize>();
    let end = at + text[at..].chars().take_while(|c| is_word(*c)).map(char::len_utf8).sum::<usize>();
    (start < end).then_some(start..end)
}

/// Where the active selection's text also is, going down from it and on from the top, without what
/// is selected already. `whole` only takes whole words.
fn others<'a>(text: &'a str, sels: &'a [Sel], whole: bool) -> impl Iterator<Item = Range<usize>> + 'a {
    let active = sels[0].0.clone();
    let needle = &text[active.clone()];
    let find = move |from: usize, to: usize| text[from..to].match_indices(needle).map(move |(i, m)| from + i..from + i + m.len());
    find(active.end, text.len())
        .chain(find(0, active.start))
        .filter(move |r| !whole || !(text[..r.start].ends_with(is_word) || text[r.end..].starts_with(is_word)))
        // The editor merges selections that touch, so one right against another is left out.
        .filter(move |r| !sels.iter().any(|(s, _)| r.start <= s.end && s.start <= r.end))
}

pub fn next_occurrence(text: &str, sels: &[Sel], whole: bool) -> Option<Range<usize>> {
    if sels.first()?.0.is_empty() {
        return None;
    }
    others(text, sels, whole).next()
}

/// Every occurrence, the active selection still first.
pub fn all_occurrences(text: &str, active: Sel, whole: bool) -> Vec<Sel> {
    let mut out = vec![active];
    if out[0].0.is_empty() {
        return out;
    }
    let mut found: Vec<Range<usize>> = others(text, &out, whole).collect();
    found.sort_by_key(|r| r.start);
    for r in found {
        if !out[1..].last().is_some_and(|(s, _)| r.start <= s.end) {
            out.push((r, false));
        }
    }
    out
}

/// Which selection `next_occurrence` added last: the furthest one going down from the active one
/// and on from the top.
pub fn last_added(sels: &[Sel]) -> Option<usize> {
    let active = sels.first()?.0.start;
    (1..sels.len()).max_by_key(|&i| (sels[i].0.start < active, sels[i].0.start))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text with its selections marked: `|` a caret, `[..]` a selection. The first is active.
    fn parse(marked: &str) -> (String, Vec<Sel>) {
        let (mut text, mut sels, mut open) = (String::new(), Vec::new(), 0);
        for c in marked.chars() {
            match c {
                '|' => sels.push((text.len()..text.len(), false)),
                '[' => open = text.len(),
                ']' => sels.push((open..text.len(), false)),
                c => text.push(c),
            }
        }
        (text, sels)
    }

    fn show(text: &str, sels: &[Sel]) -> String {
        let mut marks: Vec<(usize, char)> = Vec::new();
        for (r, _) in sels {
            if r.is_empty() {
                marks.push((r.start, '|'));
            } else {
                marks.extend([(r.start, '['), (r.end, ']')]);
            }
        }
        marks.sort_by_key(|m| std::cmp::Reverse(m.0));
        let mut out = text.to_string();
        marks.into_iter().for_each(|(at, c)| out.insert(at, c));
        out
    }

    fn run(marked: &str, f: impl Fn(&str, &[Sel]) -> Option<Change>) -> String {
        let (mut text, sels) = parse(marked);
        let Some(c) = f(&text, &sels) else { return "none".into() };
        text.replace_range(c.range, &c.text);
        show(&text, &c.sels)
    }

    #[test]
    fn duplicates() {
        assert_eq!(run("a\nfo|o\nb", duplicate), "a\nfoo\nfo|o\nb");
        assert_eq!(run("a\nlast|", duplicate), "a\nlast\nlast|");
        assert_eq!(run("a\n|\nb", duplicate), "a\n\n|\nb");
        assert_eq!(run("x [foo] y", duplicate), "x foo[foo] y");
        assert_eq!(run("a|\nb\nc|", duplicate), "a\na|\nb\nc\nc|");
        assert_eq!(run("é|a|b\nc", duplicate), "éab\né|a|b\nc");
        // Undo puts the caret back where the edit went in.
        assert_eq!(duplicate("foo", &[(2..2, false)]).unwrap().range, 2..2);
    }

    #[test]
    fn deletes_lines() {
        assert_eq!(run("a\nfo|o\nbar", delete_lines), "a\nba|r");
        assert_eq!(run("abc\nde|f", delete_lines), "ab|c");
        assert_eq!(run("on|ly", delete_lines), "|");
        assert_eq!(run("a\n[b\nc\n]d\n", delete_lines), "a\n|d\n");
        assert_eq!(run("a|\nb\nc|\nd", delete_lines), "b|\nd|");
    }

    #[test]
    fn moves_lines() {
        let (up, down) = (|t: &str, s: &[Sel]| move_lines(t, s, true), |t: &str, s: &[Sel]| move_lines(t, s, false));
        assert_eq!(run("a\nb|b\nc", up), "b|b\na\nc");
        assert_eq!(run("a\nb|b\nc", down), "a\nc\nb|b");
        assert_eq!(run("a|\nb", up), "none");
        assert_eq!(run("a\nb|", down), "none");
        assert_eq!(run("a\n[b\nc]\nd\n", down), "a\nd\n[b\nc]\n");
        assert_eq!(run("a\n[b\nc\n]d", down), "a\nd\n[b\nc]");
        assert_eq!(run("a\nb|\nc\nd|", up), "b|\na\nd|\nc");
        assert_eq!(run("a|\nb\nc|\nd", down), "b\na|\nd\nc|");
    }

    #[test]
    fn comments() {
        let slashes = |t: &str, s: &[Sel]| toggle_comment(t, s, |_| Some(("//", "")));
        assert_eq!(run("  fo|o()", slashes), "  // fo|o()");
        assert_eq!(run("  // fo|o()", slashes), "  fo|o()");
        assert_eq!(run("  //fo|o()", slashes), "  fo|o()");
        assert_eq!(run("[  a\n\n    b]", slashes), "[  // a\n\n  //   b]");
        assert_eq!(run("[  // a\n\n  //   b]", slashes), "[  a\n\n    b]");
        // One line without a comment: all of them get one.
        assert_eq!(run("[// a\nb]", slashes), "// [// a\n// b]");
        assert_eq!(run("a\n|\nb", slashes), "none");
        let html = |t: &str, s: &[Sel]| toggle_comment(t, s, |_| Some(("<!--", "-->")));
        assert_eq!(run(" <p>|</p>", html), " <!-- <p>|</p> -->");
        assert_eq!(run(" <!-- <p>|</p> -->", html), " <p>|</p>");
        assert_eq!(run("<p>|", html), "<!-- <p>| -->");
        assert_eq!(run("<!-- <p> --|>", html), "<p>|");
        assert_eq!(run("a|", |t, s| toggle_comment(t, s, |_| None)), "none");
    }

    #[test]
    fn finds_occurrences() {
        let text = "foo food foo\nfoo";
        assert_eq!(next_occurrence(text, &[(0..3, false)], false), Some(4..7));
        assert_eq!(next_occurrence(text, &[(0..3, false)], true), Some(9..12));
        // On from the top after the last one, and nothing once all are selected.
        assert_eq!(next_occurrence(text, &[(9..12, false), (13..16, false)], true), Some(0..3));
        assert_eq!(next_occurrence(text, &[(9..12, false), (0..3, false), (13..16, false)], true), None);
        assert_eq!(next_occurrence(text, &[(1..1, false)], false), None);
        assert_eq!(all_occurrences(text, (9..12, true), true), vec![(9..12, true), (0..3, false), (13..16, false)]);
        assert_eq!(all_occurrences("aaaaa", (0..1, false), false), vec![(0..1, false), (2..3, false), (4..5, false)]);
        assert_eq!(last_added(&[(9..12, false), (0..3, false), (13..16, false)]), Some(1));
        assert_eq!(last_added(&[(9..12, false), (13..16, false), (20..23, false)]), Some(2));
        assert_eq!(last_added(&[(9..12, false)]), None);
        assert_eq!(word_at("a été_1 b", 4), Some(2..9));
        assert_eq!(word_at("foo bar", 3), Some(0..3));
        assert_eq!(word_at("a  b", 2), None);
    }
}
