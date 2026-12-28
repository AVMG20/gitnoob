//! ⌘K: a small finder for settings, repositories, the open repository's branches and a handful
//! of actions (shown by
//! `picker::Picker` in `PickerMode::Find`), and the matcher the settings search shares with it.
//! The ranking is a pure function so it can be tested without a window.
use crate::shell_fuzzy;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Setting,
    Repo,
    /// A branch of the open repository (checked out on ↵).
    Branch,
    Action,
}

/// Something ⌘K can find. `extra` is searched too but not shown highlighted: keywords and the
/// section for a setting, the path for a repository.
pub struct Candidate<'a> {
    pub kind: Kind,
    pub label: &'a str,
    pub extra: &'a str,
}

/// An action ⌘K offers. `shortcut` is an id from `shortcuts::SHORTCUTS` (its keys are shown).
pub struct FindAction {
    pub id: &'static str,
    pub label: &'static str,
    pub keywords: &'static str,
    pub icon: &'static str,
    pub shortcut: &'static str,
    /// Only offered with a repository open.
    pub repo: bool,
}

/// Kept short on purpose: settings and repositories are what ⌘K is for, every other action is
/// in the menu bar.
pub const ACTIONS: &[FindAction] = &[
    FindAction { id: "settings", label: "Open settings", keywords: "preferences options configure", icon: "settings", shortcut: "repo.settings", repo: false },
    FindAction { id: "theme", label: "Toggle theme", keywords: "dark light mode appearance", icon: "sun", shortcut: "", repo: false },
    FindAction { id: "fetch", label: "Fetch", keywords: "remote download", icon: "cloud-download", shortcut: "repo.fetch", repo: true },
    FindAction { id: "pull", label: "Pull", keywords: "remote update download", icon: "arrow-down", shortcut: "repo.pull", repo: true },
    FindAction { id: "push", label: "Push", keywords: "remote upload", icon: "arrow-up", shortcut: "repo.push", repo: true },
    FindAction { id: "branch", label: "New branch…", keywords: "create branch", icon: "git-branch-plus", shortcut: "branch.create", repo: true },
    FindAction { id: "checkout", label: "Check out a branch…", keywords: "switch branch", icon: "git-branch", shortcut: "", repo: true },
    FindAction { id: "stash", label: "Stash everything", keywords: "save changes shelve", icon: "archive", shortcut: "stash.push", repo: true },
    FindAction { id: "search", label: "Search in files…", keywords: "grep find text", icon: "text-search", shortcut: "search.text", repo: true },
    FindAction { id: "file", label: "Find a file…", keywords: "open file name", icon: "file-search", shortcut: "search.files", repo: true },
    FindAction { id: "scratch", label: "New scratch file…", keywords: "note snippet json temporary", icon: "file-pen", shortcut: "scratch.new", repo: true },
    FindAction { id: "open", label: "Open a repository…", keywords: "folder project", icon: "folder-open", shortcut: "project.open", repo: false },
    FindAction { id: "clone", label: "Clone a repository…", keywords: "download project", icon: "download", shortcut: "", repo: false },
    FindAction { id: "log", label: "Git activity", keywords: "log commands history ran", icon: "terminal", shortcut: "repo.log", repo: false },
];

/// A ranked hit: the candidate's index, and the matched byte offsets in its label.
#[derive(Debug)]
pub struct Hit {
    pub ix: usize,
    pub positions: Vec<usize>,
    score: i64,
}

/// How well `query` matches `label` (shown) and `extra` (searched only), or `None`.
/// Every whitespace-separated term must occur in one of them. In order of strength: the label
/// starts with the query; every term starts a word of the label; every term is in the label;
/// some terms only in `extra`. `positions` are byte offsets in `label`.
pub fn text_match(query: &str, label: &str, extra: &str) -> Option<(i64, Vec<usize>)> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() {
        return Some((0, Vec::new()));
    }
    let lower = label.to_lowercase();
    // Lowercasing changed byte lengths (rare): no positions rather than wrong ones.
    let same_len = lower.len() == label.len();
    let extra = extra.to_lowercase();
    let mut positions = Vec::new();
    let (mut in_label, mut at_word, mut in_extra_word) = (0, 0, 0);
    for t in &terms {
        if let Some(start) = word_find(&lower, t) {
            in_label += 1;
            at_word += 1;
            if same_len {
                positions.extend((start..start + t.len()).filter(|i| label.is_char_boundary(*i)));
            }
        } else if let Some(start) = lower.find(t.as_str()) {
            in_label += 1;
            if same_len {
                positions.extend((start..start + t.len()).filter(|i| label.is_char_boundary(*i)));
            }
        } else if word_find(&extra, t).is_some() {
            in_extra_word += 1;
        } else if !extra.contains(t.as_str()) {
            return None;
        }
    }
    positions.sort_unstable();
    positions.dedup();
    let n = terms.len() as i64;
    let score = if lower.starts_with(&terms.join(" ")) {
        400
    } else if at_word == n {
        300
    } else if in_label == n {
        200
    } else {
        100 + 60 * in_label / n + 30 * in_extra_word / n
    };
    Some((score, positions))
}

/// The first place `needle` starts a word of `hay` (after a non-alphanumeric character).
fn word_find(hay: &str, needle: &str) -> Option<usize> {
    hay.match_indices(needle).map(|(i, _)| i).find(|&i| i == 0 || !hay[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric()))
}

/// Ranks `cands` for `query`, best first. With an empty query only repositories are listed, in
/// their order (open tabs, then recents). Settings outrank repositories and actions on an equal
/// match, except that a repository whose name starts with the query comes first: "pro" opens
/// proforto.
pub fn rank(query: &str, cands: &[Candidate]) -> Vec<Hit> {
    let q = query.trim();
    let mut hits: Vec<Hit> = Vec::new();
    for (ix, c) in cands.iter().enumerate() {
        if q.is_empty() {
            if c.kind == Kind::Repo {
                hits.push(Hit { ix, positions: Vec::new(), score: 0 });
            }
            continue;
        }
        let found = text_match(q, c.label, c.extra).or_else(|| {
            // Repository and branch names are fuzzy too ("pfto"), as in ⌘P.
            matches!(c.kind, Kind::Repo | Kind::Branch).then(|| shell_fuzzy::score(q, c.label)).flatten().map(|(_, p)| (90, p))
        });
        let Some((mut score, positions)) = found else { continue };
        score += match c.kind {
            Kind::Setting => 30,
            Kind::Repo if score >= 400 => 90,
            Kind::Repo => 20,
            // Below a repository with the same prefix, above settings that merely start with it.
            Kind::Branch if score >= 400 => 80,
            Kind::Branch => 15,
            Kind::Action => 10,
        };
        hits.push(Hit { ix, positions, score });
    }
    if q.is_empty() {
        return hits;
    }
    // Stable: equal scores keep the shorter label first, then the given order.
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(cands[a.ix].label.len().cmp(&cands[b.ix].label.len())));
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_view::{SETTINGS, section_name};

    /// The settings registry plus a few repositories, branches and the actions, as ⌘K sees them.
    fn ids(query: &str) -> Vec<String> {
        let repos = [("proforto", "/work/proforto"), ("profolux", "/work/profolux"), ("gitnoob", "/tools/gitnoob")];
        let branches = ["feature/1271-change-delivery-address", "fix/theme-toggle", "origin/release"];
        let extras: Vec<String> = SETTINGS.iter().map(|s| format!("{} {} {}", section_name(s.section), s.group, s.keywords)).collect();
        let mut cands = Vec::new();
        let mut names = Vec::new();
        for (s, extra) in SETTINGS.iter().zip(&extras) {
            cands.push(Candidate { kind: Kind::Setting, label: s.label, extra });
            names.push(format!("setting:{}", s.id));
        }
        for (name, path) in repos {
            cands.push(Candidate { kind: Kind::Repo, label: name, extra: path });
            names.push(format!("repo:{name}"));
        }
        for b in branches {
            cands.push(Candidate { kind: Kind::Branch, label: b, extra: "" });
            names.push(format!("branch:{b}"));
        }
        for a in ACTIONS {
            cands.push(Candidate { kind: Kind::Action, label: a.label, extra: a.keywords });
            names.push(format!("action:{}", a.id));
        }
        rank(query, &cands).into_iter().map(|h| names[h.ix].clone()).collect()
    }

    #[test]
    fn repository_prefix_wins() {
        let r = ids("pro");
        assert_eq!(r[0], "repo:proforto", "{r:?}");
        assert_eq!(r[1], "repo:profolux", "{r:?}");
        // The settings that start with "pro" are still there, right after.
        assert!(r.contains(&"setting:ai.provider".to_string()), "{r:?}");
        assert!(ids("pfto").first().is_some_and(|s| s == "repo:proforto"));
    }

    #[test]
    fn settings_by_label_and_keyword() {
        assert_eq!(ids("rerere")[0], "setting:rerere");
        assert_eq!(ids("theme")[0], "setting:theme");
        assert!(ids("theme").contains(&"action:theme".to_string()));
        assert_eq!(ids("font")[0], "setting:code_font");
        // "dark" is only a keyword of the theme setting and the theme action.
        assert_eq!(ids("dark")[0], "setting:theme");
        let tabs = ids("tabs");
        assert!(tabs.contains(&"setting:indent_style".to_string()) && tabs.contains(&"setting:tab_width".to_string()), "{tabs:?}");
        assert!(ids("openrouter").contains(&"setting:ai.key".to_string()));
        assert!(ids("gpg").contains(&"setting:profile.sign_commits".to_string()));
    }

    #[test]
    fn branches() {
        assert_eq!(ids("delivery")[0], "branch:feature/1271-change-delivery-address");
        assert_eq!(ids("1271")[0], "branch:feature/1271-change-delivery-address");
        assert_eq!(ids("release")[0], "branch:origin/release");
        // Fuzzy, as in the branch picker.
        assert_eq!(ids("fdeliv")[0], "branch:feature/1271-change-delivery-address");
        // A repository with the prefix still wins, and settings still win on "theme".
        assert_eq!(ids("pro")[0], "repo:proforto");
        assert_eq!(ids("theme")[0], "setting:theme");
    }

    #[test]
    fn worktree_tab_setting() {
        assert_eq!(ids("worktree tab")[0], "setting:wt_tab");
        assert_eq!(ids("swap")[0], "setting:wt_tab");
    }

    #[test]
    fn empty_query_lists_repositories() {
        assert_eq!(ids(""), vec!["repo:proforto", "repo:profolux", "repo:gitnoob"]);
        assert!(ids("zzqx").is_empty());
    }

    #[test]
    fn positions_cover_the_terms() {
        let (score, p) = text_match("font size", "Code font size", "").unwrap();
        assert_eq!(score, 300);
        assert_eq!(p, vec![5, 6, 7, 8, 10, 11, 12, 13]);
        assert_eq!(text_match("dark", "Theme", "appearance dark light").map(|m| m.0), Some(130));
        assert!(text_match("dark", "Theme", "appearance").is_none());
    }
}
