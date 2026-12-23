//! Changed-file rows shared by the working changes panel and commit details: path or tree view,
//! status icon, "moved from", +/− counts, a hover action. OWNER: work agent.
use crate::diff_style::{icon, status_look, work};
use crate::theme::{u, ui};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::h_flex;
use std::collections::BTreeMap;

/// The height of a file or folder row.
pub const ROW: Rems = u(30.);

/// Path or tree, shared by every changed-file list for the session.
static TREE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn tree_mode() -> bool {
    TREE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_tree_mode(on: bool) {
    TREE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Flips path / tree for every list and remembers it across restarts.
pub fn toggle_tree_mode(cx: &mut gpui::App) {
    let on = !tree_mode();
    set_tree_mode(on);
    crate::shell_store::update(cx, |s| s.changes_tree = on);
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: String,
    pub from: Option<String>,
    pub kind: String,
    pub additions: usize,
    pub deletions: usize,
}

/// A row to draw: a folder (tree mode) or a file.
#[derive(Clone, Debug)]
pub enum Row {
    Folder { path: String, name: String, depth: usize, files: usize, collapsed: bool },
    File { entry: usize, depth: usize },
}

/// Rows for `entries` in path or tree mode; `collapsed` holds folder paths.
pub fn rows(entries: &[Entry], tree: bool, collapsed: &std::collections::HashSet<String>) -> Vec<Row> {
    if !tree {
        return (0..entries.len()).map(|i| Row::File { entry: i, depth: 0 }).collect();
    }
    #[derive(Default)]
    struct Node {
        dirs: BTreeMap<String, Node>,
        files: Vec<usize>,
    }
    let mut root = Node::default();
    for (i, e) in entries.iter().enumerate() {
        let mut node = &mut root;
        let parts: Vec<&str> = e.path.split('/').collect();
        for dir in &parts[..parts.len().saturating_sub(1)] {
            node = node.dirs.entry(dir.to_string()).or_default();
        }
        node.files.push(i);
    }
    fn count(n: &Node) -> usize {
        n.files.len() + n.dirs.values().map(count).sum::<usize>()
    }
    fn walk(n: &Node, prefix: &str, depth: usize, collapsed: &std::collections::HashSet<String>, out: &mut Vec<Row>) {
        for (name, child) in &n.dirs {
            // Fold single-child folder chains into one row ("src/app").
            let mut name = name.clone();
            let mut child = child;
            while child.files.is_empty() && child.dirs.len() == 1 {
                let (n2, c2) = child.dirs.iter().next().unwrap();
                name = format!("{name}/{n2}");
                child = c2;
            }
            let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let is_collapsed = collapsed.contains(&path);
            out.push(Row::Folder { path: path.clone(), name, depth, files: count(child), collapsed: is_collapsed });
            if !is_collapsed {
                walk(child, &path, depth + 1, collapsed, out);
            }
        }
        for &f in &n.files {
            out.push(Row::File { entry: f, depth });
        }
    }
    let mut out = Vec::new();
    walk(&root, "", 0, collapsed, &mut out);
    out
}

/// The working tree's changed files as the changes panel lists them, `(path, staged)`: Unstaged
/// first, then Staged, each in its own row order (folders before files in tree mode, folded
/// folders included). Conflicted files are left out: they open the resolver, not a diff.
pub fn walk_order(s: &gitnoob_core::refs::WorkingStatus) -> Vec<(String, bool)> {
    let tree = tree_mode();
    let none = std::collections::HashSet::new();
    let mut order = Vec::new();
    for (list, staged) in [(&s.unstaged, false), (&s.staged, true)] {
        let paths: Vec<&str> = list.iter().map(|e| e.path.as_str()).filter(|p| staged || !s.conflicted.iter().any(|c| c == p)).collect();
        let entries: Vec<Entry> = paths.iter().map(|p| Entry { path: p.to_string(), from: None, kind: String::new(), additions: 0, deletions: 0 }).collect();
        for row in rows(&entries, tree, &none) {
            if let Row::File { entry, .. } = row {
                order.push((entries[entry].path.clone(), staged));
            }
        }
    }
    order
}

/// "moved from src/old" (the folder only when the name is the same).
pub fn moved_from(path: &str, from: &str) -> String {
    let (pd, pn) = path.rsplit_once('/').unwrap_or(("", path));
    let (fd, fname) = from.rsplit_once('/').unwrap_or(("", from));
    if pn == fname {
        if fd.is_empty() { "moved from the top of the repository".into() } else { format!("moved from {fd}") }
    } else if pd == fd {
        format!("renamed from {fname}")
    } else {
        format!("moved from {from}")
    }
}

/// The inside of a file row (icon, name, folder or "moved from", counts). The caller adds the
/// id, clicks and the hover action.
pub fn file_row_content(e: &Entry, depth: usize, tree: bool, conflicted: bool, selected: bool, cx: &App) -> Div {
    let c = ui(cx);
    let w = work(cx);
    let (color, ic, _) = if conflicted { status_look("conflicted", cx) } else { status_look(&e.kind, cx) };
    let (folder, name) = match e.path.rsplit_once('/') {
        Some((f, n)) => (f.to_string(), n.to_string()),
        None => (String::new(), e.path.clone()),
    };
    let detail = match &e.from {
        Some(from) => crate::avatar::mid_truncate(&moved_from(&e.path, from), 12).text_color(w.renamed.opacity(0.85)),
        // The folder ellipsizes at its end and gives way before the name: a fixed tail kept
        // overflowing into the counts in a narrow panel.
        None if !tree && !folder.is_empty() => div().truncate().text_color(c.placeholder).child(folder.clone()),
        None => div(),
    };
    h_flex()
        .w_full()
        .h(ROW)
        .pl(u(10. + depth as f32 * 14.))
        .pr(u(8.))
        .gap(u(7.))
        .text_size(u(13.))
        .when(selected, |d| d.bg(c.selected))
        .child(icon(ic).size(u(13.)).flex_none().text_color(color))
        .child(div().min_w(u(48.)).flex_shrink(1.).truncate().text_color(if conflicted { w.warning } else { c.text }).when(e.kind == "deleted", |d| d.line_through()).child(name))
        .child(div().flex_1().flex_basis(px(0.)).min_w_0().overflow_hidden().text_size(u(12.)).child(detail))
        .child(
            h_flex()
                .flex_none()
                .gap(u(5.))
                .text_size(u(11.5))
                .group_hover("file-row", |s| s.invisible())
                .when(e.additions > 0, |d| d.child(div().text_color(w.added).child(format!("+{}", e.additions))))
                .when(e.deletions > 0, |d| d.child(div().text_color(w.removed).child(format!("−{}", e.deletions)))),
        )
}

/// A folder row, as high as a file row: the lists draw only the rows in view and count on it.
pub fn folder_row_content(name: &str, depth: usize, files: usize, collapsed: bool, cx: &App) -> Div {
    let c = ui(cx);
    h_flex()
        .w_full()
        .h(ROW)
        .pl(u(8. + depth as f32 * 14.))
        .pr(u(8.))
        .gap(u(6.))
        .text_size(u(13.))
        .text_color(c.muted)
        .child(icon(if collapsed { "chevron-right" } else { "chevron-down" }).size(u(12.)).flex_none())
        .child(icon(if collapsed { "folder" } else { "folder-open" }).size(u(13.)).flex_none())
        .child(div().flex_1().min_w_0().truncate().child(name.to_string()))
        .when(collapsed, |d| d.child(div().text_size(u(11.5)).text_color(c.placeholder).child(files.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn e(p: &str) -> Entry {
        Entry { path: p.into(), from: None, kind: "modified".into(), additions: 0, deletions: 0 }
    }
    #[::core::prelude::v1::test]
    fn tree_folds_chains() {
        let entries = vec![e("src/app/a.rs"), e("src/app/b.rs"), e("README.md")];
        let rows = rows(&entries, true, &Default::default());
        assert!(matches!(&rows[0], Row::Folder { name, .. } if name == "src/app"));
        assert_eq!(rows.len(), 4);
    }
    #[::core::prelude::v1::test]
    fn arrows_walk_the_panel_in_its_own_order() {
        use gitnoob_core::refs::{StatusEntry, WorkingStatus};
        let entry = |p: &str| StatusEntry { path: p.into(), from: None, kind: "modified".into(), additions: 0, deletions: 0 };
        let status = WorkingStatus {
            unstaged: vec![entry("README.md"), entry("app/b.php"), entry("app/Models/a.php"), entry("clash.php")],
            staged: vec![entry("z.php")],
            conflicted: vec!["clash.php".into()],
        };
        let paths = |order: Vec<(String, bool)>| order.into_iter().map(|(p, st)| format!("{}{p}", if st { "+" } else { "" })).collect::<Vec<_>>();
        // Tree mode lists folders before files, the way the panel draws them; a conflicted file
        // opens the resolver, so it is not walked to.
        set_tree_mode(true);
        assert_eq!(paths(walk_order(&status)), ["app/Models/a.php", "app/b.php", "README.md", "+z.php"]);
        set_tree_mode(false);
        assert_eq!(paths(walk_order(&status)), ["README.md", "app/b.php", "app/Models/a.php", "+z.php"]);
    }
    #[::core::prelude::v1::test]
    fn moved() {
        assert_eq!(moved_from("b/x.rs", "a/x.rs"), "moved from a");
        assert_eq!(moved_from("x.rs", "a/x.rs"), "moved from a");
        assert_eq!(moved_from("a/y.rs", "a/x.rs"), "renamed from x.rs");
    }
}
