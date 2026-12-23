use std::collections::HashMap;

use git2::{BranchType, Repository, StatusOptions};
use serde::Serialize;

use crate::git_cmd;
use crate::journal::{self, Mode};
use crate::remote;
use crate::state::AppState;
use crate::work;

#[derive(Clone, Debug, Serialize)]
pub struct RepoInfo {
    pub path: String,
    pub name: String,
    pub head: String,
    pub detached: bool,
    pub state: String,
    /// Who a commit made here would be authored by: this repository's effective
    /// `user.name`, which is local config if it has one and global otherwise.
    /// Empty when git has no name to use, which is worth showing as such.
    pub author: String,
    /// The address those commits would carry, which is what a picture for the
    /// person is looked up by.
    pub author_email: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalBranch {
    pub name: String,
    pub oid: String,
    pub is_head: bool,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    /// The upstream this branch is set to follow, when that ref no longer
    /// exists — `origin/feature` after the branch was deleted on the remote
    /// and a fetch pruned it. `upstream` is `None` then, and without this the
    /// branch looked like one that had never been pushed: the toolbar offered
    /// to push it and set the upstream, which put the deleted branch back.
    pub gone: Option<String>,
    /// Where a push of it lands, `remote/name`, when it follows something.
    /// Not always `upstream`: a branch that follows `origin/main` without
    /// being `main` is pushed under its own name (see
    /// [`crate::remote::push_target`]), and a button that said "Push to
    /// origin/main" would be describing a push that never happens.
    pub push_to: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteBranch {
    pub name: String,
    pub remote: String,
    pub oid: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Tag {
    pub name: String,
    /// The commit the tag names — for an annotated tag, what the tag object
    /// points at rather than the tag object itself. The graph has rows for
    /// commits and nothing else, so this is the id that can be looked up.
    pub oid: String,
    /// An annotated tag is an object in its own right, with a message, a
    /// tagger and a date of its own. A lightweight one is just a name.
    pub annotated: bool,
    /// The first line of the tag's own message, when it has one.
    pub message: Option<String>,
    /// Seconds since the epoch: the tagger's time when there is one, the
    /// commit's otherwise, so both kinds sort against each other.
    pub when: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Stash {
    pub index: usize,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RefTree {
    pub locals: Vec<LocalBranch>,
    pub remotes: Vec<RemoteBranch>,
    pub tags: Vec<Tag>,
    pub stashes: Vec<Stash>,
}

/// One entry in the working-tree status list.
#[derive(Clone, Debug, Serialize)]
pub struct StatusEntry {
    pub path: String,
    /// Where a renamed file came from, and `None` for everything else.
    pub from: Option<String>,
    /// One of: added, modified, deleted, renamed, typechange, untracked.
    pub kind: String,
    /// Lines added and removed on this entry's side. Zero for a binary file,
    /// and for the plain listing that [`status`] gives the commands that only
    /// need to know which files are where.
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkingStatus {
    pub staged: Vec<StatusEntry>,
    pub unstaged: Vec<StatusEntry>,
    pub conflicted: Vec<String>,
}

pub fn describe(state: &AppState) -> Result<RepoInfo, String> {
    let repo = state.repo()?;
    let path = state.path()?;

    let (head, detached) = match repo.head() {
        Ok(h) => {
            if repo.head_detached().unwrap_or(false) {
                let short = h
                    .target()
                    .map(|o| o.to_string()[..7].to_string())
                    .unwrap_or_default();
                (short, true)
            } else {
                (h.shorthand().unwrap_or("HEAD").to_string(), false)
            }
        }
        // An empty repository has a HEAD that points nowhere yet.
        Err(_) => ("(no commits yet)".to_string(), false),
    };

    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());

    // `snapshot` resolves the whole chain — local, global, system — the same way
    // a commit would.
    let settings = repo.config().and_then(|mut c| c.snapshot());
    let field = |key: &str| {
        settings
            .as_ref()
            .ok()
            .and_then(|c| c.get_string(key).ok())
            .unwrap_or_default()
    };

    Ok(RepoInfo {
        path: path.to_string_lossy().into_owned(),
        name,
        head,
        detached,
        state: format!("{:?}", repo.state()),
        author: field("user.name"),
        author_email: field("user.email"),
    })
}

pub fn tree(state: &AppState) -> Result<RefTree, String> {
    let mut repo = state.repo()?;

    let head_name = repo
        .head()
        .ok()
        .filter(|_| !repo.head_detached().unwrap_or(false))
        .and_then(|h| h.shorthand().map(|s| s.to_string()));

    let settings = repo.config().and_then(|mut c| c.snapshot()).ok();
    let tips = local_tips(&repo)?;
    crate::apart::warm(&repo, tips.iter().filter_map(LocalTip::pair));

    let mut locals = Vec::new();
    for tip in tips {
        // Ahead/behind is what drives the "safe to push?" question later on.
        let (ahead, behind) = tip
            .pair()
            .and_then(|pair| crate::apart::ahead_behind(&repo, pair))
            .unwrap_or((0, 0));
        let LocalTip {
            name,
            oid,
            upstream,
        } = tip;
        let upstream = upstream.map(|(name, _)| name);
        let follows_what = settings.as_ref().and_then(|c| follows(c, &name));
        let gone = if upstream.is_none() {
            follows_what
                .as_ref()
                .map(|(remote, merge)| tracking_name(remote, merge))
        } else {
            None
        };
        let push_to = upstream.as_ref().and_then(|_| {
            let (remote, _) = follows_what.as_ref().filter(|(r, _)| r != ".")?;
            let (dest, _) =
                crate::remote::push_target_of(&repo, remote, &name, follows_what.as_ref());
            Some(tracking_name(remote, &dest))
        });

        locals.push(LocalBranch {
            is_head: Some(&name) == head_name.as_ref(),
            name,
            oid: oid.to_string(),
            upstream,
            ahead,
            behind,
            gone,
            push_to,
        });
    }
    locals.sort_by(|a, b| a.name.cmp(&b.name));

    let mut remotes = Vec::new();
    for branch in repo.branches(Some(BranchType::Remote)).map_err(err)? {
        let (branch, _) = branch.map_err(err)?;
        let full = match branch.name().map_err(err)? {
            Some(n) => n.to_string(),
            None => continue,
        };
        // Skip the symbolic `origin/HEAD`; it is a pointer, not a branch.
        if full.ends_with("/HEAD") {
            continue;
        }
        let oid = match branch.get().target() {
            Some(o) => o.to_string(),
            None => continue,
        };
        let (remote, name) = match full.split_once('/') {
            Some((r, n)) => (r.to_string(), n.to_string()),
            None => (String::new(), full.clone()),
        };
        remotes.push(RemoteBranch { name, remote, oid });
    }
    remotes.sort_by(|a, b| (&a.remote, &a.name).cmp(&(&b.remote, &b.name)));

    let mut tags = Vec::new();
    if let Ok(refs) = repo.references_glob("refs/tags/*") {
        for r in refs.flatten() {
            let Some(name) = r.shorthand() else { continue };
            // Peeling is the whole point: `git tag -a` writes a tag object,
            // and its id is not any commit's id. Anything that then treats it
            // as one — a graph chip, a click that means "show me this" — is
            // hung on an id that does not exist in the history.
            let Ok(commit) = r.peel_to_commit() else {
                continue;
            };
            let annotated = r.target().and_then(|oid| repo.find_tag(oid).ok());
            let when = annotated
                .as_ref()
                .and_then(|t| t.tagger().map(|who| who.when().seconds()))
                .unwrap_or_else(|| commit.time().seconds());
            let message = annotated.as_ref().and_then(|t| {
                t.message()
                    .and_then(|m| m.trim().lines().next())
                    .filter(|line| !line.is_empty())
                    .map(|line| line.to_string())
            });
            tags.push(Tag {
                name: name.to_string(),
                oid: commit.id().to_string(),
                annotated: annotated.is_some(),
                message,
                when,
            });
        }
    }
    // Newest first, not alphabetical. Version tags are the common case and
    // sorting them by name puts v0.10.0 above v0.9.0, which is the wrong
    // release; by date the list reads as the release history it is.
    tags.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| a.name.cmp(&b.name)));

    let mut stashes = Vec::new();
    repo.stash_foreach(|index, message, _| {
        stashes.push(Stash {
            index,
            message: message.to_string(),
        });
        true
    })
    .map_err(err)?;

    Ok(RefTree {
        locals,
        remotes,
        tags,
        stashes,
    })
}

/// A local branch as a list of them needs it.
pub struct LocalTip {
    pub name: String,
    pub oid: git2::Oid,
    /// The upstream, when it still exists: its short name and its tip.
    pub upstream: Option<(String, git2::Oid)>,
}

impl LocalTip {
    /// The two commits an ahead count compares.
    pub fn pair(&self) -> Option<crate::apart::Pair> {
        self.upstream.as_ref().map(|(_, up)| (self.oid, *up))
    }
}

/// Every local branch with its upstream.
///
/// The answer `Branch::upstream` gives, for all of them at once: that one reads the config and
/// sets the remote up again for each branch, which with a few hundred branches was most of a
/// second per refresh.
pub fn local_tips(repo: &Repository) -> Result<Vec<LocalTip>, String> {
    let settings = repo.config().and_then(|mut c| c.snapshot()).ok();
    let mut remotes: HashMap<String, Option<git2::Remote<'_>>> = HashMap::new();
    let mut upstream_of = |name: &str| {
        let config = settings.as_ref()?;
        let remote = config.get_string(&format!("branch.{name}.remote")).ok()?;
        let merge = config.get_string(&format!("branch.{name}.merge")).ok()?;
        let full = if remote == "." {
            merge
        } else {
            let found = remotes
                .entry(remote)
                .or_insert_with_key(|remote| repo.find_remote(remote).ok())
                .as_ref()?;
            let spec = found
                .refspecs()
                .find(|s| s.direction() == git2::Direction::Fetch && s.src_matches(&merge))?;
            spec.transform(&merge).ok()?.as_str()?.to_string()
        };
        let reference = repo.find_reference(&full).ok()?;
        let tip = reference.resolve().ok()?.target()?;
        Some((reference.shorthand()?.to_string(), tip))
    };

    let mut tips = Vec::new();
    for branch in repo.branches(Some(BranchType::Local)).map_err(err)? {
        let (branch, _) = branch.map_err(err)?;
        let Some(name) = branch.name().map_err(err)?.map(str::to_string) else {
            continue;
        };
        let Some(oid) = branch.get().target() else {
            continue;
        };
        let upstream = upstream_of(&name);
        tips.push(LocalTip {
            name,
            oid,
            upstream,
        });
    }
    Ok(tips)
}

/// One ref decorating a commit in the graph.
pub struct Decoration {
    pub kind: String,
    pub name: String,
    /// True for the one local branch that is checked out. The graph draws it
    /// differently, because "which of these am I standing on" is the question
    /// the decorations are there to answer.
    pub head: bool,
}

/// Maps every commit that carries a ref to its labels, for graph decoration.
pub fn labels_by_oid(repo: &Repository) -> HashMap<String, Vec<Decoration>> {
    let mut map: HashMap<String, Vec<Decoration>> = HashMap::new();
    let detached = repo.head_detached().unwrap_or(false);
    let current = if detached {
        None
    } else {
        repo.head()
            .ok()
            .and_then(|h| h.shorthand().map(|s| s.to_string()))
    };

    let mut push = |oid: git2::Oid, kind: &str, name: String, head: bool| {
        map.entry(oid.to_string()).or_default().push(Decoration {
            kind: kind.to_string(),
            name,
            head,
        });
    };

    if let Ok(refs) = repo.references() {
        for r in refs.flatten() {
            let Some(oid) = r.target() else { continue };
            let Some(name) = r.shorthand() else { continue };
            if r.is_branch() {
                let is_head = current.as_deref() == Some(name);
                push(oid, "local", name.to_string(), is_head);
            } else if r.is_remote() {
                if name.ends_with("/HEAD") {
                    continue;
                }
                push(oid, "remote", name.to_string(), false);
            } else if r.is_tag() {
                // As above: an annotated tag's own id decorates nothing,
                // because no row in the graph carries it.
                let commit = r.peel_to_commit().map(|c| c.id()).unwrap_or(oid);
                push(commit, "tag", name.to_string(), false);
            }
        }
    }
    // A detached HEAD deserves its own marker; otherwise HEAD is implied by the
    // branch label already collected above.
    if detached {
        if let Some(oid) = repo.head().ok().and_then(|h| h.target()) {
            push(oid, "head", "HEAD".to_string(), true);
        }
    }
    map
}

pub fn status(state: &AppState) -> Result<WorkingStatus, String> {
    let repo = state.repo()?;
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .renames_head_to_index(true)
        .renames_index_to_workdir(true);

    let statuses = repo.statuses(Some(&mut opts)).map_err(err)?;
    let mut out = WorkingStatus {
        staged: Vec::new(),
        unstaged: Vec::new(),
        conflicted: Vec::new(),
    };

    for entry in statuses.iter() {
        let s = entry.status();
        // `entry.path()` is the *old* side of the head-to-index delta, so for a
        // staged rename it is the name the file used to have — a path that is
        // no longer in the working tree, and one `git add` answers with
        // "pathspec ... did not match any files". Each side is asked for its
        // own path instead: what the index calls it, and what is on disk.
        let staged_at = side(entry.head_to_index());
        let work_at = side(entry.index_to_workdir());
        let fallback = entry.path().unwrap_or("").to_string();

        if s.is_conflicted() {
            let path = work_at.map(|(_, to)| to).unwrap_or(fallback);
            if !path.is_empty() {
                out.conflicted.push(path);
            }
            continue;
        }
        if let Some(kind) = staged_kind(s) {
            let (from, path) = staged_at.clone().unwrap_or((None, fallback.clone()));
            if !path.is_empty() {
                out.staged.push(StatusEntry {
                    path,
                    from,
                    kind,
                    additions: 0,
                    deletions: 0,
                });
            }
        }
        if let Some(kind) = unstaged_kind(s) {
            // A file renamed in the index and edited since is listed by the
            // index under its new name, and that is the name on disk: the
            // working-tree delta is against the index, not against HEAD.
            let (from, path) = work_at
                .or_else(|| staged_at.map(|(_, to)| (None, to)))
                .unwrap_or((None, fallback));
            if !path.is_empty() {
                out.unstaged.push(StatusEntry {
                    path,
                    from,
                    kind,
                    additions: 0,
                    deletions: 0,
                });
            }
        }
    }
    Ok(out)
}

/// The status as the file lists draw it: [`status`], with how many lines each
/// entry adds and removes.
///
/// Kept apart from [`status`] because the line counts mean reading every
/// changed file, and the commands that only ask which files are staged have no
/// use for them.
pub fn status_counted(state: &AppState) -> Result<WorkingStatus, String> {
    let mut out = status(state)?;
    let repo = state.repo()?;

    if !out.staged.is_empty() {
        let head_tree = match repo.head() {
            Ok(head) => Some(head.peel_to_tree().map_err(err)?),
            // No commits yet: everything staged is new against an empty tree.
            Err(_) => None,
        };
        let staged = repo
            .diff_tree_to_index(
                head_tree.as_ref(),
                None,
                Some(&mut count_options(&out.staged)),
            )
            .map_err(err)?;
        fill_counts(staged, &mut out.staged, false);
    }
    if out.unstaged.is_empty() {
        return Ok(out);
    }

    let mut opts = count_options(&out.unstaged);
    // Without the content flag an untracked file is in the diff with no lines
    // at all, and a new file would read as an empty one. Past a few hundred
    // untracked files, which is a missing `.gitignore` rather than work in
    // progress, they are listed without being read: every save asked for the
    // status, and every status read all of them again.
    let untracked = out
        .unstaged
        .iter()
        .filter(|entry| entry.kind == "untracked")
        .count();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(untracked <= MAX_COUNTED_UNTRACKED);
    let unstaged = repo
        .diff_index_to_workdir(None, Some(&mut opts))
        .map_err(err)?;
    fill_counts(unstaged, &mut out.unstaged, true);

    Ok(out)
}

/// More untracked files than this and their lines are not counted.
pub const MAX_COUNTED_UNTRACKED: usize = 500;

/// Past this a file is counted as binary, which is to say not counted. Reading
/// a 300MB log the user forgot to ignore on every save is what would make the
/// panel slow, and nobody reads a number that large anyway.
const COUNT_MAX_BYTES: i64 = 2 * 1024 * 1024;

/// The options for counting the lines of `entries`, and of nothing else.
///
/// The status has just been through the whole tree to find out which files changed. Named here
/// one by one, and taken literally, libgit2 goes straight to them instead of through all of the
/// tree a second time. A move needs both its names in the diff to be paired up.
fn count_options(entries: &[StatusEntry]) -> git2::DiffOptions {
    let mut opts = git2::DiffOptions::new();
    opts.context_lines(0)
        .max_size(COUNT_MAX_BYTES)
        .disable_pathspec_match(true);
    for entry in entries {
        opts.pathspec(&entry.path);
        if let Some(from) = &entry.from {
            opts.pathspec(from);
        }
    }
    opts
}

/// Puts each delta's line counts on the status entry for the same file.
///
/// Renames are paired the way the status pairs them, so a moved file counts the
/// lines that changed rather than the whole file arriving under a new name.
fn fill_counts(mut diff: git2::Diff<'_>, entries: &mut [StatusEntry], untracked: bool) {
    let mut find = git2::DiffFindOptions::new();
    find.renames(true)
        .renames_from_rewrites(true)
        .break_rewrites_for_renames_only(true)
        .for_untracked(untracked);
    let _ = diff.find_similar(Some(&mut find));

    let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
    for index in 0..diff.deltas().len() {
        // `None` is a binary file, or one past the size cap: nothing to count.
        let Ok(Some(patch)) = git2::Patch::from_diff(&diff, index) else {
            continue;
        };
        let delta = patch.delta();
        let Some(path) = delta.new_file().path().or_else(|| delta.old_file().path()) else {
            continue;
        };
        if let Ok((_, added, removed)) = patch.line_stats() {
            counts.insert(path.to_string_lossy().into_owned(), (added, removed));
        }
    }
    for entry in entries {
        if let Some(&(added, removed)) = counts.get(&entry.path) {
            entry.additions = added;
            entry.deletions = removed;
        }
    }
}

/// One side of a status entry: where the file came from, and what it is called
/// now. `None` when this entry has no delta on that side at all.
///
/// The origin is only reported when it differs, so an ordinary edit does not
/// carry a rename that never happened.
fn side(delta: Option<git2::DiffDelta<'_>>) -> Option<(Option<String>, String)> {
    let delta = delta?;
    // Left exactly as git reports it. A backslash is a legal character in a
    // filename on Linux and macOS, and rewriting one into a slash would hand
    // back a path that names a different file — or nothing at all.
    let text =
        |file: git2::DiffFile<'_>| file.path().map(|path| path.to_string_lossy().into_owned());
    let from = text(delta.old_file());
    let to = text(delta.new_file()).or_else(|| from.clone())?;
    Some((from.filter(|old| old != &to), to))
}

/// Renamed is asked about first, and everything else after.
///
/// A file that was moved *and* edited carries both bits, and it is the move
/// that has to be said: "modified" on a row whose path is new reads as an
/// ordinary edit and leaves nothing to explain where the file went. This is
/// what git's own `R` status letter does with the same pair.
fn staged_kind(s: git2::Status) -> Option<String> {
    let kind = if s.is_index_renamed() {
        "renamed"
    } else if s.is_index_new() {
        "added"
    } else if s.is_index_deleted() {
        "deleted"
    } else if s.is_index_typechange() {
        "typechange"
    } else if s.is_index_modified() {
        "modified"
    } else {
        return None;
    };
    Some(kind.to_string())
}

fn unstaged_kind(s: git2::Status) -> Option<String> {
    let kind = if s.is_wt_renamed() {
        "renamed"
    } else if s.is_wt_new() {
        "untracked"
    } else if s.is_wt_deleted() {
        "deleted"
    } else if s.is_wt_typechange() {
        "typechange"
    } else if s.is_wt_modified() {
        "modified"
    } else {
        return None;
    };
    Some(kind.to_string())
}

/// What a checkout did, and the one question it can leave open.
///
/// Most checkouts only need a sentence. The exception is a remote branch whose
/// local branch has commits of its own while the remote also moved on: joining
/// the two is a rebase or a merge, and when settings say to ask, the question
/// rides back on the outcome for the window to put up.
#[derive(Clone, Serialize, Debug)]
pub struct CheckoutOutcome {
    pub message: String,
    /// Set when the branch needs a decision the app was told not to make.
    pub diverged: Option<Diverged>,
}

impl CheckoutOutcome {
    fn said(message: String) -> Self {
        CheckoutOutcome {
            message,
            diverged: None,
        }
    }
}

/// A local branch and its remote copy that have both moved on.
#[derive(Clone, Serialize, Debug)]
pub struct Diverged {
    pub branch: String,
    /// The remote-tracking ref it was measured against, e.g. `origin/main`.
    pub upstream: String,
    /// Commits only the local branch has.
    pub ahead: usize,
    /// Commits only the remote has.
    pub behind: usize,
}

/// Stops a positional ref name from being read as a flag by `git branch`. A
/// branch is not restricted to names `git branch` itself would create:
/// `update-ref` writes `refs/heads/-f` without complaint, and a remote that
/// carries one hands it straight to a click.
///
/// Switching is done with `git switch`, not `checkout`: `switch` takes no
/// paths, so a plain `--` ends its options and everything after it is a ref.
/// `checkout` would need this constant instead, since its `--` separates
/// revisions from paths — and the `checkout` in the git that Debian and Ubuntu
/// ship (2.39, 2.43) does not know it, reads it as a pathspec, and refuses
/// every switch the app makes.
const END_OF_OPTIONS: &str = "--end-of-options";

/// Checks out an existing local branch, or a remote branch by creating a local
/// tracking branch for it — or, when that local branch already exists, by
/// standing on it and bringing it up to date.
///
/// Where git refuses over uncommitted work, it is set down and picked back up
/// on the other side, so switching branches mid-change does not need the user
/// to tidy up by hand first.
pub fn checkout(state: &AppState, name: &str) -> Result<CheckoutOutcome, String> {
    /// What kind of name was clicked, decided before touching the working
    /// tree; the repo handle must not be alive while git runs.
    enum Plan {
        Args(Vec<String>),
        /// A remote branch whose local branch already exists. `checkout -b`
        /// would be refused over the name — "a branch named 'main' already
        /// exists" — so the local branch is what gets checked out, and pulled
        /// up to the remote, which is what the click meant.
        Update(String),
    }
    let plan = {
        let repo = state.repo()?;
        // `git switch`, never `git checkout`: checkout falls back to reading a
        // name as a path, and `git checkout notes.txt` on a name that is not a
        // ref throws away the uncommitted changes in that file without a word.
        // `switch` has no paths to fall back to, so a name that is not a ref is
        // an error, which is the truth — and its `--` keeps a name like `-f`
        // from being read as a flag.
        if repo.find_branch(name, BranchType::Local).is_ok() {
            Plan::Args(vec!["switch".into(), "--".into(), name.into()])
        } else if repo.find_branch(name, BranchType::Remote).is_ok() {
            let local = name.split_once('/').map(|(_, n)| n).unwrap_or(name);
            if repo.find_branch(local, BranchType::Local).is_ok() {
                Plan::Update(local.to_string())
            } else {
                Plan::Args(vec![
                    "switch".into(),
                    "-c".into(),
                    local.into(),
                    "--track".into(),
                    "--".into(),
                    name.into(),
                ])
            }
        } else if has_remote_branch(state, name) {
            // A bare branch name that only a remote has yet — a review branch
            // fetched a moment ago, say. Git's own guess, a local branch that
            // tracks it, is what the click meant.
            Plan::Args(vec!["switch".into(), "--".into(), name.into()])
        } else {
            // Could be a tag or a raw revision, neither of which is a branch to
            // stand on; let git decide and report.
            Plan::Args(vec![
                "switch".into(),
                "--detach".into(),
                "--".into(),
                name.into(),
            ])
        }
    };

    match plan {
        // A plain switch says nothing. Git's own words on the way out are a
        // running commentary on how the branch stands — "Your branch is behind
        // 'origin/main' by 63 commits", "the upstream is gone" — which is
        // advice for a terminal and, in a window that shows the branch, its
        // remote and the counts between them, something the user is already
        // looking at. Only the switch that did more than switch has anything to
        // add, and `carry` is the one that did.
        Plan::Args(args) => switch(state, name, &args).map(|said| {
            CheckoutOutcome::said(if said.contains(CARRIED) {
                said.trim().to_string()
            } else {
                String::new()
            })
        }),
        Plan::Update(local) => checkout_and_update(state, &local, name),
    }
}

/// Checks out a branch that also lives on a remote and squares the two up.
///
/// The plain reading of "check out origin/main" is: put me on main, as the
/// remote has it. So the local branch is checked out and, when the remote is
/// simply ahead, pulled up to it — a fast-forward of a branch with nothing of
/// its own, which cannot lose anything. A branch that also has commits of its
/// own is a real fork in the road, and settings decide what happens then:
/// rebase, merge, ask, or leave it alone.
fn checkout_and_update(
    state: &AppState,
    local: &str,
    remote_ref: &str,
) -> Result<CheckoutOutcome, String> {
    let (ahead, behind, tracks) = {
        let repo = state.repo()?;
        let branch = repo.find_branch(local, BranchType::Local).map_err(err)?;
        let local_oid = branch
            .get()
            .target()
            .ok_or_else(|| format!("{local} has no commit"))?;
        let remote_oid = repo
            .find_branch(remote_ref, BranchType::Remote)
            .map_err(err)?
            .get()
            .target()
            .ok_or_else(|| format!("{remote_ref} has no commit"))?;
        let tracks = branch
            .upstream()
            .ok()
            .and_then(|up| up.name().ok().flatten().map(String::from));
        let (ahead, behind) = repo
            .graph_ahead_behind(local_oid, remote_oid)
            .map_err(err)?;
        (ahead, behind, tracks)
    };

    // A branch that tracks a different remote is not this one's to move:
    // checking out fork/main must not quietly pull the fork into a main that
    // belongs to origin.
    if tracks.as_deref().is_some_and(|up| up != remote_ref) {
        let said = switch_to(state, local)?;
        return Ok(CheckoutOutcome::said(format!(
            "{said} — it tracks {}, so nothing was pulled from {remote_ref}",
            tracks.unwrap_or_default()
        )));
    }

    // A branch that has never been told what it tracks gets told now: it and
    // the remote branch share a name, the click said they belong together, and
    // the ahead/behind counts everything else shows need the link.
    let linked = tracks.is_none();
    if linked {
        let path = state.path()?;
        git_cmd::run_checked(
            &path,
            &[
                "branch",
                &format!("--set-upstream-to={remote_ref}"),
                END_OF_OPTIONS,
                local,
            ],
        )?;
    }

    let standing = journal::current_branch(state).as_deref() == Some(local);
    let mut outcome = if behind == 0 {
        let said = if standing {
            format!("{local} is")
        } else {
            format!("{} — it is", switch_to(state, local)?)
        };
        CheckoutOutcome::said(match ahead {
            0 => format!("{said} up to date with {remote_ref}"),
            n => format!(
                "{said} {n} {} ahead of {remote_ref} — nothing to pull",
                commits(n)
            ),
        })
    } else if ahead == 0 {
        fast_forward_to(state, local, remote_ref, behind, standing)?
    } else {
        reconcile(state, local, remote_ref, ahead, behind, standing)?
    };

    if linked {
        outcome.message = format!("{} ({local} now tracks {remote_ref})", outcome.message);
    }
    Ok(outcome)
}

/// Switches to a local branch by name, with the usual carrying of open work.
///
/// Git's own stdout is dropped rather than passed along: it likes to say how
/// the branch stands against its upstream, and the caller here is about to
/// change exactly that.
fn switch_to(state: &AppState, local: &str) -> Result<String, String> {
    let args = vec!["switch".to_string(), "--".to_string(), local.to_string()];
    let said = switch(state, local, &args)?;
    Ok(if said.contains(CARRIED) {
        said.trim().to_string()
    } else {
        format!("Switched to {local}")
    })
}

/// Moves a local branch that is strictly behind its remote up to it, standing
/// on it at the end.
///
/// From another branch, the ref is moved first — `git fetch . remote:local`
/// touches nothing but the ref and refuses anything that is not a
/// fast-forward, so even a wrong ancestry answer above could not cost anything
/// — and the switch that follows lands straight on the updated branch. Already
/// standing on it, the update is `merge --ff-only`, with the open work carried
/// on git's own `--autostash`.
fn fast_forward_to(
    state: &AppState,
    local: &str,
    remote_ref: &str,
    behind: usize,
    standing: bool,
) -> Result<CheckoutOutcome, String> {
    let path = state.path()?;
    let before = local_oid(state, local);

    let base = if standing {
        git_cmd::run_checked(
            &path,
            &["merge", "--ff-only", "--autostash", "--", remote_ref],
        )?;
        format!("Pulled {behind} {}", commits(behind))
    } else {
        git_cmd::run_checked(
            &path,
            &["fetch", ".", "--", &format!("{remote_ref}:{local}")],
        )?;
        let said = switch_to(state, local).map_err(|error| {
            format!("{local} was brought up to date with {remote_ref}, but switching to it did not work.\n{error}")
        })?;
        format!("{said} and pulled {behind} {}", commits(behind))
    };

    journal::record(
        state,
        "pull",
        format!("Update {local} to {remote_ref}"),
        Some(local.to_string()),
        before,
        local_oid(state, local),
        Mode::Hard,
        true,
    );

    Ok(CheckoutOutcome::said(format!("{base} from {remote_ref}")))
}

/// The checkout of a branch that has moved on while its remote did too.
///
/// Settings own the answer. `rebase` and `merge` do it on the spot, through
/// the same paths the toolbar uses, so a conflict is reported and resolved the
/// same way. `ask` hands the question back for the window to put up, and
/// `leave` only names the state — for whoever wants the old behaviour back,
/// one word at a time.
fn reconcile(
    state: &AppState,
    local: &str,
    remote_ref: &str,
    ahead: usize,
    behind: usize,
    standing: bool,
) -> Result<CheckoutOutcome, String> {
    let base = if standing {
        local.to_string()
    } else {
        format!("{} — it", switch_to(state, local)?)
    };
    let stand = format!("{ahead} {} of yours, {behind} of theirs", commits(ahead));

    match state.config().global.diverged_checkout.as_str() {
        "rebase" => {
            let outcome = remote::rebase(state, remote_ref)?;
            Ok(CheckoutOutcome::said(if outcome.ok {
                format!(
                    "{base} had diverged from {remote_ref} ({stand}), so yours were rebased on top"
                )
            } else {
                format!("{base} has diverged from {remote_ref}. {}", outcome.message)
            }))
        }
        "merge" => {
            let outcome = remote::merge(state, remote_ref, false)?;
            Ok(CheckoutOutcome::said(if outcome.ok {
                format!("{base} had diverged from {remote_ref} ({stand}), so {remote_ref} was merged in")
            } else {
                format!("{base} has diverged from {remote_ref}. {}", outcome.message)
            }))
        }
        "leave" => Ok(CheckoutOutcome::said(format!(
            "{base} and {remote_ref} have diverged ({stand}) — left as they are"
        ))),
        _ => Ok(CheckoutOutcome {
            message: format!("{base} and {remote_ref} have diverged ({stand})"),
            diverged: Some(Diverged {
                branch: local.to_string(),
                upstream: remote_ref.to_string(),
                ahead,
                behind,
            }),
        }),
    }
}

/// Where a local branch points, as an owned string; `None` when it is gone.
fn local_oid(state: &AppState, name: &str) -> Option<String> {
    let repo = state.repo().ok()?;
    let found = repo.find_branch(name, BranchType::Local).ok()?;
    found.get().target().map(|oid| oid.to_string())
}

fn commits(n: usize) -> &'static str {
    if n == 1 {
        "commit"
    } else {
        "commits"
    }
}

/// Creates a local branch following a remote one and switches to it.
///
/// `checkout` does this for a name it recognises as remote-tracking; this is
/// for the caller that has just fetched the remote branch and knows what the
/// local one should be called, which is not always the last path segment.
pub fn checkout_tracking(state: &AppState, local: &str, tracking: &str) -> Result<String, String> {
    let args = vec![
        "switch".to_string(),
        "-c".to_string(),
        local.to_string(),
        "--track".to_string(),
        "--".to_string(),
        tracking.to_string(),
    ];
    switch(state, local, &args)
}

/// Creates a local branch at a revision and switches to it, for commits that
/// arrived without a branch to hang them on.
pub fn checkout_at(state: &AppState, local: &str, revision: &str) -> Result<String, String> {
    // A raw commit has nothing to track, but `branch.autoSetupMerge=always`
    // would still go looking; saying so keeps the answer the same everywhere.
    let args = vec![
        "switch".to_string(),
        "-c".to_string(),
        local.to_string(),
        "--no-track".to_string(),
        "--".to_string(),
        revision.to_string(),
    ];
    switch(state, local, &args)
}

/// Runs a prepared checkout, bringing the uncommitted work along if it has to.
fn switch(state: &AppState, name: &str, args: &[String]) -> Result<String, String> {
    let path = state.path()?;
    let borrowed: Vec<&str> = args.iter().map(|s| s.as_str()).collect();

    // Try the switch as it is first. Git carries uncommitted edits across a
    // branch change whenever they do not collide with what that change touches,
    // and that is the common case — stashing every time churns the working tree,
    // loses the staged/unstaged split, and risks a conflicted pop for nothing.
    let out = match git_cmd::run_checked(&path, &borrowed) {
        Ok(message) => message,
        Err(error) if !refused_over_local_changes(&error) => return Err(error),
        // The edits are in the way of the switch. Try to bring them along, and
        // say what is in the way only if that could not be done.
        Err(error) => carry(state, name, &borrowed, &error)?,
    };

    // Not recorded in the history. Undo is for the things you did not mean to
    // do — a commit, an amend, a reset, a pull that rewound the branch — and
    // switching branches is neither hard to spot nor hard to reverse. It only
    // filled the list, pushing the steps worth undoing off the end of it.
    Ok(out)
}

/// What `carry` answers when it worked — recognised by `switch_to`, which
/// keeps the sentence but replaces everything git says about a branch it is
/// about to move.
const CARRIED: &str = "bringing your changes with you";

/// Switches with the uncommitted work set down and picked back up again.
///
/// Git refuses a switch whenever a file you have changed differs between the
/// two branches, which is a stricter test than whether the change would
/// actually collide: nine times in ten the edit is nowhere near what the
/// branches disagree about, and a stash, a switch and a three-way apply carry
/// it across without a murmur. This is that, tried in the background.
///
/// What makes it safe to try is that it puts everything back when it does not
/// work. The stash is applied rather than popped, so the work is still in it
/// while the apply is being judged; a conflict means the working tree is reset,
/// the old branch is checked out, the stash goes back on it, and the user is
/// told what git said in the first place. Nobody is left standing in a
/// half-applied stash on a branch they did not ask to be on.
fn carry(state: &AppState, name: &str, args: &[&str], refusal: &str) -> Result<String, String> {
    // The setting says "stash and restore around branch switches and pulls".
    // Off means the user wants to be told, not helped.
    if !state.config().global.auto_stash {
        return Err(in_the_way(name, refusal));
    }
    let root = state.path()?;
    let previous = crate::journal::current_branch(state);
    // Where to put HEAD back if this does not work out. A detached HEAD has no
    // branch to name, so the commit itself is the way back.
    let was: Option<Vec<String>> = match &previous {
        Some(branch) => Some(vec!["switch".into(), "--".into(), branch.clone()]),
        None => crate::journal::head_oid(state)
            .map(|oid| vec!["switch".into(), "--detach".into(), "--".into(), oid]),
    };
    let message = match &previous {
        Some(branch) => format!("{} on {branch}: switching to {name}", work::AUTO_STASH),
        None => format!("{}: switching to {name}", work::AUTO_STASH),
    };

    // Untracked files too: git refuses over those as well, and a switch that
    // left them behind would be a switch that lost them.
    git_cmd::run_checked(
        &root,
        &["stash", "push", "--include-untracked", "-m", &message],
    )
    .map_err(|_| in_the_way(name, refusal))?;

    // Which stash this is, so nothing else that lands on top of it can be
    // dropped by mistake later.
    let held = git_cmd::run_checked(&root, &["rev-parse", "stash@{0}"])
        .map(|out| out.trim().to_string())
        .unwrap_or_default();

    // The switch itself, now that nothing is in its way.
    if git_cmd::run_checked(&root, args).is_err() {
        let _ = git_cmd::run_checked(&root, &["stash", "pop", "--index"]);
        return Err(in_the_way(name, refusal));
    }

    // `apply`, not `pop`: the work stays in the stash until it is clear that it
    // landed. `--index` keeps what was staged staged.
    let landed = git_cmd::run_checked(&root, &["stash", "apply", "--index"]).is_ok()
        // Only the staged/unstaged split could not be restored, which is not
        // worth refusing the switch over. The tree is cleaned first: a failed
        // apply can leave part of itself behind.
        || (unapply(&root, &held) && git_cmd::run_checked(&root, &["stash", "apply"]).is_ok());

    if landed {
        drop_stash(state, &held);
        return Ok(format!("Switched to {name}, {CARRIED}"));
    }

    // It would have conflicted. Put everything back exactly as it was: the
    // tree, then the branch, then the work on top of it.
    unapply(&root, &held);
    if let Some(back) = &was {
        let back: Vec<&str> = back.iter().map(String::as_str).collect();
        let _ = git_cmd::run_checked(&root, &back);
    }
    if git_cmd::run_checked(&root, &["stash", "pop", "--index"]).is_err()
        && git_cmd::run_checked(&root, &["stash", "pop"]).is_err()
    {
        return Err(format!(
            "Switching to {name} would have conflicted with your changes, and putting them back \
             afterwards did not work either. They are safe in the stash, at the top of the list."
        ));
    }
    Err(in_the_way(name, refusal))
}

/// Takes a half-applied stash back off the tree.
///
/// `reset --hard` puts the tracked files back and leaves untracked ones where
/// they are — and an apply that stopped part-way has often already written the
/// stash's untracked files before it stopped. They are copies of what the
/// stash still holds (the push that made it took the originals off the disk),
/// and left in place they make the next apply, or the pop that puts everything
/// back, refuse over files that "already exist". So they go too: only the
/// paths the stash carries, named literally, and nothing else in the tree.
fn unapply(root: &std::path::Path, held: &str) -> bool {
    if git_cmd::run_checked(root, &["reset", "--hard", "HEAD"]).is_err() {
        return false;
    }
    // A stash made with `--include-untracked` keeps those files in a third
    // parent; one made without has no such parent and nothing to clean.
    let Ok(listed) = git_cmd::run_checked(
        root,
        &["ls-tree", "-r", "--name-only", &format!("{held}^3")],
    ) else {
        return true;
    };
    let paths: Vec<String> = listed
        .lines()
        .filter(|line| !line.is_empty())
        .map(|path| format!(":(literal){path}"))
        .collect();
    if paths.is_empty() {
        return true;
    }
    let mut args = vec!["clean", "-f", "-d", "--"];
    args.extend(paths.iter().map(String::as_str));
    git_cmd::run_checked(root, &args).is_ok()
}

/// Removes the stash this made, wherever it has ended up in the list.
///
/// It has to go: a switch that carried the work across leaves a stash holding a
/// copy of changes that are now in the working tree, and a morning of hopping
/// between branches would leave a list of them. It is found by its commit id
/// rather than dropped off the top, because anything could have added a stash
/// in between — the user, another window, a terminal — and dropping the top of
/// the list without looking is how a tool eats work nobody asked it to touch.
fn drop_stash(state: &AppState, held: &str) {
    if held.is_empty() {
        return;
    }
    let Ok(root) = state.path() else { return };
    let Some(at) = crate::journal::stash_index(state, held) else {
        return;
    };
    let _ = git_cmd::run_checked(&root, &["stash", "drop", &format!("stash@{{{at}}}")]);
}

/// Whether a name is already a branch here.
pub fn has_local_branch(state: &AppState, name: &str) -> bool {
    state
        .repo()
        .map(|repo| repo.find_branch(name, BranchType::Local).is_ok())
        .unwrap_or(false)
}

/// Whether any remote this clone knows carries a branch by this name.
pub fn has_remote_branch(state: &AppState, name: &str) -> bool {
    let Ok(repo) = state.repo() else {
        return false;
    };
    let Ok(list) = repo.branches(Some(BranchType::Remote)) else {
        return false;
    };
    let mut found = false;
    for (branch, _) in list.flatten() {
        let matches = branch
            .name()
            .ok()
            .flatten()
            .and_then(|full| full.split_once('/').map(|(_, rest)| rest == name))
            .unwrap_or(false);
        if matches {
            found = true;
            break;
        }
    }
    found
}

/// What a local branch tracks, as `remote/branch`.
pub fn upstream_of(state: &AppState, name: &str) -> Option<String> {
    let repo = state.repo().ok()?;
    let branch = repo.find_branch(name, BranchType::Local).ok()?;
    let upstream = branch.upstream().ok()?;
    upstream.name().ok().flatten().map(|s| s.to_string())
}

/// What a local branch is set to follow, read from its config rather than by
/// looking the ref up: the remote, and the branch's name *on that remote*.
///
/// The two differ more often than it seems. `alice-main` tracking
/// `alice/main` is called `main` over there, and a push that assumed the
/// local name made a new `alice-main` on Alice's remote. And the config
/// outlives the ref: after a merged branch is deleted on the remote and
/// pruned here, this still answers where it used to go.
pub fn configured_upstream(repo: &Repository, branch: &str) -> Option<(String, String)> {
    follows(&repo.config().ok()?.snapshot().ok()?, branch)
}

/// [`configured_upstream`] out of a config already read, for a caller that asks it of every
/// branch: reading the config again for each was most of what listing them cost.
fn follows(config: &git2::Config, branch: &str) -> Option<(String, String)> {
    let remote = config.get_string(&format!("branch.{branch}.remote")).ok()?;
    let merge = config.get_string(&format!("branch.{branch}.merge")).ok()?;
    let merge = merge
        .strip_prefix("refs/heads/")
        .unwrap_or(&merge)
        .to_string();
    (!remote.is_empty() && !merge.is_empty()).then_some((remote, merge))
}

/// `origin` and `feature` as the remote-tracking name git shows,
/// `origin/feature`. An upstream on `.` is a local branch and keeps its name.
fn tracking_name(remote: &str, merge: &str) -> String {
    if remote == "." {
        merge.to_string()
    } else {
        format!("{remote}/{merge}")
    }
}

/// Whether a revision is already in this clone's object store.
pub fn has_commit(state: &AppState, revision: &str) -> bool {
    state
        .repo()
        .map(|repo| repo.revparse_single(revision).is_ok())
        .unwrap_or(false)
}

/// Whether git turned a checkout down because uncommitted work was in the way,
/// as opposed to failing for some other reason. Only the first is worth
/// stashing and retrying for.
fn refused_over_local_changes(error: &str) -> bool {
    error.contains("would be overwritten by checkout")
        || error.contains("Please commit your changes or stash them")
        || error.contains("would be overwritten by merge")
}

/// The refusal, in terms of the files rather than of git's plumbing.
///
/// Git names the files it would have overwritten in the middle of a paragraph
/// about merging and stashing. The files are the useful part — they are what
/// has to be dealt with — so they are counted, listed, and followed by the
/// three things that deal with them.
fn in_the_way(name: &str, error: &str) -> String {
    let files: Vec<&str> = error
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("error:")
                && !line.starts_with("Please")
                && !line.starts_with("Aborting")
                && !line.starts_with("fatal:")
                && !line.starts_with("warning:")
        })
        .collect();

    if files.is_empty() {
        return format!(
            "Cannot switch to {name}: your open changes are in the way. Commit, stash, or \
             discard them first."
        );
    }

    let count = files.len();
    let listed = if count > 6 {
        format!("{}\n…and {} more", files[..6].join("\n"), count - 6)
    } else {
        files.join("\n")
    };
    format!(
        "Cannot switch to {name}: {count} {} would be overwritten.\n{listed}\nCommit, stash, or \
         discard your changes first.",
        if count == 1 { "file" } else { "files" }
    )
}

/// Creates a branch, and checks it out when asked to, carrying open work
/// across the way a checkout does.
///
/// The new branch tracks nothing, unless it is being made from a remote
/// branch of the same name — `feature` from `origin/feature` is the remote
/// branch checked out by another route. Left to itself, git's
/// `branch.autoSetupMerge` makes a branch started from `origin/main` track
/// `origin/main`: its Push then went to main, its ahead and behind were
/// counted against main, and its Pull pulled main. A branch started from
/// somewhere is not a copy of it.
pub fn create_branch(
    state: &AppState,
    name: &str,
    start: Option<&str>,
    checkout: bool,
) -> Result<String, String> {
    let path = state.path()?;
    let track = start.is_some_and(|start| same_name_on_a_remote(state, name, start));
    let track_flag = if track { "--track" } else { "--no-track" };
    // `switch -c` ends its options at `--`, so a start point named like a flag
    // is still a start point. Plain `branch` has no such grammar — a `--`
    // there is read as a bogus second start point — hence `--end-of-options`.
    let carried = if checkout {
        let mut args: Vec<String> = vec![
            "switch".into(),
            "-c".into(),
            name.into(),
            track_flag.into(),
            "--".into(),
        ];
        if let Some(start) = start {
            args.push(start.into());
        }
        switch(state, name, &args)?.contains(CARRIED)
    } else {
        let mut args: Vec<&str> = vec!["branch", track_flag, END_OF_OPTIONS, name];
        if let Some(start) = start {
            args.push(start);
        }
        git_cmd::run_checked(&path, &args)?;
        false
    };
    // `git switch -c` says "Switched to a new branch" on stderr, so its stdout
    // is empty on success. Say it ourselves rather than hand back nothing.
    let mut said = match (checkout, start) {
        (true, Some(start)) => format!("Created {name} from {start} and checked it out"),
        (true, None) => format!("Created {name} and checked it out"),
        (false, Some(start)) => format!("Created {name} from {start}"),
        (false, None) => format!("Created {name}"),
    };
    if track {
        said = format!("{said}, tracking {}", start.unwrap_or_default());
    }
    if carried {
        said = format!("{said}, {CARRIED}");
    }
    Ok(said)
}

/// `start` is a remote-tracking branch called `name` on its remote.
fn same_name_on_a_remote(state: &AppState, name: &str, start: &str) -> bool {
    let Ok(repo) = state.repo() else {
        return false;
    };
    if repo.find_branch(start, BranchType::Remote).is_err() {
        return false;
    }
    remote_part(&repo, start).is_some_and(|(_, branch)| branch == name)
}

/// `origin/feature/x` split into the remote and the branch on it, by the
/// remotes this clone actually has — a remote is allowed a slash in its name,
/// and the first slash is not always the one between the two.
pub fn remote_part(repo: &Repository, tracking: &str) -> Option<(String, String)> {
    let remotes = repo.remotes().ok()?;
    remotes
        .iter()
        .flatten()
        .filter_map(|remote| {
            tracking
                .strip_prefix(remote)
                .and_then(|rest| rest.strip_prefix('/'))
                .filter(|branch| !branch.is_empty())
                .map(|branch| (remote.to_string(), branch.to_string()))
        })
        // The longest remote name that fits, so `a/b` wins over `a`.
        .max_by_key(|(remote, _)| remote.len())
}

/// Starts new work: the trunk as the remote has it right now, a branch off it
/// that tracks nothing, and open changes carried over.
///
/// `from` is a remote branch to start from instead of the trunk. Either way
/// its remote is fetched first, so "from main" means the main everybody else
/// is on rather than whatever this clone last saw. A fetch that fails —
/// offline, a key not loaded — is said, and the branch is made from what is
/// here: starting from slightly old work is not worth refusing over.
pub fn start_work(state: &AppState, name: &str, from: Option<&str>) -> Result<String, String> {
    let from = match from {
        Some(from) => from.to_string(),
        None => trunk_target(state)
            .ok_or_else(|| "There is no main branch here to start from".to_string())?,
    };
    if has_local_branch(state, name) {
        return Err(format!("There is already a branch called {name}"));
    }
    let remote = {
        let repo = state.repo()?;
        remote_part(&repo, &from)
            .filter(|_| repo.find_branch(&from, BranchType::Remote).is_ok())
            .map(|(remote, _)| remote)
    };
    let mut note = String::new();
    if let Some(remote) = &remote {
        let failed = match remote::fetch(state, Some(remote)) {
            Ok(out) if out.ok => None,
            Ok(out) => Some(out.stderr.trim().to_string()),
            Err(error) => Some(error),
        };
        if let Some(why) = failed {
            note = format!(
                "\nCould not fetch {remote}, so it starts from what was already here: {why}"
            );
        }
    }
    let args: Vec<String> = vec![
        "switch".into(),
        "-c".into(),
        name.into(),
        "--no-track".into(),
        "--".into(),
        from.clone(),
    ];
    let said = switch(state, name, &args)?;
    let carried = if said.contains(CARRIED) {
        format!(", {CARRIED}")
    } else {
        String::new()
    };
    Ok(format!("Started {name} from {from}{carried}{note}"))
}

/// What new work starts from and is brought up to date with: the trunk as its
/// remote has it — `origin/main` rather than a local `main` that may be weeks
/// behind. A trunk with no copy on any remote is its own answer.
pub fn trunk_target(state: &AppState) -> Option<String> {
    let trunk = {
        let repo = state.repo().ok()?;
        let trunk = trunk_of(&repo)?;
        let Ok(local) = repo.find_branch(&trunk, BranchType::Local) else {
            // Already a remote-tracking name.
            return Some(trunk);
        };
        if let Some(up) = local
            .upstream()
            .ok()
            .and_then(|up| up.name().ok().flatten().map(String::from))
        {
            return Some(up);
        }
        trunk
    };
    // A local trunk that was never told what it tracks still has a copy under
    // the same name on the repository's own remote, most of the time.
    if let Some(primary) = remote::primary(state) {
        let candidate = format!("{primary}/{trunk}");
        let repo = state.repo().ok()?;
        if repo.find_branch(&candidate, BranchType::Remote).is_ok() {
            return Some(candidate);
        }
    }
    Some(trunk)
}

/// A copy of the branch on a remote, and what deleting it there would cost.
#[derive(Clone, Debug, Serialize)]
pub struct RemoteCopy {
    /// Full remote-tracking name, e.g. `origin/feature`.
    pub name: String,
    pub remote: String,
    /// Commits on the remote copy that the branch you are on cannot reach.
    /// These are the ones a remote delete strands, and no reflog here brings
    /// them back for anyone else — this is the number that matters most.
    pub unmerged: usize,
}

/// The branch a repository is organised around.
///
/// "Is this branch safe to delete?" is really "does the line everything ends up
/// on already hold this work?", and the branch you happen to be standing on is
/// not that line. Neither is a branch like `staging` that holds every commit
/// today and gets reset tomorrow — which is exactly the case that read as safe
/// when the answer was worked out from whatever could reach the tip.
#[derive(Debug, Serialize, Clone)]
pub struct Trunk {
    /// The ref the comparison uses: a local branch where there is one, else a
    /// remote-tracking copy. `None` when the repository has neither.
    pub name: Option<String>,
    /// True when this repository was told which branch it is, rather than the
    /// usual names being tried in turn.
    pub chosen: bool,
}

/// Where the choice is kept: the repository's own git config, so it survives a
/// profile switch, travels with the clone, and can be read and changed with
/// `git config gitnoob.trunk` by somebody who would rather do that.
const TRUNK_KEY: &str = "gitnoob.trunk";

/// Whether a ref exists here, by either of the names a branch answers to.
fn ref_exists(repo: &Repository, name: &str) -> bool {
    repo.find_branch(name, BranchType::Local).is_ok()
        || repo.find_branch(name, BranchType::Remote).is_ok()
}

pub fn trunk(state: &AppState) -> Trunk {
    let Ok(repo) = state.repo() else {
        return Trunk {
            name: None,
            chosen: false,
        };
    };
    match chosen_trunk(&repo) {
        Some(name) => Trunk {
            name: Some(name),
            chosen: true,
        },
        None => Trunk {
            name: trunk_of(&repo),
            chosen: false,
        },
    }
}

/// What this repository was told its trunk is, when it still names something
/// real. A branch that has since been deleted falls back rather than measuring
/// everything against nothing.
fn chosen_trunk(repo: &Repository) -> Option<String> {
    let chosen = repo.config().ok()?.get_string(TRUNK_KEY).ok()?;
    let chosen = chosen.trim();
    (!chosen.is_empty() && ref_exists(repo, chosen)).then(|| chosen.to_string())
}

/// The branch this repository is organised around: the one it was told about,
/// else the usual names, local first — a clone that has never checked the
/// default branch out still has `origin/main` to measure against. `None` when
/// there is nothing of the kind.
///
/// This is what the graph anchors its leftmost column to, so the answer here
/// and the answer the sidebar compares branches against are one answer.
pub fn trunk_of(repo: &Repository) -> Option<String> {
    if let Some(chosen) = chosen_trunk(repo) {
        return Some(chosen);
    }
    // The remote's own default branch, as the clone recorded it. A repository
    // whose default is `develop` keeps a `main` around as often as not, and
    // guessing by name measured every branch against the wrong one.
    if let Some(default) = remote_default(repo) {
        return Some(default);
    }
    ["main", "master", "origin/main", "origin/master"]
        .into_iter()
        .find(|name| ref_exists(repo, name))
        .map(str::to_string)
}

/// The branch `origin/HEAD` points at, by its local name when there is a local
/// branch of that name and as `origin/<name>` otherwise.
///
/// Only `origin`: a clone writes its HEAD, while a fork added to look at a
/// review may have one of its own that says nothing about this repository.
///
/// Only while `origin/<name>` itself still exists. Git before 2.48 never
/// rewrites `origin/HEAD` on a fetch, so a project that renamed `master` to
/// `main` leaves it naming a remote branch that `--prune` took away — and a
/// stale local `master` beside it would otherwise be chosen over the live
/// `main` for good.
fn remote_default(repo: &Repository) -> Option<String> {
    let head = repo.find_reference("refs/remotes/origin/HEAD").ok()?;
    let target = head.symbolic_target()?.to_string();
    let branch = target.strip_prefix("refs/remotes/origin/")?;
    if branch.is_empty() || branch == "HEAD" {
        return None;
    }
    let remote = format!("origin/{branch}");
    repo.find_branch(&remote, BranchType::Remote).ok()?;
    if repo.find_branch(branch, BranchType::Local).is_ok() {
        return Some(branch.to_string());
    }
    Some(remote)
}

/// Names the branch this repository is organised around, or forgets the name
/// when given nothing, which puts the usual guesses back.
pub fn set_trunk(state: &AppState, name: Option<&str>) -> Result<String, String> {
    let path = state.path()?;
    let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) else {
        // `--unset` on a key that is not there exits 5; there is nothing wrong
        // with clearing a choice that was never made.
        let _ = git_cmd::run(&path, &["config", "--local", "--unset", TRUNK_KEY]);
        return Ok("Main branch back to whichever of main and master exists".to_string());
    };
    let repo = state.repo()?;
    if !ref_exists(&repo, name) {
        return Err(format!("No branch named {name}"));
    }
    git_cmd::run_checked(&path, &["config", "--local", TRUNK_KEY, name])?;
    Ok(format!("{name} is now this repository's main branch"))
}

/// What deleting a branch would cost, so the question can be asked properly.
#[derive(Clone, Debug, Serialize)]
pub struct BranchDeletion {
    pub name: String,
    /// Checked out. Git refuses to delete this one, and so do we.
    pub is_head: bool,
    /// Reachable from HEAD, so the branch you are on already holds every commit.
    pub merged: bool,
    /// The branch HEAD is on, so the answer can say what "merged" was measured
    /// against. `None` on a detached HEAD, where there is no branch to name.
    pub head: Option<String>,
    /// Other local branches that can also reach the tip. A branch merged into
    /// `develop` while you stand on `main` is not lost either, and saying
    /// "reachable from nothing" about it would be a lie. It is not a promise
    /// of safety either: `staging` holds everything until the day it is reset.
    pub also_on: Vec<String>,
    /// The branch everything below was measured against — the repository's
    /// trunk, or HEAD when it has no trunk to speak of.
    pub against: Option<String>,
    /// The trunk already holds every commit on this branch. This, rather than
    /// `merged`, is the question worth answering: whether the work has landed
    /// where work lands.
    pub trunk_holds: bool,
    /// Commits on this branch that `against` cannot reach: what a local delete
    /// would actually cost, when it costs anything.
    pub only_here: usize,
    pub upstream: Option<String>,
    /// Commits on this branch that its upstream does not have.
    pub unpushed: usize,
    /// The copy on the remote this branch belongs to — the only remote a
    /// delete is ever offered for.
    pub remote: Option<RemoteCopy>,
    /// Copies on any other remote: forks, mirrors, a colleague's clone. Named
    /// so nothing comes as a surprise, never deleted from here.
    pub other_remotes: Vec<String>,
    /// How the work reached the trunk when it did: `merged` for an ancestor,
    /// `squash` or `rebase` for copies a forge made on its way in. `None`
    /// while the trunk does not hold it.
    pub landed: Option<String>,
    /// The upstream this branch was set to follow, when that ref has gone.
    pub gone: Option<String>,
}

/// The commits "has this landed?" is measured against: the trunk as it is
/// here, and the trunk as its remote has it.
///
/// A local `main` is only as current as the last time somebody pulled it, and
/// a branch merged on GitHub this morning is in `origin/main` long before it
/// is in that. Measured against the local one alone, it read as "commits left
/// with no branch" and asked for a forced delete. Each comes with the name to
/// say it was measured against.
pub fn trunk_tips(repo: &Repository, trunk: &str) -> Vec<(String, git2::Oid)> {
    let mut tips = Vec::new();
    if let Ok(local) = repo.find_branch(trunk, BranchType::Local) {
        if let Some(oid) = local.get().target() {
            tips.push((trunk.to_string(), oid));
        }
        if let Ok(up) = local.upstream() {
            if let (Some(name), Some(oid)) = (up.name().ok().flatten(), up.get().target()) {
                tips.push((name.to_string(), oid));
            }
        }
    } else if let Ok(remote) = repo.find_branch(trunk, BranchType::Remote) {
        if let Some(oid) = remote.get().target() {
            tips.push((trunk.to_string(), oid));
        }
    }
    tips
}

/// Whether `oid` has landed on any of `tips`, and where and how: an ancestor
/// first, since that is proof by history, and copies by patch-id after.
fn landing(
    repo: &Repository,
    oid: git2::Oid,
    tips: &[(String, git2::Oid)],
) -> Option<(String, &'static str)> {
    for (name, tip) in tips {
        if *tip == oid || repo.graph_descendant_of(*tip, oid).unwrap_or(false) {
            return Some((name.clone(), "merged"));
        }
    }
    // The remote's copy first: that is where a forge's squash lands.
    for (name, tip) in tips.iter().rev() {
        match crate::graph::carried(repo, oid, *tip) {
            Some(crate::graph::Carried::Squash) => return Some((name.clone(), "squash")),
            Some(crate::graph::Carried::Rebase) => return Some((name.clone(), "rebase")),
            None => {}
        }
    }
    None
}

pub fn deletion_preview(state: &AppState, name: &str) -> Result<BranchDeletion, String> {
    let path = state.path()?;
    let repo = state.repo()?;
    let branch = repo
        .find_branch(name, BranchType::Local)
        .map_err(|_| format!("No local branch named {name}"))?;
    let oid = branch
        .get()
        .target()
        .ok_or_else(|| format!("Branch {name} has no commit"))?;

    let head_ref = repo.head().ok();
    let head_oid = head_ref.as_ref().and_then(|h| h.target());
    let detached = repo.head_detached().unwrap_or(false);
    let head = head_ref
        .as_ref()
        .filter(|_| !detached)
        .and_then(|h| h.shorthand().map(String::from));

    // Merged means HEAD can already reach it, which is the question `git
    // branch -d` asks and so decides whether deleting needs forcing.
    let merged = match head_oid {
        Some(head_oid) => {
            head_oid == oid || repo.graph_descendant_of(head_oid, oid).unwrap_or(false)
        }
        None => false,
    };

    // Whether the work has landed is a question about the trunk, not about
    // wherever you happen to be standing. Falling back to HEAD only when the
    // repository has no trunk at all keeps an answer for the odd clone that
    // has neither main nor master.
    let trunk = trunk(state);
    let mut tips = trunk
        .name
        .as_deref()
        .map(|name| trunk_tips(&repo, name))
        .unwrap_or_default();
    if tips.is_empty() {
        if let Some(head_oid) = head_oid {
            tips.push((head.clone().unwrap_or_else(|| "HEAD".to_string()), head_oid));
        }
    }
    let landed = landing(&repo, oid, &tips);
    // The name of whichever tip holds it, so "merged into origin/main" says
    // where it was found when the local main has not caught up yet.
    let against = landed
        .as_ref()
        .map(|(name, _)| name.clone())
        .or_else(|| trunk.name.clone())
        .or_else(|| head.clone());
    let trunk_holds = landed.is_some();

    // The other local branches holding this history. `git branch --contains`
    // answers in one walk what a descendant check per branch would pay for
    // several times over, and it is the same question git itself asks.
    let also_on = git_cmd::run_checked(
        &path,
        &[
            "branch",
            "--contains",
            &oid.to_string(),
            "--format=%(refname:short)",
        ],
    )
    .map(|raw| {
        raw.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            // A detached HEAD is listed as "(HEAD detached at abc1234)", which
            // is not a branch anybody can be told to look at.
            .filter(|line| !line.starts_with('('))
            // Not the branch itself, and not the trunk — the trunk is the
            // answer above, and repeating it here says nothing new. The branch
            // you are standing on stays in: now that landing is judged against
            // the trunk, HEAD holding the work is the same weak evidence as any
            // other branch holding it, and leaving it out of the list would
            // hide the very branch the reader is looking at.
            .filter(|line| *line != name && Some(*line) != trunk.name.as_deref())
            .map(String::from)
            .collect()
    })
    .unwrap_or_default();

    // What this branch holds that the trunk does not. `trunk_holds` is the same
    // question asked as a yes or no; this is the number to put in the warning.
    // Copies by patch-id cost nothing to lose: the work is on the trunk under
    // other ids. Otherwise it is the fewest any of the trunk's tips is missing.
    let only_here = if landed.is_some() {
        0
    } else {
        tips.iter()
            .filter_map(|(_, tip)| repo.graph_ahead_behind(oid, *tip).ok())
            .map(|(ahead, _)| ahead)
            .min()
            .unwrap_or(0)
    };
    let gone = if branch.upstream().is_err() {
        configured_upstream(&repo, name).map(|(remote, merge)| tracking_name(&remote, &merge))
    } else {
        None
    };

    let upstream_ref = branch.upstream().ok();
    let upstream = upstream_ref
        .as_ref()
        .and_then(|u| u.name().ok().flatten().map(|s| s.to_string()));
    let unpushed = upstream_ref
        .as_ref()
        .and_then(|u| u.get().target())
        .and_then(|up| repo.graph_ahead_behind(oid, up).ok())
        .map(|(ahead, _)| ahead)
        .unwrap_or(0);

    // The remote this branch belongs to: the one it tracks, else the one the
    // repository is really about. Copies on any other remote are somebody
    // else's to delete.
    let home = upstream
        .as_ref()
        .and_then(|full| full.split_once('/').map(|(remote, _)| remote.to_string()))
        .or_else(|| remote::primary(state));

    let mut remote = None;
    let mut other_remotes = Vec::new();
    if let Ok(list) = repo.branches(Some(BranchType::Remote)) {
        for entry in list.flatten() {
            let (remote_branch, _) = entry;
            let Some(full) = remote_branch.name().ok().flatten() else {
                continue;
            };
            if full.ends_with("/HEAD") {
                continue;
            }
            let Some((host, rest)) = full.split_once('/') else {
                continue;
            };
            if rest != name {
                continue;
            }
            if Some(host) == home.as_deref() {
                // What the remote holds that the trunk cannot reach: the same
                // yardstick the local half uses, so the two halves of the
                // answer agree with each other.
                let unmerged = match remote_branch.get().target() {
                    Some(remote_oid) if landing(&repo, remote_oid, &tips).is_none() => tips
                        .iter()
                        .map(|(_, tip)| *tip)
                        .chain(tips.is_empty().then_some(oid))
                        .filter_map(|base| repo.graph_ahead_behind(base, remote_oid).ok())
                        .map(|(_, behind)| behind)
                        .min()
                        .unwrap_or(0),
                    _ => 0,
                };
                remote = Some(RemoteCopy {
                    name: full.to_string(),
                    remote: host.to_string(),
                    unmerged,
                });
            } else {
                other_remotes.push(full.to_string());
            }
        }
    }
    other_remotes.sort();

    Ok(BranchDeletion {
        name: name.to_string(),
        // By name, not by commit: another branch can sit on the same commit as
        // HEAD without being the one checked out.
        is_head: !detached && head.as_deref() == Some(name),
        merged,
        head,
        also_on,
        against,
        trunk_holds,
        only_here,
        upstream,
        unpushed,
        remote,
        other_remotes,
        landed: landed.map(|(_, how)| how.to_string()),
        gone,
    })
}

pub fn delete_branch(state: &AppState, name: &str, force: bool) -> Result<String, String> {
    let path = state.path()?;
    let flag = if force { "-D" } else { "-d" };
    // Read before it goes: where it pointed and what it tracked are what
    // undoing the deletion puts back.
    let snapshot = journal::snapshot_branch(&path, name);
    let said = git_cmd::run_checked(&path, &["branch", flag, END_OF_OPTIONS, name])?;
    if let Some(snapshot) = snapshot {
        journal::record_branch_deleted(state, &path, snapshot);
    }
    Ok(said)
}

fn err(e: git2::Error) -> String {
    e.message().to_string()
}

pub fn rename_branch(state: &AppState, from: &str, to: &str) -> Result<String, String> {
    let root = state.path()?;
    // On a case-insensitive filesystem (the default on macOS and Windows) git
    // refuses a rename that changes only the letter case of a branch name: its
    // "already exists" check finds the very branch being renamed. Going through
    // a temporary name sidesteps it. HEAD follows the branch through both hops,
    // so the checked-out branch ends up on the new name either way.
    if from != to && from.eq_ignore_ascii_case(to) {
        let repo = state.repo()?;
        let mut suffix = 0;
        let temp = loop {
            let candidate = if suffix == 0 {
                format!("renaming-{to}")
            } else {
                format!("renaming-{to}-{suffix}")
            };
            if repo.find_branch(&candidate, BranchType::Local).is_err() {
                break candidate;
            }
            suffix += 1;
        };
        git_cmd::run_checked(&root, &["branch", "-m", END_OF_OPTIONS, from, &temp])?;
        git_cmd::run_checked(&root, &["branch", "-m", END_OF_OPTIONS, &temp, to])?;
    } else {
        git_cmd::run_checked(&root, &["branch", "-m", END_OF_OPTIONS, from, to])?;
    }
    Ok(format!("Renamed {from} to {to}"))
}

/// Points a local branch at a remote-tracking branch.
pub fn set_upstream(state: &AppState, branch: &str, upstream: &str) -> Result<String, String> {
    let root = state.path()?;
    git_cmd::run_checked(
        &root,
        &[
            "branch",
            &format!("--set-upstream-to={upstream}"),
            END_OF_OPTIONS,
            branch,
        ],
    )?;
    Ok(format!("{branch} now tracks {upstream}"))
}

pub fn unset_upstream(state: &AppState, branch: &str) -> Result<String, String> {
    let root = state.path()?;
    git_cmd::run_checked(
        &root,
        &["branch", "--unset-upstream", END_OF_OPTIONS, branch],
    )?;
    Ok(format!("{branch} no longer tracks anything"))
}

/// Local branches whose upstream has disappeared from the remote.
///
/// After a fetch with prune this is the list of branches whose work has almost
/// certainly been merged and deleted server-side — the tidy-up nobody
/// remembers to do.
pub fn stale_branches(state: &AppState) -> Result<Vec<String>, String> {
    let root = state.path()?;
    let raw = git_cmd::run_checked(
        &root,
        &["branch", "--format=%(refname:short)%00%(upstream:track)"],
    )?;
    Ok(raw
        .lines()
        .filter_map(|line| {
            let (name, track) = line.split_once('\0')?;
            // git spells a vanished upstream "[gone]".
            track.contains("gone").then(|| name.to_string())
        })
        .collect())
}

/// A local branch that looks finished, and why.
#[derive(Serialize, Debug, Clone)]
pub struct Tidy {
    pub name: String,
    pub oid: String,
    /// `merged` (an ancestor of the trunk, brought in by a merge), `squash`
    /// or `rebase` (copies of its work are on the trunk), or `gone` (its
    /// upstream was deleted, and nothing here proves the work landed).
    pub reason: String,
    /// The trunk ref the work was found on, e.g. `origin/main`.
    pub into: Option<String>,
    /// The upstream it followed, when that has been deleted on the remote.
    pub gone: Option<String>,
    /// Deleting it loses nothing: the work is on the trunk by history or by
    /// patch. Only these are ticked to begin with.
    pub proven: bool,
}

/// The local branches worth tidying away after a fetch.
///
/// Never the branch you are on, never one checked out in another worktree,
/// never the trunk or another local copy of it. A branch that is merely an
/// ancestor of the trunk's own line is left out as well: that is where a
/// branch made from main this morning sits until its first commit, and a
/// branch with nothing on it yet is not finished. One brought in by a merge
/// commit, or squashed or rebased in by a forge, is.
pub fn tidy_candidates(state: &AppState) -> Result<Vec<Tidy>, String> {
    let checked_out: std::collections::HashSet<String> = crate::worktree::list(state)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|tree| tree.branch)
        .collect();
    let repo = state.repo()?;
    let head = journal::current_branch(state);
    let Some(trunk) = trunk_of(&repo) else {
        return Ok(Vec::new());
    };
    let tips = trunk_tips(&repo, &trunk);
    if tips.is_empty() {
        return Ok(Vec::new());
    }

    let mut found = Vec::new();
    for entry in repo.branches(Some(BranchType::Local)).map_err(err)? {
        let (branch, _) = entry.map_err(err)?;
        let Some(name) = branch.name().ok().flatten().map(String::from) else {
            continue;
        };
        let Some(oid) = branch.get().target() else {
            continue;
        };
        if name == trunk || Some(&name) == head.as_ref() || checked_out.contains(&name) {
            continue;
        }
        let upstream = branch
            .upstream()
            .ok()
            .and_then(|up| up.name().ok().flatten().map(String::from));
        // Another local branch following the trunk is a copy of it, not work.
        if upstream
            .as_ref()
            .is_some_and(|up| tips.iter().any(|(tip, _)| tip == up))
        {
            continue;
        }
        let gone = if upstream.is_none() {
            configured_upstream(&repo, &name).map(|(remote, merge)| tracking_name(&remote, &merge))
        } else {
            None
        };

        let tidy = |reason: &str, into: Option<String>, proven: bool| Tidy {
            name: name.clone(),
            oid: oid.to_string(),
            reason: reason.to_string(),
            into,
            gone: gone.clone(),
            proven,
        };
        match landing(&repo, oid, &tips) {
            Some((into, "merged")) => {
                let tip = tips
                    .iter()
                    .find(|(name, _)| *name == into)
                    .map(|(_, tip)| *tip);
                let merged_in = tip.is_some_and(|tip| !on_first_parent_line(&repo, oid, tip));
                if gone.is_some() || merged_in {
                    found.push(tidy("merged", Some(into), true));
                }
            }
            Some((into, how)) => found.push(tidy(how, Some(into), true)),
            None if gone.is_some() => found.push(tidy("gone", None, false)),
            None => {}
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

/// Whether `oid` is on `tip`'s own line — reached by first parents alone —
/// rather than brought in from the side by a merge.
///
/// Walked back by date and only so far. Running out of road says "on the
/// line", which leaves the branch off the tidy list: a branch not offered is
/// the cheap mistake.
fn on_first_parent_line(repo: &Repository, oid: git2::Oid, tip: git2::Oid) -> bool {
    let Ok(target) = repo.find_commit(oid) else {
        return true;
    };
    // A day of slack for clocks that disagree between machines.
    let floor = target.time().seconds() - 86_400;
    let mut at = tip;
    for _ in 0..20_000 {
        if at == oid {
            return true;
        }
        let Ok(commit) = repo.find_commit(at) else {
            return true;
        };
        if commit.time().seconds() < floor {
            return false;
        }
        match commit.parent_id(0) {
            Ok(parent) => at = parent,
            Err(_) => return false,
        }
    }
    true
}

/// A branch taken away by [`delete_branches`], with what it takes to put it
/// back exactly: where it pointed and what it followed.
#[derive(Serialize, serde::Deserialize, Debug, Clone)]
pub struct Removed {
    pub name: String,
    pub oid: String,
    pub remote: Option<String>,
    pub merge: Option<String>,
}

/// A branch to delete, with the commit it pointed at when the list was shown.
#[derive(Serialize, serde::Deserialize, Debug, Clone)]
pub struct Doomed {
    pub name: String,
    pub oid: String,
}

#[derive(Clone, Serialize, Debug)]
pub struct Removal {
    pub removed: Vec<Removed>,
    /// One line per branch that was refused, and why.
    pub refused: Vec<String>,
    /// The undo step that puts them all back, for the notice's Undo.
    pub step: Option<usize>,
}

/// Deletes local branches, each only while it still points where the list
/// that offered it said.
///
/// By commit rather than by name: a branch that moved after the list was
/// read — a commit in a terminal, a pull in another window — holds work the
/// list never showed, and `git branch -D` would have taken it with it. That
/// one is refused instead.
///
/// The whole batch is one step in the undo history, and its id is handed back
/// so the notice that says what went can offer Undo through the history
/// itself. The branch you are on and any branch checked out in another
/// worktree are refused — git refuses those too, but saying so here keeps one
/// refusal from stopping the rest.
pub fn delete_branches(state: &AppState, branches: &[Doomed]) -> Result<Removal, String> {
    let path = state.path()?;
    let checked_out: std::collections::HashSet<String> = crate::worktree::list(state)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|tree| tree.branch)
        .collect();
    let head = journal::branch_at(&path);
    let repo = Repository::open(&path).map_err(err)?;
    let mut removed = Vec::new();
    let mut refused = Vec::new();
    let mut snapshots = Vec::new();
    for Doomed { name, oid: shown } in branches {
        if Some(name) == head.as_ref() {
            refused.push(format!("{name}: you are on it"));
            continue;
        }
        if checked_out.contains(name) {
            refused.push(format!("{name}: checked out in another worktree"));
            continue;
        }
        let Ok(branch) = repo.find_branch(name, BranchType::Local) else {
            refused.push(format!("{name}: no such branch"));
            continue;
        };
        let Some(oid) = branch.get().target() else {
            refused.push(format!("{name}: points at nothing"));
            continue;
        };
        if oid.to_string() != *shown {
            refused.push(format!(
                "{name}: it has moved since the list was read, so it was left alone"
            ));
            continue;
        }
        let upstream = configured_upstream(&repo, name);
        let record = Removed {
            name: name.clone(),
            oid: oid.to_string(),
            remote: upstream.as_ref().map(|(remote, _)| remote.clone()),
            merge: upstream.map(|(_, merge)| merge),
        };
        let Some(snapshot) = journal::snapshot_branch(&path, name) else {
            refused.push(format!("{name}: no such branch"));
            continue;
        };
        match journal::delete_branch_at(&path, name, shown, &format!("tidy away {name}")) {
            Ok(()) => {
                snapshots.push(snapshot);
                removed.push(record);
            }
            Err(error) => refused.push(format!("{name}: {error}")),
        }
    }
    let step = journal::record_branches_deleted(state, &path, snapshots);
    Ok(Removal {
        removed,
        refused,
        step,
    })
}

/// Adds a pattern to the repository's `.gitignore`, creating it if needed.
/// The rule that ignores this one file or folder and nothing else.
///
/// It starts at the top of the repository: `build/` on its own ignores every folder of that name.
/// And the signs a pattern gives a meaning are taken as they are, or a page called `[id].vue`
/// got a rule that matches `i.vue` and `d.vue`.
pub fn ignore_rule(path: &str, folder: bool) -> String {
    let mut rule = String::from("/");
    for sign in path.trim_matches('/').chars() {
        if matches!(sign, '\\' | '*' | '?' | '[') {
            rule.push('\\');
        }
        rule.push(sign);
    }
    if folder {
        rule.push('/');
    } else if let Some(name) = rule.strip_suffix(' ') {
        // A space at the end is dropped unless it is escaped.
        rule = format!("{name}\\ ");
    }
    rule
}

pub fn add_to_gitignore(state: &AppState, pattern: &str) -> Result<String, String> {
    add_ignore_rule(state, pattern, false)
}

/// Adds a pattern to the root `.gitignore`, or with `local` to
/// `.git/info/exclude`, which is never committed and so ignores the file on
/// this machine only. Shared by every worktree, so it is the common git
/// directory's.
pub fn add_ignore_rule(state: &AppState, pattern: &str, local: bool) -> Result<String, String> {
    let root = state.path()?;
    let pattern = pattern.trim_end_matches(['\r', '\n']);
    if pattern.trim().is_empty() || pattern.contains('\n') {
        return Err("An ignore rule is one line".to_string());
    }
    let (file, name) = if local {
        let repo = git2::Repository::open(&root).map_err(|e| e.message().to_string())?;
        let info = repo.commondir().join("info");
        std::fs::create_dir_all(&info).map_err(|e| format!("Could not make .git/info: {e}"))?;
        (info.join("exclude"), ".git/info/exclude")
    } else {
        (root.join(".gitignore"), ".gitignore")
    };
    let mut text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        // Written back as if it had been empty, the rules already in it would be gone.
        Err(e) => return Err(format!("Could not read {name}: {e}")),
    };

    if text
        .lines()
        .any(|line| line.trim_end_matches('\r') == pattern)
    {
        return Ok(format!("{pattern} is already in {name}"));
    }
    if !text.is_empty() && !text.ends_with('\n') {
        // Kept in the file's own line endings.
        text.push_str(if text.contains("\r\n") { "\r\n" } else { "\n" });
    }
    text.push_str(pattern);
    text.push_str(if text.contains("\r\n") { "\r\n" } else { "\n" });
    std::fs::write(&file, text).map_err(|e| format!("Could not write {name}: {e}"))?;
    Ok(format!("Added {pattern} to {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// A repository of its own, with somewhere to push to, removed when the
    /// test ends.
    struct Sandbox {
        root: PathBuf,
        work: PathBuf,
        state: AppState,
    }

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "gitnoob-refs-{tag}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();

            let server = root.join("server.git");
            run(&root, &["init", "--quiet", "--bare", "server.git"]);
            let work = root.join("work");
            std::fs::create_dir_all(&work).unwrap();
            run(&work, &["init", "--quiet", "--initial-branch=main"]);
            run(&work, &["config", "user.email", "test@example.com"]);
            run(&work, &["config", "user.name", "Test"]);
            run(
                &work,
                &["remote", "add", "origin", server.to_str().unwrap()],
            );

            let state = AppState::new(root.join("config"));
            state.set_path(work.clone());
            let sandbox = Sandbox { root, work, state };
            sandbox.commit("first");
            run(&sandbox.work, &["push", "--quiet", "-u", "origin", "main"]);
            sandbox
        }

        fn git(&self, args: &[&str]) -> String {
            run(&self.work, args)
        }

        /// A commit on whatever is checked out, with content nobody else will
        /// write, so no two commits share an oid.
        fn commit(&self, message: &str) -> String {
            let file = self.work.join("log.txt");
            let mut text = std::fs::read_to_string(&file).unwrap_or_default();
            text.push_str(message);
            text.push('\n');
            std::fs::write(&file, text).unwrap();
            self.git(&["add", "-A"]);
            self.git(&["commit", "--quiet", "-m", message]);
            self.git(&["rev-parse", "HEAD"]).trim().to_string()
        }

        /// A second clone, for the commits somebody else pushes.
        fn elsewhere(&self, branch: &str, message: &str) {
            let other = self.root.join("other");
            if !other.exists() {
                run(
                    &self.root,
                    &[
                        "clone",
                        "--quiet",
                        self.root.join("server.git").to_str().unwrap(),
                        "other",
                    ],
                );
                run(&other, &["config", "user.email", "them@example.com"]);
                run(&other, &["config", "user.name", "Them"]);
            }
            run(&other, &["checkout", "--quiet", branch]);
            let file = other.join("log.txt");
            let mut text = std::fs::read_to_string(&file).unwrap_or_default();
            text.push_str(message);
            text.push('\n');
            std::fs::write(&file, text).unwrap();
            run(&other, &["add", "-A"]);
            run(&other, &["commit", "--quiet", "-m", message]);
            run(&other, &["push", "--quiet", "origin", branch]);
            self.git(&["fetch", "--quiet", "origin"]);
        }

        fn preview(&self, name: &str) -> BranchDeletion {
            deletion_preview(&self.state, name).unwrap()
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap_or_else(|e| panic!("git {args:?}: {e}"));
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    #[test]
    fn a_merged_branch_is_merged_however_far_ahead_of_its_upstream_it_is() {
        let sandbox = Sandbox::new("merged-unpushed");
        sandbox.git(&["checkout", "--quiet", "-b", "feature"]);
        sandbox.git(&["push", "--quiet", "-u", "origin", "feature"]);
        sandbox.commit("work nobody has pushed");
        sandbox.git(&["checkout", "--quiet", "main"]);
        sandbox.git(&["merge", "--quiet", "--no-ff", "-m", "merge", "feature"]);

        let preview = sandbox.preview("feature");
        // The commit is on main. That it never reached origin/feature costs
        // nothing, and the old wording called it lost.
        assert!(preview.merged);
        assert_eq!(preview.unpushed, 1);
        assert_eq!(preview.only_here, 0, "main holds the commit");
        assert_eq!(preview.head.as_deref(), Some("main"));
    }

    #[test]
    fn an_unmerged_branch_that_is_fully_pushed_still_names_its_upstream() {
        let sandbox = Sandbox::new("unmerged-pushed");
        sandbox.git(&["checkout", "--quiet", "-b", "feature"]);
        sandbox.commit("work");
        sandbox.git(&["push", "--quiet", "-u", "origin", "feature"]);
        sandbox.git(&["checkout", "--quiet", "main"]);

        let preview = sandbox.preview("feature");
        assert!(!preview.merged);
        // Nothing is ahead of the upstream, so the remote holds every commit —
        // the opposite of "no upstream holding a copy".
        assert_eq!(preview.unpushed, 0);
        assert_eq!(preview.only_here, 1);
        assert_eq!(preview.upstream.as_deref(), Some("origin/feature"));
        assert_eq!(preview.remote.as_ref().map(|r| r.unmerged), Some(1));
    }

    #[test]
    fn commits_only_on_the_remote_are_counted_even_when_the_local_branch_is_merged() {
        let sandbox = Sandbox::new("remote-ahead");
        sandbox.git(&["checkout", "--quiet", "-b", "feature"]);
        sandbox.commit("work");
        sandbox.git(&["push", "--quiet", "-u", "origin", "feature"]);
        sandbox.git(&["checkout", "--quiet", "main"]);
        sandbox.git(&["merge", "--quiet", "--no-ff", "-m", "merge", "feature"]);
        // Somebody pushes to the branch after it was merged here.
        sandbox.elsewhere("feature", "their later work");

        let preview = sandbox.preview("feature");
        assert!(preview.merged);
        assert_eq!(preview.unpushed, 0);
        // Deleting on the remote would strand this one, and the local half of
        // the answer says nothing about it.
        let remote = preview.remote.expect("origin has a copy");
        assert_eq!(remote.name, "origin/feature");
        assert_eq!(remote.unmerged, 1);
    }

    #[test]
    fn a_branch_merged_into_another_local_branch_says_which_one() {
        let sandbox = Sandbox::new("also-on");
        sandbox.git(&["checkout", "--quiet", "-b", "feature"]);
        sandbox.commit("work");
        sandbox.git(&["checkout", "--quiet", "-b", "develop"]);
        sandbox.git(&["checkout", "--quiet", "main"]);

        let preview = sandbox.preview("feature");
        assert!(!preview.merged, "main cannot reach it");
        assert_eq!(preview.only_here, 1);
        assert_eq!(preview.also_on, vec!["develop".to_string()]);
    }

    #[test]
    fn copies_on_other_remotes_are_named_but_not_the_one_offered() {
        let sandbox = Sandbox::new("fork");
        let fork = sandbox.root.join("fork.git");
        run(&sandbox.root, &["init", "--quiet", "--bare", "fork.git"]);
        sandbox.git(&["remote", "add", "fork", fork.to_str().unwrap()]);
        sandbox.git(&["checkout", "--quiet", "-b", "feature"]);
        sandbox.commit("work");
        sandbox.git(&["push", "--quiet", "-u", "origin", "feature"]);
        sandbox.git(&["push", "--quiet", "fork", "feature"]);
        sandbox.git(&["fetch", "--quiet", "fork"]);
        sandbox.git(&["checkout", "--quiet", "main"]);

        let preview = sandbox.preview("feature");
        assert_eq!(
            preview.remote.as_ref().map(|r| r.remote.as_str()),
            Some("origin"),
            "the branch's own remote, never the fork"
        );
        assert_eq!(preview.other_remotes, vec!["fork/feature".to_string()]);
    }

    #[test]
    fn the_checked_out_branch_is_marked_as_such() {
        let sandbox = Sandbox::new("head");
        sandbox.git(&["checkout", "--quiet", "-b", "feature"]);

        assert!(sandbox.preview("feature").is_head);
        assert!(!sandbox.preview("main").is_head);
    }
}
