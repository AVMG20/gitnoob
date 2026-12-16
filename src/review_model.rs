//! What the review page knows apart from drawing it: comments folded into threads, the look of a
//! check or a verdict, the one-line merge summary, quoting, relative times. Pure functions, so
//! they are cheap to test. OWNER: core agent.
use gitnoob_core::forge::{ReviewComment, ReviewStatus};
use std::collections::HashMap;

/// A root remark and everything said in answer to it.
#[derive(Clone, Debug)]
pub struct Thread {
    pub root: ReviewComment,
    pub replies: Vec<ReviewComment>,
}

impl Thread {
    pub fn len(&self) -> usize {
        1 + self.replies.len()
    }
}

/// Where a diff thread sits: path, side (`old`/`new`) and line.
pub type LineKey = (String, String, i64);

/// Comments folded: the conversation's threads in order, and the diff threads by line.
#[derive(Default, Clone, Debug)]
pub struct Folded {
    pub talk: Vec<Thread>,
    pub by_line: HashMap<LineKey, Vec<Thread>>,
}

impl Folded {
    pub fn diff_threads(&self) -> impl Iterator<Item = &Thread> {
        self.by_line.values().flatten()
    }
    pub fn open_threads(&self) -> usize {
        self.diff_threads().filter(|t| !t.root.resolved).count()
    }
    pub fn resolved_threads(&self) -> usize {
        self.diff_threads().filter(|t| t.root.resolved).count()
    }
    /// Remarks on one file (threads and their replies).
    pub fn count_for(&self, path: &str) -> usize {
        self.by_line.iter().filter(|(k, _)| k.0 == path).map(|(_, ts)| ts.iter().map(Thread::len).sum::<usize>()).sum()
    }
    /// Unresolved threads on one file.
    pub fn open_for(&self, path: &str) -> usize {
        self.by_line.iter().filter(|(k, _)| k.0 == path).map(|(_, ts)| ts.iter().filter(|t| !t.root.resolved).count()).sum()
    }
}

/// Folds the flat comment list the forge sends into threads. A reply to a reply joins the root
/// of its chain; conversation remarks and diff remarks without a line go to `talk`.
pub fn fold_threads(comments: &[ReviewComment]) -> Folded {
    let raw: HashMap<i64, &ReviewComment> = comments.iter().map(|c| (c.id, c)).collect();
    let mut folded = Folded::default();
    // Where each root ended up: (in talk, index) or (line key, index).
    let mut place: HashMap<i64, (Option<LineKey>, usize)> = HashMap::new();
    for c in comments.iter().filter(|c| c.reply_to.is_none()) {
        let thread = Thread { root: c.clone(), replies: Vec::new() };
        if c.kind == "issue" || c.line.is_none() || c.path.is_none() {
            place.insert(c.id, (None, folded.talk.len()));
            folded.talk.push(thread);
        } else {
            let key = (c.path.clone().unwrap_or_default(), c.side.clone().unwrap_or_else(|| "new".into()), c.line.unwrap_or(0));
            let list = folded.by_line.entry(key.clone()).or_default();
            place.insert(c.id, (Some(key), list.len()));
            list.push(thread);
        }
    }
    for c in comments.iter().filter(|c| c.reply_to.is_some()) {
        let mut parent = c.reply_to.unwrap_or(0);
        for _ in 0..100 {
            match raw.get(&parent).and_then(|p| p.reply_to) {
                Some(up) => parent = up,
                None => break,
            }
        }
        match place.get(&parent) {
            Some((None, ix)) => folded.talk[*ix].replies.push(c.clone()),
            Some((Some(key), ix)) => {
                if let Some(list) = folded.by_line.get_mut(key) {
                    list[*ix].replies.push(c.clone());
                }
            }
            None => {}
        }
    }
    folded
}

/// `> ` before every line, and a blank line after: a quotation to answer below.
pub fn quoted(body: &str) -> String {
    let lines: Vec<String> = body.trim().lines().map(|l| format!("> {l}")).collect();
    format!("{}\n\n", lines.join("\n"))
}

/// Adds a quotation of `body` to what is already typed, unless it is already there.
pub fn quoted_into(held: &str, body: &str) -> String {
    let quotation = quoted(body);
    if held.contains(quotation.trim()) {
        return held.to_string();
    }
    let before = held.trim();
    if before.is_empty() { quotation } else { format!("{before}\n\n{quotation}") }
}

/// How a state reads: good (green), bad (red), wait (yellow) or none (muted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Bad,
    Wait,
    None,
}

#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub icon: &'static str,
    pub tone: Tone,
    pub label: &'static str,
}

/// The look of one check's state, or of all of them together.
pub fn check_look(state: &str) -> Look {
    match state {
        "success" => Look { icon: "icons/check.svg", tone: Tone::Good, label: "passed" },
        "failure" => Look { icon: "icons/x.svg", tone: Tone::Bad, label: "failed" },
        "pending" => Look { icon: "icons/circle-dashed.svg", tone: Tone::Wait, label: "running" },
        "cancelled" => Look { icon: "icons/ban.svg", tone: Tone::None, label: "cancelled" },
        "skipped" => Look { icon: "icons/circle-minus.svg", tone: Tone::None, label: "skipped" },
        _ => Look { icon: "icons/circle-dashed.svg", tone: Tone::None, label: "nothing ran" },
    }
}

/// The look of a reviewer's verdict.
pub fn verdict_look(state: &str) -> Look {
    match state {
        "approved" => Look { icon: "icons/check.svg", tone: Tone::Good, label: "approved" },
        "changes_requested" => Look { icon: "icons/x.svg", tone: Tone::Bad, label: "requested changes" },
        "dismissed" => Look { icon: "icons/circle-minus.svg", tone: Tone::None, label: "dismissed" },
        _ => Look { icon: "icons/message-square.svg", tone: Tone::None, label: "commented" },
    }
}

/// One line on whether the review can land, and why not.
pub fn merge_summary(status: Option<&ReviewStatus>, state: &str, draft: bool) -> (Tone, String, String) {
    let s = |t: Tone, a: &str, b: &str| (t, a.to_string(), b.to_string());
    if state == "merged" {
        return s(Tone::Good, "Merged", "This review has landed.");
    }
    if state == "closed" {
        return s(Tone::None, "Closed", "Closed without merging.");
    }
    if draft {
        return s(Tone::Wait, "Still a draft", "Mark it ready when it is meant to be read.");
    }
    let Some(status) = status else {
        return s(Tone::None, "Merge when you are ready", "The forge has not said how this one stands.");
    };
    if status.conflicts {
        return s(Tone::Bad, "Conflicts with the target branch", "Pull the target into the branch and settle them first.");
    }
    if status.checks_state == "failure" {
        return s(Tone::Bad, "Checks failed", "Something that ran here did not pass.");
    }
    if status.checks_state == "pending" {
        return s(Tone::Wait, "Checks are still running", "It can still be merged.");
    }
    if status.approvals_required > status.approvals {
        let left = status.approvals_required - status.approvals;
        return (
            Tone::Wait,
            format!("{left} more approval{} needed", if left == 1 { "" } else { "s" }),
            format!("{} of {} given.", status.approvals, status.approvals_required),
        );
    }
    if status.mergeable == Some(false) {
        let detail = status.merge_status.as_ref().map(|m| format!("It says: {}.", m.replace('_', " "))).unwrap_or_default();
        return (Tone::Bad, "The forge will not merge this yet".into(), detail);
    }
    s(Tone::Good, "Ready to merge", "Nothing is standing in the way.")
}

/// Seconds since the Unix epoch of an RFC 3339 / ISO 8601 time (`2026-08-25T09:14:02Z`,
/// `2026-08-25T09:14:02.000+02:00`). `None` when it does not parse.
pub fn parse_time(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, s) = (num(11..13)?, num(14..16)?, num(17..19)?);
    // Days from civil (Howard Hinnant).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut secs = days * 86400 + h * 3600 + mi * 60 + s;
    // Offset after optional fraction.
    let mut rest = &text[19..];
    if let Some(stripped) = rest.strip_prefix('.') {
        rest = stripped.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    if let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-') {
        let oh = rest.get(1..3)?.parse::<i64>().ok()?;
        let om = rest.get(4..6).and_then(|m| m.parse::<i64>().ok()).unwrap_or(0);
        let off = oh * 3600 + om * 60;
        secs -= if sign == '+' { off } else { -off };
    }
    Some(secs)
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// "just now", "5 min ago", "3 h ago", "2 days ago", "4 weeks ago", else the date.
pub fn when(text: &str) -> String {
    let Some(t) = parse_time(text) else { return text.chars().take(10).collect() };
    ago(now_secs() - t, text)
}

/// Like `when`, for seconds since the epoch.
pub fn when_secs(at: i64) -> String {
    let diff = now_secs() - at;
    if diff >= 60 * 86400 {
        let months = diff / (30 * 86400);
        return if months >= 24 { format!("{} years ago", months / 12) } else { format!("{months} months ago") };
    }
    ago(diff, "")
}

fn ago(diff: i64, text: &str) -> String {
    match diff {
        d if d < 60 => "just now".into(),
        d if d < 3600 => format!("{} min ago", d / 60),
        d if d < 86400 => format!("{} h ago", d / 3600),
        d if d < 2 * 86400 => "yesterday".into(),
        d if d < 14 * 86400 => format!("{} days ago", d / 86400),
        d if d < 60 * 86400 => format!("{} weeks ago", d / (7 * 86400)),
        _ => text.chars().take(10).collect(),
    }
}

/// Two initials for an avatar placeholder: "Arno V" → "AV", "octocat" → "OC".
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '.' || c == '-' || c == '_').filter(|w| !w.is_empty()).collect();
    let mut out: String = match words.as_slice() {
        [] => "?".into(),
        [one] => one.chars().take(2).collect(),
        [first, .., last] => first.chars().take(1).chain(last.chars().take(1)).collect(),
    };
    out = out.to_uppercase();
    out
}

/// A stable hue for a name, for avatar placeholders (0..1).
pub fn hue(name: &str) -> f32 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    (h % 360) as f32 / 360.
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitnoob_core::forge::Person;

    fn comment(id: i64, kind: &str, path: Option<&str>, line: Option<i64>, reply_to: Option<i64>) -> ReviewComment {
        ReviewComment {
            id,
            author: Person { login: "me".into(), name: "Me".into(), avatar: None },
            body: format!("c{id}"),
            created_at: String::new(),
            updated_at: String::new(),
            kind: kind.into(),
            path: path.map(Into::into),
            line,
            side: Some("new".into()),
            reply_to,
            thread: String::new(),
            resolvable: true,
            resolved: false,
            outdated: false,
        }
    }

    #[test]
    fn replies_join_the_root_of_their_chain() {
        let folded = fold_threads(&[
            comment(1, "issue", None, None, None),
            comment(2, "diff", Some("a.rs"), Some(3), None),
            comment(3, "diff", Some("a.rs"), Some(3), Some(2)),
            comment(4, "diff", Some("a.rs"), Some(3), Some(3)),
            comment(5, "issue", None, None, Some(1)),
        ]);
        assert_eq!(folded.talk.len(), 1);
        assert_eq!(folded.talk[0].replies.len(), 1);
        let line = &folded.by_line[&("a.rs".to_string(), "new".to_string(), 3)];
        assert_eq!(line.len(), 1);
        assert_eq!(line[0].replies.iter().map(|c| c.id).collect::<Vec<_>>(), vec![3, 4]);
        assert_eq!(folded.count_for("a.rs"), 3);
        assert_eq!(folded.open_threads(), 1);
    }

    #[test]
    fn quoting_adds_once() {
        let q = quoted_into("", "hello\nworld");
        assert_eq!(q, "> hello\n> world\n\n");
        assert_eq!(quoted_into(&q, "hello\nworld"), q);
    }

    #[test]
    fn times_parse_with_offsets() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("1970-01-01T02:00:00+02:00"), Some(0));
        assert_eq!(parse_time("2000-03-01T00:00:00.123Z"), Some(951868800));
        assert_eq!(ago(30, ""), "just now");
        assert_eq!(ago(7200, ""), "2 h ago");
    }

    #[test]
    fn initials_from_names() {
        assert_eq!(initials("Arno Visser"), "AV");
        assert_eq!(initials("octocat"), "OC");
    }
}
