//! Small fuzzy matcher + highlighted label for the shell (sidebar filter, palette actions).
//! OWNER: shell agent.
use gpui::{FontWeight, HighlightStyle, Hsla, SharedString, StyledText};

/// Case-insensitive subsequence match. Returns a score (higher is better) and the byte offsets
/// of the matched characters in `text`. Whitespace in the query is ignored. Empty query: Some((0, [])).
pub fn score(query: &str, text: &str) -> Option<(i64, Vec<usize>)> {
    let q: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).flat_map(|c| c.to_lowercase()).collect();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let lower = text.to_lowercase();
    // Prefer a contiguous substring hit.
    let joined: String = q.iter().collect();
    if lower.len() == text.len()
        && let Some(start) = lower.find(&joined)
    {
        let positions: Vec<usize> = text[start..].char_indices().take(q.len()).map(|(i, _)| start + i).collect();
        let word_start = start == 0 || !text[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric());
        let score = 1000 + if start == 0 { 300 } else if word_start { 150 } else { 0 } - text.len() as i64;
        return Some((score, positions));
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut positions = Vec::with_capacity(q.len());
    let mut qi = 0;
    let mut score = 0i64;
    let mut prev: Option<usize> = None;
    for (ci, &(bi, c)) in chars.iter().enumerate() {
        if qi >= q.len() {
            break;
        }
        if c.to_lowercase().eq(std::iter::once(q[qi])) {
            score += 10;
            if prev == Some(ci.wrapping_sub(1)) {
                score += 15;
            }
            if ci == 0 || !chars[ci - 1].1.is_alphanumeric() || (c.is_uppercase() && chars[ci - 1].1.is_lowercase()) {
                score += 20;
            }
            positions.push(bi);
            prev = Some(ci);
            qi += 1;
        }
    }
    (qi == q.len()).then(|| (score - text.len() as i64, positions))
}

/// Predictable filter match (sidebar): every whitespace-separated term must occur as a
/// case-insensitive substring. Positions cover the matched terms.
pub fn contains(query: &str, text: &str) -> Option<(i64, Vec<usize>)> {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return score(query, text);
    }
    let mut positions = Vec::new();
    let mut best = 0i64;
    for term in query.split_whitespace() {
        let t = term.to_lowercase();
        let start = lower.find(&t)?;
        if start == 0 {
            best += 100;
        }
        positions.extend(text[start..].char_indices().take(t.chars().count()).map(|(i, _)| start + i));
    }
    positions.sort_unstable();
    positions.dedup();
    Some((best - text.len() as i64, positions))
}

/// A label with the matched characters highlighted.
pub fn highlighted(text: impl Into<SharedString>, positions: &[usize], color: Hsla) -> StyledText {
    let text: SharedString = text.into();
    if positions.is_empty() {
        return StyledText::new(text);
    }
    let style = HighlightStyle { color: Some(color), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
    let mut ranges: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    for &p in positions {
        let Some(c) = text.get(p..).and_then(|s| s.chars().next()) else { continue };
        let r = p..p + c.len_utf8();
        match ranges.last_mut() {
            Some((last, _)) if last.end == r.start => last.end = r.end,
            _ => ranges.push((r, style)),
        }
    }
    StyledText::new(text).with_highlights(ranges)
}

#[cfg(test)]
mod tests {
    use super::score;

    #[test]
    fn matches() {
        assert!(score("ord", "sales_order").is_some());
        assert!(score("so", "sales_order").is_some());
        assert!(score("xyz", "sales_order").is_none());
        let (_, p) = score("ord", "sales_order").unwrap();
        assert_eq!(p, vec![6, 7, 8]);
        assert!(score("order", "order").unwrap().0 > score("order", "sales_order").unwrap().0);
    }
}
