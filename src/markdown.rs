//! Markdown for review descriptions and comments, on gpui-component's `TextView`.
//!
//! What the forges send is GitHub-flavoured markdown with bits of HTML in it. Like the Vue app
//! (`useMd.ts`): raw HTML is not rendered; HTML comments (PR templates are full of them) are
//! dropped outside code fences, `<br>` becomes a line break, `<details>`/`<summary>` tags are
//! removed keeping their text, and a single newline is a line break, as on GitHub comments.
//! OWNER: core agent.
use crate::theme::u;
use gpui::*;
use gpui_component::text::TextView;

/// A selectable markdown block. `id` must be unique among siblings (a comment id).
pub fn markdown(id: impl Into<ElementId>, source: &str) -> TextView {
    TextView::markdown(id, prepare(source)).selectable(true).text_size(u(14.))
}

/// The forge's markdown made safe and GitHub-like for `TextView`.
pub fn prepare(source: &str) -> String {
    let source = drop_comments(&source.replace("\r\n", "\n"));
    let mut out = String::with_capacity(source.len());
    let mut in_fence = false;
    let mut prev_text = false;
    for raw in source.split('\n') {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(raw);
            out.push('\n');
            prev_text = false;
            continue;
        }
        if in_fence {
            out.push_str(raw);
            out.push('\n');
            continue;
        }
        let line = strip_tags(raw);
        // A single newline inside a paragraph is a break, as GitHub draws comments.
        let is_text = !line.trim().is_empty();
        if prev_text && is_text && !starts_block(&line) {
            out.pop();
            out.push_str("  \n");
        }
        out.push_str(&line);
        out.push('\n');
        prev_text = is_text && !line.trim_start().starts_with('|');
    }
    out.trim_end().to_string()
}

/// Removes `<!-- … -->` outside code fences. One that is never closed ends at its line.
fn drop_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut in_fence = false;
    let mut rest = source;
    while !rest.is_empty() {
        let line_end = rest.find('\n').map(|i| i + 1).unwrap_or(rest.len());
        let line = &rest[..line_end];
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
        }
        if in_fence {
            out.push_str(line);
            rest = &rest[line_end..];
            continue;
        }
        match line.find("<!--") {
            None => {
                out.push_str(line);
                rest = &rest[line_end..];
            }
            Some(at) => {
                out.push_str(&line[..at]);
                let after = &rest[at + 4..];
                match after.find("-->") {
                    Some(close) => rest = &after[close + 3..],
                    None => {
                        out.push('\n');
                        rest = &rest[line_end..];
                    }
                }
            }
        }
    }
    out
}

/// Lines that start their own block, where a hard break before them would be wrong.
fn starts_block(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('#')
        || t.starts_with("- ")
        || t.starts_with("* ")
        || t.starts_with("+ ")
        || t.starts_with('>')
        || t.starts_with('|')
        || t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains(". ")
}

fn strip_tags(line: &str) -> String {
    let mut s = line.to_string();
    for tag in ["<br>", "<br/>", "<br />", "<BR>"] {
        s = s.replace(tag, "  \n");
    }
    for tag in ["<details>", "</details>", "<summary>", "</summary>", "<p>", "</p>"] {
        s = s.replace(tag, "");
    }
    // `<details open>` and friends.
    while let Some(start) = s.find("<details ") {
        match s[start..].find('>') {
            Some(end) => s.replace_range(start..start + end + 1, ""),
            None => break,
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::prepare;

    #[test]
    fn comments_go_and_code_stays() {
        let src = "Hello <!-- hidden -->world\n<!--\nmulti\n-->\n```\n<!-- kept -->\n```";
        let out = prepare(src);
        assert!(out.starts_with("Hello world"));
        assert!(!out.contains("hidden"));
        assert!(out.contains("<!-- kept -->"));
    }

    #[test]
    fn single_newlines_break() {
        assert_eq!(prepare("one\ntwo"), "one  \ntwo");
        assert_eq!(prepare("one\n- item"), "one\n- item");
        assert_eq!(prepare("<details><summary>More</summary>x</details>"), "Morex");
    }
}
