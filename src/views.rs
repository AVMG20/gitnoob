//! Contract between the window shell, the center pane and the content views.
//! SHARED CONTRACT (see DESIGN.md): additions are fine; don't change or remove variants.
use gpui::SharedString;

/// Something the center pane can show as a tab. The center (work agent) owns the tab strip and
/// decides how each item is shown; `Project::open` is how anyone asks for one.
#[derive(Clone, Debug, PartialEq)]
pub enum CenterItem {
    /// The commit graph (always the first tab, cannot be closed).
    Graph,
    /// A working-tree file: `diff` true opens it in Diff mode (`staged` picks the staged side),
    /// false in File mode (the editor). `line` scrolls there (1-based). `keep` false = preview tab.
    WorkFile { path: String, diff: bool, staged: bool, line: Option<u32>, keep: bool },
    /// A file as of a commit (read-only), diffed against the commit's parent when `diff`.
    CommitFile { oid: String, path: String, diff: bool, keep: bool },
    /// The conflict resolver for one conflicted file (core agent's ConflictView).
    Conflict { path: String },
    /// A pull / merge request (core agent's ReviewView). `number` 0 = the review of the branch.
    Review { number: u64 },
    /// Interactive rebase planner onto `onto` (core agent's RebaseView).
    Rebase { onto: String },
    /// A jump to a working-tree (or dependency, `~cargo/…`) file in File mode: ⌘-click, go to
    /// definition, a usages row, a search result. Opens as a preview that Back closes again while
    /// it is untouched (docs/development.md "Tabs and history"). Added by the work agent.
    Jump { path: String, line: Option<u32> },
    /// A scratch file (`scratch.rs`), by name: the same file from every project.
    Scratch { name: String, keep: bool },
}

/// A notice for the user, shown as a toast by the window (`app.rs`).
#[derive(Clone, Debug)]
pub struct Notice {
    pub kind: NoticeKind,
    pub title: SharedString,
    pub detail: Option<SharedString>,
    /// An undo step id: the toast shows "Undo", which calls `journal::undo_step`.
    pub undo_step: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

impl Notice {
    pub fn info(title: impl Into<SharedString>) -> Self {
        Notice { kind: NoticeKind::Info, title: title.into(), detail: None, undo_step: None }
    }
    pub fn success(title: impl Into<SharedString>) -> Self {
        Notice { kind: NoticeKind::Success, title: title.into(), detail: None, undo_step: None }
    }
    pub fn error(title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Self {
        Notice { kind: NoticeKind::Error, title: title.into(), detail: Some(detail.into()), undo_step: None }
    }
    pub fn warning(title: impl Into<SharedString>) -> Self {
        Notice { kind: NoticeKind::Warning, title: title.into(), detail: None, undo_step: None }
    }
}

/// Events the core agent's center views (review, conflict, rebase) emit; the center listens.
#[derive(Clone, Debug)]
pub enum ViewEvent {
    /// `title()` changed: re-render the tab.
    TitleChanged,
    /// The view is done (conflict resolved, rebase finished): close its tab.
    Close,
}

/// Drag payload: a branch (sidebar row or graph chip). `remote` = a remote-tracking branch.
#[derive(Clone, Debug)]
pub struct DragBranch {
    pub name: String,
    pub remote: bool,
}

/// Drag payload: a commit (graph row).
#[derive(Clone, Debug)]
pub struct DragCommit {
    pub oid: String,
    pub summary: String,
}
