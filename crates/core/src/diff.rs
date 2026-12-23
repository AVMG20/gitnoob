use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::Path;

use git2::{Commit, Delta, Diff, DiffOptions, Oid, Repository, Tree};
use serde::Serialize;

use crate::state::AppState;

#[derive(Clone, Debug, Serialize)]
pub struct FileChange {
    pub path: String,
    pub old_path: Option<String>,
    pub status: String,
    pub additions: usize,
    pub deletions: usize,
    pub binary: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommitDetail {
    pub oid: String,
    pub short: String,
    pub summary: String,
    pub body: String,
    pub author: String,
    pub email: String,
    pub time: i64,
    pub committer: String,
    pub commit_time: i64,
    pub parents: Vec<String>,
    pub files: Vec<FileChange>,
}

#[derive(Clone, Debug, Serialize, Hash)]
pub struct DiffLine {
    /// ' ' context, '+' addition, '-' deletion, '\\' the no-newline remark.
    pub origin: char,
    pub old_lineno: Option<u32>,
    pub new_lineno: Option<u32>,
    /// Never contains a newline: the view draws one row per line, at a height
    /// it decided before it read the text.
    pub content: String,
}

/// What git says about a file whose last line has no newline after it.
const NO_NEWLINE: &str = "No newline at end of file";

/// The remark, or `None` for a line that is a line.
///
/// libgit2 reports "\ No newline at end of file" as three more origins —
/// `=`, `>` and `<`, for the two sides and both — and hands the text over with
/// a newline in front of it and another behind. Passed through as it came, that
/// is one line drawn as two inside a row one line tall, which is a remark
/// written across whatever the next line of the diff was.
fn eofnl(origin: char) -> Option<DiffLine> {
    match origin {
        '=' | '>' | '<' => Some(DiffLine {
            origin: '\\',
            // It belongs to no line of either file, and numbering it puts a
            // number beside a row that is not there.
            old_lineno: None,
            new_lineno: None,
            content: NO_NEWLINE.to_string(),
        }),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize, Hash)]
pub struct DiffHunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, Serialize, Hash)]
pub struct FileDiff {
    pub path: String,
    /// The name the file had before it was moved, when this diff is one half
    /// of a move. What lets an empty pane say "moved" instead of "no changes".
    pub from: Option<String>,
    pub binary: bool,
    pub hunks: Vec<DiffHunk>,
    /// Lines beyond [`MAX_DIFF_LINES`] that were not collected. Zero for the
    /// diffs anyone reads; large for a generated file nobody does.
    pub truncated: usize,
}

/// How many diff lines are worth sending to the window.
///
/// A regenerated lockfile is a hundred thousand lines that no one is going to
/// read, and collecting them costs twice: once building the JSON here, and
/// again laying out a DOM node per line there. Ten thousand is past any diff a
/// person reviews by eye and still renders without a pause.
const MAX_DIFF_LINES: usize = 10_000;

/// Which side of the index a working-tree diff should describe.
#[derive(serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Staged,
    Unstaged,
}

pub fn commit_detail(state: &AppState, oid: &str) -> Result<CommitDetail, String> {
    let repo = state.repo()?;
    let oid = parse_oid(oid)?;
    let commit = repo.find_commit(oid).map_err(err)?;
    let diff = commit_diff(&repo, &commit, None)?;

    let author = commit.author();
    let committer = commit.committer();
    let message = commit.message().unwrap_or("");
    let summary = commit.summary().unwrap_or("").to_string();
    // Everything after the summary line, minus the blank line that separates it.
    let body = message
        .strip_prefix(&summary)
        .unwrap_or("")
        .trim_start_matches('\n')
        .trim_end()
        .to_string();

    Ok(CommitDetail {
        oid: oid.to_string(),
        short: oid.to_string()[..7].to_string(),
        summary,
        body,
        author: author.name().unwrap_or("").to_string(),
        email: author.email().unwrap_or("").to_string(),
        time: author.when().seconds(),
        committer: committer.name().unwrap_or("").to_string(),
        commit_time: committer.when().seconds(),
        parents: commit.parent_ids().map(|p| p.to_string()).collect(),
        files: file_changes(&diff)?,
    })
}

pub fn commit_file_diff(state: &AppState, oid: &str, path: &str) -> Result<FileDiff, String> {
    let repo = state.repo()?;
    let oid = parse_oid(oid)?;
    let commit = repo.find_commit(oid).map_err(err)?;
    let diff = commit_diff(&repo, &commit, Some(path))?;
    collect_hunks(&diff, path)
}

pub fn working_file_diff(state: &AppState, path: &str, side: Side) -> Result<FileDiff, String> {
    let repo = state.repo()?;
    let mut opts = base_options();
    opts.pathspec(path);
    // A moved file is two things to git — the old name gone, the new one
    // arrived — and only the pair makes a rename. Asked for the new name alone
    // the diff holds the arrival on its own, and the whole file reads as added
    // where two lines changed. So the old name is named too, and git is asked
    // to put them back together.
    let origin = rename_origin(state, path, side);
    if let Some(from) = &origin {
        opts.pathspec(from);
    }
    // Untracked files have nothing to diff against, so show them whole. Listing
    // them is not enough on its own: without the content flag the file appears
    // in the diff with no hunks, which reads as "no changes" for a file that is
    // entirely new.
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true);

    let mut diff = match side {
        Side::Unstaged => repo.diff_index_to_workdir(None, Some(&mut opts)),
        Side::Staged => {
            let head_tree = head_tree(&repo)?;
            repo.diff_tree_to_index(head_tree.as_ref(), None, Some(&mut opts))
        }
    }
    .map_err(err)?;

    if origin.is_some() {
        let mut find = git2::DiffFindOptions::new();
        // `for_untracked` as well as `renames`: a file moved with the shell
        // rather than with `git mv` arrives as an untracked file beside a
        // deletion, and without this git pairs only what the index knows about.
        find.renames(true).for_untracked(true);
        let _ = diff.find_similar(Some(&mut find));
    }

    collect_hunks(&diff, path)
}

/// A working-tree file against the last commit, staged and unstaged together:
/// what the editor's change bars mark. Untracked files read as added whole.
pub fn head_file_diff(state: &AppState, path: &str) -> Result<FileDiff, String> {
    let repo = state.repo()?;
    let mut opts = base_options();
    opts.pathspec(path)
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true);
    let head_tree = head_tree(&repo)?;
    let diff = repo
        .diff_tree_to_workdir_with_index(head_tree.as_ref(), Some(&mut opts))
        .map_err(err)?;
    collect_hunks(&diff, path)
}

/// The lines of a working-tree file that are new on this branch: added since
/// it left the main branch, committed or not. On the main branch itself, the
/// lines added since the remote's copy of it, or since the last commit.
///
/// "Main" is what `origin/HEAD` points at, else `main` or `master`, local or
/// on origin. With none of those, only uncommitted lines count.
pub fn branch_added_lines(state: &AppState, path: &str) -> Result<HashSet<u32>, String> {
    let repo = state.repo()?;
    let head = match repo.head().and_then(|head| head.peel_to_commit()) {
        Ok(head) => head,
        Err(_) => return Ok(HashSet::new()),
    };
    let trunk = [
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
        "refs/heads/main",
        "refs/heads/master",
    ]
    .iter()
    .find_map(|name| {
        repo.find_reference(name)
            .and_then(|found| found.resolve())
            .and_then(|found| found.peel_to_commit())
            .ok()
    });
    let base = match trunk {
        Some(trunk) => repo
            .merge_base(head.id(), trunk.id())
            .and_then(|oid| repo.find_commit(oid))
            .unwrap_or(head),
        None => head,
    };
    let tree = base.tree().map_err(err)?;
    let mut opts = base_options();
    opts.pathspec(path)
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true)
        .context_lines(0);
    let diff = repo
        .diff_tree_to_workdir_with_index(Some(&tree), Some(&mut opts))
        .map_err(err)?;
    let found = collect_hunks(&diff, path)?;
    Ok(found
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter(|line| line.origin == '+')
        .filter_map(|line| line.new_lineno)
        .collect())
}

/// The name a file had before it was moved, on the side being looked at.
///
/// Read from the status rather than guessed: it is the same rename detection
/// the file lists are drawn from, so the viewer and the list never disagree
/// about which two paths are one file.
fn rename_origin(state: &AppState, path: &str, side: Side) -> Option<String> {
    // One cheap lookup spares the tree-wide rename scan for the common case:
    // only a path that reads as new to its side can be the arriving half of a
    // move, since that is what the half looks like until it is paired.
    let repo = state.repo().ok()?;
    let looks_new = match repo.status_file(std::path::Path::new(path)) {
        Ok(flags) => match side {
            Side::Staged => flags.intersects(git2::Status::INDEX_NEW | git2::Status::INDEX_RENAMED),
            Side::Unstaged => flags.intersects(git2::Status::WT_NEW | git2::Status::WT_RENAMED),
        },
        // Not knowing is not a reason to skip the careful path.
        Err(_) => true,
    };
    drop(repo);
    if !looks_new {
        return None;
    }
    let status = crate::refs::status(state).ok()?;
    let list = match side {
        Side::Staged => status.staged,
        Side::Unstaged => status.unstaged,
    };
    list.into_iter()
        .find(|entry| entry.path == path)
        .and_then(|entry| entry.from)
}

fn commit_diff<'r>(
    repo: &'r Repository,
    commit: &Commit<'r>,
    path: Option<&str>,
) -> Result<Diff<'r>, String> {
    let mut opts = base_options();
    if let Some(path) = path {
        opts.pathspec(path);
    }
    let new_tree = commit.tree().map_err(err)?;
    // A root commit is diffed against nothing, which shows it as all additions.
    let old_tree = match commit.parent(0) {
        Ok(parent) => Some(parent.tree().map_err(err)?),
        Err(_) => None,
    };
    let mut diff = repo
        .diff_tree_to_tree(old_tree.as_ref(), Some(&new_tree), Some(&mut opts))
        .map_err(err)?;
    let _ = diff.find_similar(None);
    Ok(diff)
}

/// Past this a file is diffed as binary, which libgit2 decides from the size
/// without reading it. A forgotten 1.5 GB dump clicked in the changes list was
/// read whole, and then whole again.
const MAX_DIFF_BYTES: i64 = 64 * 1024 * 1024;

fn base_options() -> DiffOptions {
    let mut opts = DiffOptions::new();
    opts.context_lines(3)
        .indent_heuristic(true)
        .max_size(MAX_DIFF_BYTES);
    opts
}

fn head_tree(repo: &Repository) -> Result<Option<Tree<'_>>, String> {
    match repo.head() {
        Ok(head) => {
            let commit = head.peel_to_commit().map_err(err)?;
            Ok(Some(commit.tree().map_err(err)?))
        }
        // No commits yet: the index is compared against an empty tree.
        Err(_) => Ok(None),
    }
}

fn file_changes(diff: &Diff) -> Result<Vec<FileChange>, String> {
    // `foreach` hands out one closure per callback and each wants the same list,
    // so ownership lives in a RefCell rather than in the closures.
    let files: RefCell<Vec<FileChange>> = RefCell::new(Vec::new());

    diff.foreach(
        &mut |delta, _| {
            let new_path = delta
                .new_file()
                .path()
                .map(|p| p.to_string_lossy().into_owned());
            let old_path = delta
                .old_file()
                .path()
                .map(|p| p.to_string_lossy().into_owned());
            files.borrow_mut().push(FileChange {
                path: new_path
                    .clone()
                    .or_else(|| old_path.clone())
                    .unwrap_or_default(),
                old_path: old_path.filter(|p| Some(p) != new_path.as_ref()),
                status: status_name(delta.status()).to_string(),
                additions: 0,
                deletions: 0,
                binary: delta.new_file().is_binary() || delta.old_file().is_binary(),
            });
            true
        },
        None,
        None,
        Some(&mut |_, _, line| {
            // Deltas arrive in order, so the last pushed entry owns these lines.
            if let Some(file) = files.borrow_mut().last_mut() {
                match line.origin() {
                    '+' => file.additions += 1,
                    '-' => file.deletions += 1,
                    _ => {}
                }
            }
            true
        }),
    )
    .map_err(err)?;

    Ok(files.into_inner())
}

/// Whether a delta is about the file being looked at, under either name.
///
/// A rename delta carries both, and the old one is the one a pathspec for the
/// new name would never have matched.
fn concerns(delta: &git2::DiffDelta<'_>, path: &str) -> bool {
    let named =
        |file: git2::DiffFile<'_>| file.path().is_some_and(|found| found == Path::new(path));
    named(delta.new_file()) || named(delta.old_file())
}

fn collect_hunks(diff: &Diff, path: &str) -> Result<FileDiff, String> {
    let binary = Cell::new(false);
    let from: RefCell<Option<String>> = RefCell::new(None);
    let hunks: RefCell<Vec<DiffHunk>> = RefCell::new(Vec::new());
    let taken = Cell::new(0usize);
    let dropped = Cell::new(0usize);

    diff.foreach(
        &mut |delta, _| {
            if !concerns(&delta, path) {
                return true;
            }
            if delta.new_file().is_binary() || delta.old_file().is_binary() {
                binary.set(true);
            }
            // A paired move carries both names; the old one is worth saying.
            if let (Some(old), Some(new)) = (delta.old_file().path(), delta.new_file().path()) {
                if old != new {
                    *from.borrow_mut() = Some(old.to_string_lossy().into_owned());
                }
            }
            true
        },
        None,
        Some(&mut |delta, hunk| {
            // The old name of a move is in the diff so the pair can be found;
            // anything that did not pair up is not this file.
            if !concerns(&delta, path) {
                return true;
            }
            // Past the cap, stop opening hunks too, or the view ends on a run of
            // empty headers.
            if taken.get() >= MAX_DIFF_LINES {
                return true;
            }
            hunks.borrow_mut().push(DiffHunk {
                header: String::from_utf8_lossy(hunk.header())
                    .trim_end()
                    .to_string(),
                lines: Vec::new(),
            });
            true
        }),
        Some(&mut |delta, _, line| {
            if !concerns(&delta, path) {
                return true;
            }
            if taken.get() >= MAX_DIFF_LINES {
                dropped.set(dropped.get() + 1);
                return true;
            }
            if let Some(current) = hunks.borrow_mut().last_mut() {
                current.lines.push(eofnl(line.origin()).unwrap_or_else(|| {
                    DiffLine {
                        origin: line.origin(),
                        old_lineno: line.old_lineno(),
                        new_lineno: line.new_lineno(),
                        content: String::from_utf8_lossy(line.content())
                            .trim_end_matches('\n')
                            .to_string(),
                    }
                }));
                taken.set(taken.get() + 1);
            }
            true
        }),
    )
    .map_err(err)?;

    Ok(FileDiff {
        path: path.to_string(),
        from: from.into_inner(),
        binary: binary.get(),
        hunks: hunks.into_inner(),
        truncated: dropped.get(),
    })
}

fn status_name(status: Delta) -> &'static str {
    match status {
        Delta::Added => "added",
        Delta::Deleted => "deleted",
        Delta::Modified => "modified",
        Delta::Renamed => "renamed",
        Delta::Copied => "copied",
        Delta::Typechange => "typechange",
        Delta::Untracked => "untracked",
        _ => "modified",
    }
}

/// How much of a file is worth sending to the window to read whole.
///
/// The file view exists to be read; past this a file is generated, and the diff
/// view — which only ever sends what changed — is the one that can show it.
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;

/// The whole text of one file, for the view that shows a file rather than a
/// diff of it.
///
/// Which copy depends on what is being looked at: a commit's blob, the staged
/// copy in the index, or the file as it currently sits on disk — the same three
/// sides the diff view works from, so the marks line up with the text.
/// The staged copy of a file, when the index has one.
fn from_index(repo: &git2::Repository, path: &str) -> Option<Vec<u8>> {
    let index = repo.index().ok()?;
    let entry = index.get_path(std::path::Path::new(path), 0)?;
    Some(repo.find_blob(entry.id).ok()?.content().to_vec())
}

/// The committed copy of a file, which is what is left once it is deleted.
fn from_head(repo: &git2::Repository, path: &str) -> Option<Vec<u8>> {
    let head = repo.head().ok()?.peel_to_commit().ok()?;
    let entry = head
        .tree()
        .ok()?
        .get_path(std::path::Path::new(path))
        .ok()?;
    let object = entry.to_object(repo).ok()?;
    Some(object.peel_to_blob().ok()?.content().to_vec())
}

pub fn file_text(
    state: &AppState,
    path: &str,
    at: Option<&str>,
    staged: bool,
) -> Result<String, String> {
    let repo = state.repo()?;
    let bytes = match at {
        Some(oid) => {
            let commit = repo.find_commit(parse_oid(oid)?).map_err(err)?;
            let entry = commit
                .tree()
                .map_err(err)?
                .get_path(std::path::Path::new(path))
                .map_err(|_| format!("{path} is not in that commit"))?;
            entry
                .to_object(&repo)
                .and_then(|object| object.peel_to_blob())
                .map_err(err)?
                .content()
                .to_vec()
        }
        // A staged deletion has nothing in the index either, and what the view
        // wants is the copy the deletion is removing: HEAD's.
        None if staged => from_index(&repo, path)
            .or_else(|| from_head(&repo, path))
            .ok_or_else(|| format!("{path} is not staged"))?,
        None => {
            let file = state.path()?.join(path);
            // Asked before reading, not after: the cap is there so a huge
            // file is never held in memory at all.
            if std::fs::metadata(&file).is_ok_and(|meta| meta.len() > MAX_FILE_BYTES as u64) {
                return Err(format!("{path} is too large to show whole"));
            }
            match std::fs::read(&file) {
                Ok(bytes) => bytes,
                // Deleted in the working tree: the file the view is asking
                // about is the one that has just gone, and git still has it.
                // Reading it back is what makes an open file survive its own
                // deletion instead of turning into an operating-system error.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => from_index(&repo, path)
                    .or_else(|| from_head(&repo, path))
                    .ok_or_else(|| format!("{path} is not on disk, and git has no copy of it"))?,
                Err(e) => return Err(format!("Could not read {path}: {e}")),
            }
        }
    };

    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!("{path} is too large to show whole"));
    }
    String::from_utf8(bytes).map_err(|_| format!("{path} is not text"))
}

fn parse_oid(s: &str) -> Result<Oid, String> {
    Oid::from_str(s).map_err(|_| format!("Not a valid object id: {s}"))
}

fn err(e: git2::Error) -> String {
    e.message().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deleted file still has a copy: reading it is not an error.
    ///
    /// The window keeps the file open while you delete it — that is the moment
    /// the deletion is being looked at — and it used to answer with the
    /// operating system's own "No such file or directory", which reads as the
    /// app breaking rather than as the file being gone.
    #[test]
    fn a_deleted_file_is_read_from_git_rather_than_from_disk() {
        let root = std::env::temp_dir().join(format!("gitnoob-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(root.join("gone.txt"), "one\ntwo\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "--quiet", "-m", "first"]);

        let state = AppState::new(root.join("config"));
        state.set_path(root.clone());

        // Deleted in the working tree: the index still has it.
        std::fs::remove_file(root.join("gone.txt")).unwrap();
        assert_eq!(
            file_text(&state, "gone.txt", None, false).unwrap(),
            "one\ntwo\n"
        );

        // Deleted and staged: the index has nothing either, and HEAD answers.
        git(&["add", "-A"]);
        assert_eq!(
            file_text(&state, "gone.txt", None, true).unwrap(),
            "one\ntwo\n"
        );
        assert_eq!(
            file_text(&state, "gone.txt", None, false).unwrap(),
            "one\ntwo\n"
        );

        // A path git has never heard of is still an error, and says so in
        // words rather than in an errno.
        let missing = file_text(&state, "never.txt", None, false).unwrap_err();
        assert!(missing.contains("git has no copy of it"), "{missing}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_no_newline_origins_become_one_remark_with_no_line_number() {
        for origin in ['=', '>', '<'] {
            let line = eofnl(origin).expect("a remark");
            assert_eq!(line.origin, '\\');
            assert_eq!(line.content, NO_NEWLINE);
            assert!(line.old_lineno.is_none());
            assert!(line.new_lineno.is_none());
            // The view draws one row per line at a height it fixed in advance,
            // so a remark carrying git's own newlines is drawn over whatever
            // came next.
            assert!(!line.content.contains('\n'));
        }
    }

    #[test]
    fn an_ordinary_line_is_left_to_be_built_as_one() {
        for origin in [' ', '+', '-'] {
            assert!(eofnl(origin).is_none());
        }
    }
}
