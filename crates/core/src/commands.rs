//! The window's command surface: every `#[tauri::command]` the Tauri app had
//! in `src-tauri/src/lib.rs`, as a plain blocking function with the same name
//! and the same behaviour.
//!
//! Each takes the state first, pinned to the repository the call is for
//! (`AppState::pinned_to`), and blocks until it is done: call them from a
//! background thread, never from the one that draws. The forge and AI calls
//! drive their futures on [`crate::rt`]. What the Tauri app emitted as events
//! arrives through a callback instead (`search_text`).
//!
//! Left out on purpose: `quit_ready`, `quit_guard` and `quit_heard` (the web
//! page's side of quitting) and the mouse side-button watcher. A native window
//! sees those itself.
use std::path::PathBuf;

use crate::state::{self, AppState};
use crate::{
    ai, avatar, blame, complete, config, conflict, create, diff, edit, editorconfig, fileops,
    files, forge, frameworks, git_cmd, graph, guard, home, identity, image, journal, lfs, rebase,
    recover, refs, remote, review, rewrite, search, sign, ssh, submodule, symbols, update, work,
    worktree,
};

// --- repository -------------------------------------------------------------

/// Opens a repository and, unless told otherwise, records it in the active
/// profile's tab strip.
///
/// `record: false` is for stepping into a submodule: it is a repository of its
/// own and everything below has to point at it, but it is not a project the
/// user opened and it should not turn into a tab of its own or into a recent.
///
/// `replace` names the tab this one takes the place of, for a worktree opened
/// in the tab it was clicked from rather than as a tab of its own.
///
/// Unlike the Tauri command this neither watches the folder nor starts the
/// symbol index: the window's `Project` does both for every open tab. `state`
/// is pointed at the repository (`set_path`), and the answer's `path` is the
/// work tree root the window should key the tab on.
pub fn open_repo(
    state: &AppState,
    path: String,
    record: Option<bool>,
    replace: Option<String>,
) -> Result<refs::RepoInfo, String> {
    let root = state::discover_workdir(&PathBuf::from(&path))?;
    let recorded = root.to_string_lossy().into_owned();
    let name = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| recorded.clone());

    state.set_path(root.clone());
    if record.unwrap_or(true) {
        state.update_config(|config| {
            if let Some(profile) = config.active_mut() {
                config::place_tab(profile, &recorded, &name, replace.as_deref());
                config::remember_recent(profile, &recorded, &name);
                profile.active_project = Some(recorded.clone());
            }
        })?;
    }
    // Described through a copy pinned to the root, so a caller sharing
    // `state` with other tabs cannot move it half-way.
    refs::describe(&state.pinned_to(root))
}

/// Everything the home tab draws: the projects, and a year of your commits.
///
/// One command rather than one per repository: it is a handful of `git log`
/// runs either way, and doing them together keeps the page from drawing itself
/// forty times as they land.
pub fn home_summary(state: &AppState) -> Result<home::HomeSummary, String> {
    home::summary(state)
}

/// The repository named on the command line, if any: `gitnoob /path/to/repo`.
pub fn startup_repo() -> Option<String> {
    std::env::args()
        .skip(1)
        // Skip anything that looks like a flag; only a bare path names a repo.
        .find(|arg| !arg.starts_with('-'))
}

/// Clones a repository into a folder named after it.
///
/// A clone is the slowest thing the app does; call it from a background
/// thread like everything here. Being a git CLI run, the profile's key and the machine's credential helper are
/// already in force.
pub fn clone_repo(url: String, parent: String) -> Result<create::NewRepo, String> {
    let parent = PathBuf::from(&parent);
    if !parent.is_dir() {
        return Err(format!("{} is not a folder", parent.display()));
    }
    create::clone(&url, &parent)
}

/// Creates a new repository with a first commit and a starter `.gitignore`,
/// committing as the active profile where one has an identity.
pub fn init_repo(
    state: &AppState,
    name: String,
    parent: String,
) -> Result<create::NewRepo, String> {
    let identity = state.config().active().and_then(|profile| {
        let name = profile.git_name.clone().filter(|s| !s.trim().is_empty());
        let email = profile.git_email.clone().filter(|s| !s.trim().is_empty());
        Some((name?, email?))
    });
    let parent = PathBuf::from(&parent);
    if !parent.is_dir() {
        return Err(format!("{} is not a folder", parent.display()));
    }
    create::init(&parent, &name, identity)
}

pub fn repo_info(state: &AppState) -> Result<refs::RepoInfo, String> {
    refs::describe(state)
}

pub fn ref_tree(state: &AppState) -> Result<refs::RefTree, String> {
    refs::tree(state)
}

pub fn working_status(state: &AppState) -> Result<refs::WorkingStatus, String> {
    refs::status_counted(state)
}

// --- history ----------------------------------------------------------------

pub fn commit_graph(
    state: &AppState,
    limit: Option<usize>,
    solo: Option<Vec<String>>,
) -> Result<graph::GraphPage, String> {
    let fallback = state.config().global.graph_page_size;
    graph::soloed(state, limit.unwrap_or(fallback), &solo.unwrap_or_default())
}

pub fn commit_detail(state: &AppState, oid: String) -> Result<diff::CommitDetail, String> {
    diff::commit_detail(state, &oid)
}

pub fn commit_file_diff(
    state: &AppState,
    oid: String,
    path: String,
) -> Result<diff::FileDiff, String> {
    diff::commit_file_diff(state, &oid, &path)
}

pub fn working_file_diff(
    state: &AppState,
    path: String,
    side: diff::Side,
) -> Result<diff::FileDiff, String> {
    diff::working_file_diff(state, &path, side)
}

/// A working-tree file against the last commit, for the editor's change bars.
pub fn head_file_diff(state: &AppState, path: String) -> Result<diff::FileDiff, String> {
    diff::head_file_diff(state, &path)
}

/// The whole file, for the view that shows the changes in place rather than
/// pulled out into hunks.
pub fn file_text(
    state: &AppState,
    path: String,
    commit: Option<String>,
    side: Option<diff::Side>,
) -> Result<String, String> {
    diff::file_text(
        state,
        &path,
        commit.as_deref(),
        matches!(side, Some(diff::Side::Staged)),
    )
}

// --- the files in the work tree -------------------------------------------

/// What is directly inside one folder of the work tree, `""` for the root.
/// Ignored entries are flagged rather than left out.
pub fn list_dir(state: &AppState, path: String) -> Result<Vec<files::Entry>, String> {
    files::list_dir(state, &path)
}

/// Class, function and method names matching `query`, for the search
/// window's Symbols mode.
pub fn find_symbols(
    state: &AppState,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<symbols::FoundSymbol>, String> {
    symbols::find_symbols(state, &query, limit.unwrap_or(60))
}

/// An image's bytes and sniffed type, from the work tree or a blob.
pub fn image_read(
    state: &AppState,
    path: String,
    source: image::Source,
    commit: Option<String>,
) -> Result<image::ImageRead, String> {
    image::image_read(state, &path, source, commit.as_deref())
}

/// What `.editorconfig` says about indenting this file, if anything.
pub fn indent_config(state: &AppState, path: String) -> Result<editorconfig::Indent, String> {
    editorconfig::indent_for(state, &path)
}

/// Whether git ignores this path.
pub fn path_ignored(state: &AppState, path: String) -> Result<bool, String> {
    files::path_ignored(state, &path)
}

/// Opens a work-tree file in the desktop's default app for it.
pub fn open_default(state: &AppState, path: String) -> Result<(), String> {
    files::open_default(state, &path)
}

/// Files whose path fuzzily matches `query`, best first. `request` goes up
/// with every call, and an older call still running gives up.
///
/// `also` are paths the window ranks first (recently opened, changed): they
/// are matched too and kept even when they fall outside `limit`. `folders`
/// lists the folders whose own name matches as well, for the window's finder.
#[allow(clippy::too_many_arguments)]
pub fn find_files(
    state: &AppState,
    query: String,
    limit: Option<usize>,
    request: Option<u64>,
    also: Option<Vec<String>>,
    dependencies: Option<bool>,
    ignored: Option<bool>,
    folders: Option<bool>,
) -> Result<Vec<files::Found>, String> {
    let root = state.path()?;
    files::find_paths(
        &root,
        &query,
        limit.unwrap_or(200),
        request.unwrap_or(0),
        &also.unwrap_or_default(),
        dependencies.unwrap_or(false),
        ignored.unwrap_or(false),
        folders.unwrap_or(false),
    )
}

/// Searches inside the files of the work tree. Returns at once; what is found
/// arrives through `on_event` from a thread of its own, a file at a time
/// (`search::Event::Hits`), and `search::Event::Done` ends it. A newer
/// `request` for the same work tree stops an older search.
pub fn search_text(
    state: &AppState,
    query: String,
    options: search::SearchOptions,
    request: u64,
    on_event: impl Fn(search::Event) + Send + 'static,
) -> Result<(), String> {
    let root = state.path()?;
    search::claim(&root, request);
    let changed = if options.changed_only {
        Some(search::changed_paths(state)?)
    } else {
        None
    };
    std::thread::spawn(move || {
        search::search(&root, &query, &options, request, changed, |event| on_event(event));
    });
    Ok(())
}

/// Lists the ignored files and the dependencies ahead of the first search
/// that wants them, on a thread of its own: the search window asks when it
/// opens, so typing does not wait on the walk.
pub fn search_prepare(
    state: &AppState,
    ignored: Option<bool>,
    dependencies: Option<bool>,
) -> Result<(), String> {
    let root = state.path()?;
    std::thread::spawn(move || {
        if ignored.unwrap_or(false) {
            let _ = files::ignored_files(&root);
        }
        if dependencies.unwrap_or(false) {
            let _ = files::dependency_files(&root);
        }
    });
    Ok(())
}

/// One file's hits for the search window's query, after it was edited.
pub fn search_file(
    state: &AppState,
    path: String,
    query: String,
    options: search::SearchOptions,
) -> Result<Vec<search::LineHit>, String> {
    let root = state.path()?;
    search::search_file(&root, &path, &query, &options)
}

/// The framework the open repository uses, for the chip in the title bar;
/// `None` when there is none.
pub fn framework_info(state: &AppState) -> Result<Option<frameworks::FrameworkInfo>, String> {
    Ok(frameworks::info(state))
}

/// Where a ⌘-click on a framework token (a class in XML, a template, a
/// view name) leads. `None` leaves the click to the language's own rules.
pub fn framework_links(
    state: &AppState,
    path: String,
    offset: u32,
    text: Option<String>,
) -> Result<Option<frameworks::Links>, String> {
    frameworks::links_at(state, &path, offset, text.as_deref())
}

/// The `use` line a PHP class picked from the list needs, and where.
pub fn complete_import(
    state: &AppState,
    path: String,
    text: String,
    class_path: String,
    name: String,
) -> Result<Option<complete::Insert>, String> {
    let root = state.path()?;
    Ok({
        complete::complete_import(&root, &path, &text, &class_path, &name)
    })
}

/// "3 usages" over each definition in a file.
pub fn usage_counts(
    state: &AppState,
    path: String,
    text: Option<String>,
) -> Result<Vec<symbols::Lens>, String> {
    symbols::usage_counts(state, &path, text.as_deref())
}

/// A file for the editor: its text in `\n`, the hash a save has to name, how
/// it is written, and why it is read-only when it is.
pub fn read_file(state: &AppState, path: String) -> Result<edit::FileRead, String> {
    edit::read_file(state, &path)
}

/// Saves the editor's text over a file, refused with a `Conflict` when the
/// file is no longer the one `expected_hash` names. Returns the new hash.
/// `eol` and `bom` say how to write a file that is not on disk any more.
pub fn write_file(
    state: &AppState,
    path: String,
    text: String,
    expected_hash: Option<String>,
    eol: Option<String>,
    bom: Option<bool>,
) -> Result<String, String> {
    let new_shape = eol.map(|eol| (eol == "crlf", bom.unwrap_or(false)));
    edit::write_file(state, &path, &text, expected_hash.as_deref(), new_shape)
}

// --- branches ---------------------------------------------------------------

pub fn checkout(state: &AppState, name: String) -> Result<refs::CheckoutOutcome, String> {
    refs::checkout(state, &name)
}

pub fn create_branch(
    state: &AppState,
    name: String,
    start: Option<String>,
    checkout: Option<bool>,
) -> Result<String, String> {
    refs::create_branch(state, &name, start.as_deref(), checkout.unwrap_or(true))
}

/// How far back a commit sits in the graph's walk, so a page big enough to
/// hold its row can be asked for.
pub fn commit_depth(
    state: &AppState,
    oid: String,
    solo: Option<Vec<String>>,
) -> Result<Option<usize>, String> {
    graph::depth(state, &oid, &solo.unwrap_or_default())
}

/// Checks out the branch a review was opened from, adding the fork it lives
/// in as a remote when that is what standing on those commits takes.
pub fn checkout_review(state: &AppState, review: review::ReviewTarget) -> Result<String, String> {
    review::checkout(state, review)
}

/// The branch this repository is organised around, which is what "has this
/// work landed?" is really asking about.
pub fn trunk_branch(state: &AppState) -> refs::Trunk {
    refs::trunk(state)
}

/// Names that branch, or forgets the name when given nothing.
pub fn set_trunk_branch(state: &AppState, name: Option<String>) -> Result<String, String> {
    refs::set_trunk(state, name.as_deref())
}

/// What deleting a branch would cost, read before the question is asked.
pub fn delete_branch_preview(
    state: &AppState,
    name: String,
) -> Result<refs::BranchDeletion, String> {
    refs::deletion_preview(state, &name)
}

pub fn delete_branch(
    state: &AppState,
    name: String,
    force: Option<bool>,
) -> Result<String, String> {
    refs::delete_branch(state, &name, force.unwrap_or(false))
}

pub fn rename_branch(state: &AppState, from: String, to: String) -> Result<String, String> {
    refs::rename_branch(state, &from, &to)
}

pub fn set_upstream(state: &AppState, branch: String, upstream: String) -> Result<String, String> {
    refs::set_upstream(state, &branch, &upstream)
}

pub fn unset_upstream(state: &AppState, branch: String) -> Result<String, String> {
    refs::unset_upstream(state, &branch)
}

/// Local branches whose upstream is gone, i.e. safe to tidy away.
pub fn stale_branches(state: &AppState) -> Result<Vec<String>, String> {
    refs::stale_branches(state)
}

// --- worktrees ---------------------------------------------------------------

/// Every folder this repository is checked out into.
pub fn worktree_list(state: &AppState) -> Result<Vec<worktree::Worktree>, String> {
    worktree::list(state)
}

/// Checks a branch out into a new folder, creating it from a remote-tracking
/// ref when `track` names one.
pub fn worktree_add(
    state: &AppState,
    path: String,
    branch: String,
    track: Option<String>,
) -> Result<String, String> {
    worktree::add(state, &path, &branch, track.as_deref())
}

/// Removes a worktree; `force` throws its uncommitted work away too.
pub fn worktree_remove(
    state: &AppState,
    path: String,
    force: Option<bool>,
) -> Result<String, String> {
    worktree::remove(state, &path, force.unwrap_or(false))
}

/// The other worktree that has `branch` checked out, if any.
pub fn worktree_holding(state: &AppState, branch: String) -> Result<Option<worktree::Worktree>, String> {
    worktree::holding(state, &branch)
}

/// Forgets worktrees whose folders are gone.
pub fn worktree_prune(state: &AppState) -> Result<String, String> {
    worktree::prune(state)
}

/// Adds a rule to the root `.gitignore`, or with `local` to
/// `.git/info/exclude`.
pub fn add_to_gitignore(
    state: &AppState,
    pattern: String,
    local: Option<bool>,
) -> Result<String, String> {
    refs::add_ignore_rule(state, &pattern, local.unwrap_or(false))
}

// --- changing the files in the work tree -----------------------------------

/// An empty file, or with `dir` a folder, with any folders on the way.
pub fn create_path(state: &AppState, path: String, dir: Option<bool>) -> Result<String, String> {
    fileops::create(state, &path, dir.unwrap_or(false))
}

/// Renames or moves one path: `git mv` when git tracks it. Answers with the
/// new path.
pub fn rename_path(state: &AppState, from: String, to: String) -> Result<String, String> {
    fileops::rename(state, &from, &to)
}

/// Moves paths into a folder under their own names.
pub fn move_paths(
    state: &AppState,
    paths: Vec<String>,
    dest: String,
) -> Result<fileops::Moved, String> {
    fileops::move_into(state, &paths, &dest)
}

/// Copies paths into a folder; a taken name gets ` copy` added.
pub fn copy_paths(
    state: &AppState,
    paths: Vec<String>,
    dest: String,
) -> Result<Vec<String>, String> {
    fileops::copy_into(state, &paths, &dest)
}

/// Moves files and folders to the Trash, saved for undo first.
pub fn trash_paths(state: &AppState, paths: Vec<String>) -> Result<String, String> {
    fileops::delete(state, &paths, true)
}

/// `git rm --cached`: git stops tracking the paths, which stay on disk.
pub fn untrack_paths(state: &AppState, paths: Vec<String>) -> Result<String, String> {
    fileops::untrack(state, &paths)
}

/// A free name for `name` in the folder `dir`.
pub fn free_name(state: &AppState, dir: String, name: String) -> Result<String, String> {
    fileops::free_name(state, &dir, &name)
}

/// Writes a file dropped in from outside the window. `data` is base64.
pub fn import_file(state: &AppState, path: String, data: String) -> Result<String, String> {
    fileops::import(state, &path, &data)
}

// --- git lfs -----------------------------------------------------------------

/// Whether this repository uses LFS, and whether the tool for it is here.
pub fn lfs_status(state: &AppState) -> Result<lfs::Status, String> {
    lfs::status(state)
}

/// Fetches the real contents of one LFS file, or of every one of them.
pub fn lfs_pull(state: &AppState, path: Option<String>) -> Result<String, String> {
    lfs::pull(state, path.as_deref())
}

// --- interactive rebase -------------------------------------------------------

/// The commits between a chosen one and HEAD, oldest first, for the plan.
pub fn rebase_plan(state: &AppState, onto: String) -> Result<Vec<rebase::Candidate>, String> {
    rebase::plan(state, &onto)
}

/// Runs the plan the window built.
pub fn rebase_start(
    state: &AppState,
    onto: String,
    steps: Vec<rebase::Step>,
) -> Result<String, String> {
    rebase::start(state, &onto, steps)
}

/// Where a rebase has got to, or nothing when none is running.
pub fn rebase_progress(state: &AppState) -> Result<Option<rebase::Progress>, String> {
    rebase::progress(state)
}

pub fn rebase_continue(state: &AppState) -> Result<String, String> {
    rebase::resume(state)
}

pub fn rebase_skip(state: &AppState) -> Result<String, String> {
    rebase::skip(state)
}

pub fn rebase_abort(state: &AppState) -> Result<String, String> {
    rebase::abort(state)
}

/// What a squash of the chosen commits would fold, and what would stop it.
pub fn squash_preview(
    state: &AppState,
    oids: Vec<String>,
) -> Result<rebase::SquashPreview, String> {
    rebase::squash_preview(state, &oids)
}

/// Folds a run of commits into one carrying the message the window collected.
pub fn squash(state: &AppState, oids: Vec<String>, message: String) -> Result<String, String> {
    rebase::squash(state, &oids, &message)
}

/// Gives the commit a stopped rebase is sitting on a new message, and goes on.
pub fn rebase_reword(state: &AppState, message: String) -> Result<String, String> {
    rebase::reword(state, &message)
}

// --- blame and file history --------------------------------------------------

/// Who last touched each line of a file, as runs of consecutive lines.
pub fn blame_file(
    state: &AppState,
    path: String,
    commit: Option<String>,
) -> Result<Vec<blame::BlameRun>, String> {
    blame::of(state, &path, commit.as_deref())
}

/// Every commit that touched a file, newest first, across renames.
pub fn file_history(
    state: &AppState,
    path: String,
    limit: Option<usize>,
    folder: Option<bool>,
) -> Result<Vec<blame::FileCommit>, String> {
    blame::history_of(state, &path, limit.unwrap_or(200), folder.unwrap_or(false))
}

// --- signatures --------------------------------------------------------------

/// What git makes of the signature on every commit of the current page.
///
/// Asked for only while the setting is on: it runs the machine's gpg or
/// ssh-keygen once per commit, which is not a thing to do on every refresh
/// without being told to.
pub fn signature_marks(
    state: &AppState,
    limit: usize,
) -> Result<std::collections::HashMap<String, sign::Mark>, String> {
    if !state.config().global.verify_signatures {
        return Ok(std::collections::HashMap::new());
    }
    sign::marks(state, limit)
}

/// Everything git will say about one commit's signature.
pub fn commit_signature(state: &AppState, oid: String) -> Result<sign::Signature, String> {
    sign::of(state, &oid)
}

/// Whether a commit made in this repository right now would be signed.
pub fn signing_setup(state: &AppState) -> Result<sign::Setup, String> {
    sign::setup(state)
}

// --- submodules --------------------------------------------------------------

/// Every repository kept inside this one.
pub fn submodule_list(state: &AppState) -> Result<Vec<submodule::Submodule>, String> {
    submodule::list(state)
}

/// Clones what is missing and moves each one onto the commit this repository
/// records. Without a path, all of them.
pub fn submodule_update(
    state: &AppState,
    path: Option<String>,
    recursive: Option<bool>,
) -> Result<String, String> {
    submodule::update(state, path.as_deref(), recursive.unwrap_or(false))
}

/// Copies the URLs in `.gitmodules` over the ones each was cloned with.
pub fn submodule_sync(state: &AppState, path: Option<String>) -> Result<String, String> {
    submodule::sync(state, path.as_deref())
}

/// Adds a repository as a submodule, cloning it into `path`.
pub fn submodule_add(state: &AppState, url: String, path: String) -> Result<String, String> {
    submodule::add(state, &url, &path)
}

/// Empties a submodule's folder while leaving it declared.
pub fn submodule_deinit(
    state: &AppState,
    path: String,
    force: Option<bool>,
) -> Result<String, String> {
    submodule::deinit(state, &path, force.unwrap_or(false))
}

/// Takes a submodule out of the working tree, the index and `.gitmodules`.
pub fn submodule_remove(state: &AppState, path: String) -> Result<String, String> {
    submodule::remove(state, &path)
}

/// A git command typed into the log's prompt, run in the open repository.
pub fn run_git(state: &AppState, args: Vec<String>) -> Result<git_cmd::CmdOutput, String> {
    let cwd = state.path()?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git_cmd::run_typed(&cwd, &args)
}

/// The remote a new branch should go to: the one the checked out branch
/// tracks, else `origin`, else the first configured. A fork added to look at a
/// review is never it.
pub fn primary_remote(state: &AppState) -> Option<String> {
    remote::primary(state)
}

pub fn remotes(state: &AppState) -> Result<Vec<String>, String> {
    remote::remotes(state)
}

// --- managing the remotes themselves ----------------------------------------

/// The address a remote fetches from, shown when it is about to be edited.
pub fn remote_url(state: &AppState, remote: String) -> Result<String, String> {
    remote::remote_url(state, &remote)
}

pub fn remote_add(state: &AppState, name: String, url: String) -> Result<String, String> {
    remote::remote_add(state, &name, &url)
}

pub fn remote_set_url(state: &AppState, name: String, url: String) -> Result<String, String> {
    remote::remote_set_url(state, &name, &url)
}

pub fn remote_rename(state: &AppState, from: String, to: String) -> Result<String, String> {
    remote::remote_rename(state, &from, &to)
}

pub fn remote_remove(state: &AppState, name: String) -> Result<String, String> {
    remote::remote_remove(state, &name)
}

pub fn can_fast_forward(state: &AppState, branch: String, onto: String) -> Result<bool, String> {
    remote::can_fast_forward(state, &branch, &onto)
}

/// How two branches stand to each other, so a menu can offer only the moves
/// that would actually do something.
pub fn branch_relation(
    state: &AppState,
    source: String,
    target: String,
) -> Result<remote::BranchRelation, String> {
    remote::relation(state, &source, &target)
}

pub fn delete_remote_branch(
    state: &AppState,
    remote_name: String,
    branch: String,
) -> Result<git_cmd::CmdOutput, String> {
    remote::delete_remote_branch(state, &remote_name, &branch)
}

pub fn push_tag(
    state: &AppState,
    remote_name: String,
    tag: String,
) -> Result<git_cmd::CmdOutput, String> {
    remote::push_tag(state, &remote_name, &tag)
}

pub fn delete_remote_tag(
    state: &AppState,
    remote_name: String,
    tag: String,
) -> Result<git_cmd::CmdOutput, String> {
    remote::delete_remote_tag(state, &remote_name, &tag)
}

pub fn commit_patch(state: &AppState, oid: String) -> Result<String, String> {
    work::commit_patch(state, &oid)
}

pub fn reveal(state: &AppState, path: String) -> Result<(), String> {
    work::reveal(state, &path)
}

// --- working tree -----------------------------------------------------------

pub fn stage(state: &AppState, paths: Vec<String>) -> Result<String, String> {
    work::stage(state, &paths)
}

pub fn stage_all(state: &AppState, expect_staged: Option<bool>) -> Result<String, String> {
    work::stage_all_expecting(state, expect_staged)
}

pub fn unstage(state: &AppState, paths: Vec<String>) -> Result<String, String> {
    work::unstage(state, &paths)
}

pub fn discard(state: &AppState, paths: Vec<String>) -> Result<String, String> {
    work::discard(state, &paths)
}

/// Stage, unstage or discard a single hunk of a file.
pub fn apply_hunk(
    state: &AppState,
    path: String,
    hunk_index: usize,
    action: work::HunkAction,
    lines: Option<work::Lines>,
) -> Result<String, String> {
    work::apply_hunk(state, &path, hunk_index, action, lines)
}

pub fn commit(state: &AppState, message: String, amend: Option<bool>) -> Result<String, String> {
    work::commit(state, &message, amend.unwrap_or(false))
}

/// Commits, and when a hook stops it, says so with what the hook changed.
pub fn commit_attempt(
    state: &AppState,
    message: String,
    amend: Option<bool>,
    no_verify: Option<bool>,
) -> Result<work::CommitAttempt, String> {
    work::commit_attempt(
        state,
        &message,
        amend.unwrap_or(false),
        no_verify.unwrap_or(false),
    )
}

/// What in the staged diff is worth a second look before it is committed.
pub fn commit_guard(state: &AppState, debug: Option<bool>) -> Result<Vec<guard::Finding>, String> {
    guard::scan(state, debug.unwrap_or(false))
}

pub fn amend_draft(state: &AppState) -> Result<work::AmendDraft, String> {
    work::amend_draft(state)
}

pub fn reword_check(state: &AppState, oid: String) -> Result<work::RewordCheck, String> {
    work::reword_check(state, &oid)
}

pub fn reword(state: &AppState, oid: String, message: String) -> Result<String, String> {
    work::reword(state, &oid, &message)
}

pub fn stash_push(
    state: &AppState,
    message: Option<String>,
    include_untracked: Option<bool>,
) -> Result<String, String> {
    work::stash_push(
        state,
        message.as_deref(),
        include_untracked.unwrap_or(true),
    )
}

pub fn stash_pop(state: &AppState, index: usize) -> Result<String, String> {
    work::stash_pop(state, index)
}

pub fn stash_list(state: &AppState) -> Result<Vec<work::StashEntry>, String> {
    work::stash_list(state)
}

pub fn stash_apply(state: &AppState, index: usize) -> Result<String, String> {
    work::stash_apply(state, index)
}

/// Applies several stashes in one go, oldest first, dropping each that goes on
/// cleanly when `drop_after` says to.
pub fn stash_apply_many(
    state: &AppState,
    indexes: Vec<usize>,
    drop_after: Option<bool>,
) -> Result<work::StashRun, String> {
    work::stash_apply_many(state, indexes, drop_after.unwrap_or(false))
}

pub fn stash_drop(state: &AppState, index: usize) -> Result<String, String> {
    work::stash_drop(state, index)
}

/// Gives a stash a new description, leaving it where it is in the list.
pub fn stash_rename(state: &AppState, index: usize, message: String) -> Result<String, String> {
    work::stash_rename(state, index, &message)
}

/// Deletes files git is not tracking.
pub fn delete_untracked(state: &AppState, paths: Vec<String>) -> Result<String, String> {
    work::delete_untracked(state, &paths)
}

pub fn stash_branch(state: &AppState, index: usize, name: String) -> Result<String, String> {
    work::stash_branch(state, index, &name)
}

/// The commit a stash points at, so its diff can be shown like any commit's.
pub fn stash_oid(state: &AppState, index: usize) -> Result<String, String> {
    work::stash_oid(state, index)
}

// --- moving a branch and replaying commits ----------------------------------

pub fn reset_preview(state: &AppState, oid: String) -> Result<work::ResetPreview, String> {
    work::reset_preview(state, &oid)
}

pub fn reset(state: &AppState, oid: String, mode: work::ResetMode) -> Result<String, String> {
    work::reset(state, &oid, mode)
}

pub fn cherry_pick(
    state: &AppState,
    oids: Vec<String>,
    options: Option<work::CherryPickOptions>,
) -> Result<String, String> {
    work::cherry_pick(state, &oids, options.unwrap_or_default())
}

pub fn revert(state: &AppState, oid: String) -> Result<String, String> {
    work::revert(state, &oid)
}

pub fn create_tag(
    state: &AppState,
    name: String,
    oid: String,
    message: Option<String>,
) -> Result<String, String> {
    work::create_tag(state, &name, &oid, message.as_deref())
}

pub fn delete_tag(state: &AppState, name: String) -> Result<String, String> {
    work::delete_tag(state, &name)
}

pub fn commit_message_text(state: &AppState, oid: String) -> Result<String, String> {
    work::commit_message_text(state, &oid)
}

// --- undo and redo ----------------------------------------------------------

pub fn history(state: &AppState) -> journal::Stacks {
    journal::stacks(state)
}

pub fn undo(state: &AppState) -> Result<String, String> {
    journal::undo(state)
}

pub fn redo(state: &AppState) -> Result<String, String> {
    journal::redo(state)
}

/// Undoes one step by id: a notice's Undo, which goes through the history so
/// the two cannot disagree about what is left to undo.
pub fn undo_step(state: &AppState, id: usize) -> Result<String, String> {
    journal::undo_step(state, id)
}

// --- remotes ----------------------------------------------------------------

pub fn fetch(state: &AppState, remote: Option<String>) -> Result<git_cmd::CmdOutput, String> {
    remote::fetch(state, remote.as_deref())
}

pub fn pull(state: &AppState, rebase: Option<bool>) -> Result<remote::MergeOutcome, String> {
    remote::pull(state, rebase)
}

/// Brings any branch up to date, checked out or not.
pub fn pull_branch(
    state: &AppState,
    branch: String,
    rebase: Option<bool>,
) -> Result<remote::MergeOutcome, String> {
    remote::pull_branch(state, &branch, rebase)
}

pub fn push_preview(
    state: &AppState,
    branch: Option<String>,
    fetch_first: Option<bool>,
) -> Result<remote::PushPreview, String> {
    remote::push_preview(state, branch.as_deref(), fetch_first.unwrap_or(false))
}

pub fn push(
    state: &AppState,
    remote_name: String,
    branch: String,
    force: Option<bool>,
    set_upstream: Option<bool>,
    lease: Option<String>,
) -> Result<git_cmd::CmdOutput, String> {
    remote::push(
        state,
        &remote_name,
        &branch,
        force.unwrap_or(false),
        set_upstream.unwrap_or(false),
        lease.as_deref(),
    )
}

pub fn merge(
    state: &AppState,
    branch: String,
    no_ff: Option<bool>,
) -> Result<remote::MergeOutcome, String> {
    remote::merge(state, &branch, no_ff.unwrap_or(false))
}

pub fn abort_merge(state: &AppState) -> Result<String, String> {
    remote::abort_merge(state)
}

pub fn rebase(state: &AppState, onto: String) -> Result<remote::MergeOutcome, String> {
    remote::rebase(state, &onto)
}

/// Merges one branch into another, whichever one happens to be checked out.
pub fn merge_into(
    state: &AppState,
    source: String,
    target: String,
    no_ff: Option<bool>,
) -> Result<remote::MergeOutcome, String> {
    remote::merge_into(state, &source, &target, no_ff.unwrap_or(false))
}

/// Rebases a branch onto another without the user standing on it first.
pub fn rebase_branch(
    state: &AppState,
    branch: String,
    onto: String,
) -> Result<remote::MergeOutcome, String> {
    remote::rebase_branch(state, &branch, &onto)
}

pub fn abort_rebase(state: &AppState) -> Result<String, String> {
    remote::abort_rebase(state)
}

pub fn continue_rebase(state: &AppState) -> Result<remote::MergeOutcome, String> {
    remote::continue_rebase(state)
}

/// Reports a merge, rebase, cherry-pick or revert that git is part-way through.
pub fn in_progress(state: &AppState) -> Result<remote::InProgress, String> {
    remote::in_progress(state)
}

/// Puts the tree back the way it was before an auto-stash refused to go back
/// on, returning to the branch the work was taken from.
pub fn undo_restore(state: &AppState) -> Result<String, String> {
    work::undo_restore(state)
}

// --- conflicts --------------------------------------------------------------

pub fn conflict_list(state: &AppState) -> Result<Vec<String>, String> {
    conflict::list(state)
}

pub fn conflict_read(state: &AppState, path: String) -> Result<conflict::ConflictFile, String> {
    conflict::read(state, &path)
}

pub fn conflict_preview(
    state: &AppState,
    path: String,
    choices: Vec<conflict::Resolution>,
) -> Result<String, String> {
    conflict::preview(state, &path, &choices)
}

pub fn conflict_resolve(
    state: &AppState,
    path: String,
    choices: Vec<conflict::Resolution>,
) -> Result<String, String> {
    conflict::resolve(state, &path, &choices)
}

/// Takes one side in every conflicted file at once.
pub fn conflict_resolve_all(state: &AppState, side: String) -> Result<String, String> {
    conflict::resolve_all(state, &side)
}

/// Ends the named conflicts by taking the files back to what the branch has.
pub fn conflict_discard(state: &AppState, paths: Vec<String>) -> Result<String, String> {
    conflict::discard(state, &paths)
}

/// Stages every conflicted file as it stands, if none of them has markers left.
pub fn conflict_stage_all(state: &AppState) -> Result<String, String> {
    conflict::stage_all(state)
}

/// Which conflicted files still have git's markers in them.
pub fn conflict_marked(state: &AppState) -> Result<Vec<String>, String> {
    conflict::marked(state)
}

/// Ends a conflict by staging the file exactly as it stands on disk.
pub fn conflict_resolve_as_is(state: &AppState, path: String) -> Result<String, String> {
    conflict::resolve_as_is(state, &path)
}

pub fn conflict_resolve_whole(
    state: &AppState,
    path: String,
    side: String,
) -> Result<String, String> {
    conflict::resolve_whole(state, &path, &side)
}

// --- configuration, profiles and projects -----------------------------------

pub fn config_get(state: &AppState) -> config::Config {
    state.config()
}

pub fn config_set_global(
    state: &AppState,
    global: config::Global,
) -> Result<config::Config, String> {
    state.update_config(|config| config.global = global)?;
    Ok(state.config())
}

/// Creates the profile when its id is unknown, updates it otherwise.
pub fn profile_save(
    state: &AppState,
    mut profile: config::Profile,
) -> Result<config::Config, String> {
    profile.host = config::bare_host(&profile.host);
    state.update_config(|config| {
        match config.profiles.iter_mut().find(|p| p.id == profile.id) {
            Some(existing) => {
                // Open projects belong to the profile, not to the settings form.
                let projects = existing.projects.clone();
                let active = existing.active_project.clone();
                *existing = profile.clone();
                existing.projects = projects;
                existing.active_project = active;
            }
            None => config.profiles.push(profile.clone()),
        }
        if config.active_profile.is_none() {
            config.active_profile = Some(profile.id.clone());
        }
    })?;
    // The key may have been what changed.
    ssh::apply(&state.config());
    Ok(state.config())
}

pub fn profile_delete(state: &AppState, id: String) -> Result<config::Config, String> {
    state.update_config(|config| {
        // Never leave the app with no profile to work in.
        if config.profiles.len() > 1 {
            config.profiles.retain(|p| p.id != id);
            if config.active_profile.as_deref() == Some(id.as_str()) {
                config.active_profile = config.profiles.first().map(|p| p.id.clone());
            }
        }
    })?;
    let _ = config::secret_set(&config::forge_key(&id), "");
    ssh::apply(&state.config());
    Ok(state.config())
}

/// Switches profile, which also swaps the tab strip.
pub fn profile_activate(state: &AppState, id: String) -> Result<config::Config, String> {
    state.update_config(|config| {
        if config.profiles.iter().any(|p| p.id == id) {
            config.active_profile = Some(id.clone());
        }
    })?;
    // The repository that was open belongs to the previous profile, and so does
    // the key every git command should now be using.
    state.clear_path();
    ssh::apply(&state.config());
    Ok(state.config())
}

pub fn project_close(state: &AppState, path: String) -> Result<config::Config, String> {
    state.update_config(|config| {
        if let Some(profile) = config.active_mut() {
            profile.projects.retain(|p| p.path != path);
            if profile.active_project.as_deref() == Some(path.as_str()) {
                profile.active_project = profile.projects.last().map(|p| p.path.clone());
            }
        }
    })?;
    let open = state.path().ok().map(|p| p.to_string_lossy().into_owned());
    if open.as_deref() == Some(path.as_str()) {
        state.clear_path();
    }
    // Its code index is not watched any more, and would only go stale.
    symbols::release(std::path::Path::new(&path));
    Ok(state.config())
}

/// Reorders the tab strip after a drag.
pub fn project_reorder(state: &AppState, paths: Vec<String>) -> Result<config::Config, String> {
    state.update_config(|config| {
        if let Some(profile) = config.active_mut() {
            let mut ordered: Vec<config::Project> = Vec::with_capacity(profile.projects.len());
            for path in &paths {
                if let Some(found) = profile.projects.iter().find(|p| &p.path == path) {
                    ordered.push(found.clone());
                }
            }
            // Anything the caller did not mention keeps its place at the end.
            for project in &profile.projects {
                if !ordered.iter().any(|p| p.path == project.path) {
                    ordered.push(project.clone());
                }
            }
            profile.projects = ordered;
        }
    })?;
    Ok(state.config())
}

/// Takes a repository out of the profile's recents. The folder is untouched.
pub fn project_forget(state: &AppState, path: String) -> Result<config::Config, String> {
    state.update_config(|config| {
        if let Some(profile) = config.active_mut() {
            profile.recents.retain(|one| one.path != path);
        }
    })?;
    Ok(state.config())
}

/// Writes the profile's identity into this repository's local config.
///
/// A profile is a person, and choosing one is the whole statement, so this runs
/// by itself whenever a repository is opened. `Ok(None)` means there was
/// nothing to do and nothing is said. It no longer replaces an address the
/// repository already commits with, or writes one into a project on another
/// forge, unless `force` says the user agreed: see `identity`.
pub fn apply_identity(state: &AppState, force: Option<bool>) -> Result<Option<String>, String> {
    identity::apply(state, force.unwrap_or(false))
}

// --- ssh --------------------------------------------------------------------

/// The key pairs in `~/.ssh`, so a profile can be pointed at one without the
/// user having to type a path.
pub fn ssh_keys() -> Vec<ssh::SshKey> {
    ssh::list_keys()
}

/// Tries the profile's key against its forge and reports who the forge thinks
/// you are — the quickest way to catch a work key aimed at a personal account.
pub fn ssh_test(
    state: &AppState,
    host: Option<String>,
    key: Option<String>,
) -> Result<ssh::SshTest, String> {
    let config = state.config();
    let profile = config.active();
    let host = host
        .filter(|h| !h.trim().is_empty())
        .or_else(|| profile.map(|p| p.host.clone()))
        .unwrap_or_default();
    let key = key.or_else(|| profile.and_then(|p| p.ssh_key.clone()));

    // ssh can sit for as long as ConnectTimeout allows, so keep it off the
    // thread that draws the window.
    ssh::test(&host, key.as_deref())
}

pub fn secret_set(key: String, value: String) -> Result<(), String> {
    config::secret_set(&key, &value)
}

/// Reports whether a secret exists, never what it is.
pub fn secret_status(key: String) -> bool {
    config::secret_get(&key).is_some()
}

pub fn forge_secret_key(state: &AppState) -> Option<String> {
    state.active_profile_id().map(|id| config::forge_key(&id))
}

// --- forge ------------------------------------------------------------------

/// Where a token for this forge is created, so the settings form can link
/// straight there instead of describing the click path.
pub fn forge_token_url(kind: config::ForgeKind, host: String) -> Option<String> {
    forge::token_url(kind, &host)
}

pub fn forge_status(state: &AppState) -> Result<forge::ForgeStatus, String> {
    Ok(crate::rt::block_on(forge::status(state)))
}

/// The account the active profile's token belongs to, with their picture.
pub fn forge_me(state: &AppState) -> Result<forge::ForgeUser, String> {
    crate::rt::block_on(forge::me(state))
}

pub fn forge_check(state: &AppState) -> Result<String, String> {
    crate::rt::block_on(forge::check(state))
}

pub fn forge_reviews(state: &AppState) -> Result<Vec<forge::Review>, String> {
    crate::rt::block_on(forge::reviews(state))
}

/// Open reviews the forge finds for the sidebar filter, for the ones beyond
/// the first fifty the list holds.
pub fn forge_search_reviews(state: &AppState, query: String) -> Result<Vec<forge::Review>, String> {
    crate::rt::block_on(forge::search_reviews(state, &query))
}

/// Everything one review says about itself, asked for when it is opened rather
/// than on every refresh of the list.
pub fn forge_review_detail(state: &AppState, number: i64) -> Result<forge::ReviewDetail, String> {
    crate::rt::block_on(forge::review_detail(state, number))
}

/// The repositories the active profile's token can see, so cloning is picking
/// one from a list rather than pasting an address.
pub fn forge_repos(state: &AppState) -> Result<Vec<forge::ForgeRepo>, String> {
    crate::rt::block_on(forge::repos(state))
}

/// Everyone the project's review can be assigned to or reviewed by.
pub fn forge_members(state: &AppState) -> Result<Vec<forge::Member>, String> {
    crate::rt::block_on(forge::members(state))
}

#[allow(clippy::too_many_arguments)]
pub fn forge_create_review(
    state: &AppState,
    source: Option<String>,
    target: String,
    title: String,
    body: String,
    draft: Option<bool>,
    assignees: Option<Vec<forge::Member>>,
    reviewers: Option<Vec<forge::Member>>,
) -> Result<forge::Review, String> {
    crate::rt::block_on(async move {
        forge::create_review(
            state,
            source,
            target,
            title,
            body,
            draft.unwrap_or(false),
            assignees.unwrap_or_default(),
            reviewers.unwrap_or_default(),
        )
        .await
    })
}

/// The forge's own new-review page, with the form already filled in.
pub fn forge_compare_url(
    state: &AppState,
    source: String,
    target: String,
    title: String,
    body: String,
) -> Result<String, String> {
    crate::rt::block_on(forge::compare_url(state, &source, &target, &title, &body))
}

/// The picture for each profile that has an account, keyed by profile id.
pub fn forge_faces(state: &AppState) -> Result<std::collections::HashMap<String, String>, String> {
    Ok(crate::rt::block_on(forge::faces(state)))
}

// --- review conversation -----------------------------------------------------

/// Everything said under one review: conversation comments and diff threads.
pub fn forge_review_comments(
    state: &AppState,
    number: i64,
) -> Result<Vec<forge::ReviewComment>, String> {
    crate::rt::block_on(forge::review_comments(state, number))
}

/// Every file a review changes across all of its commits, patches included.
pub fn forge_review_files(
    state: &AppState,
    number: i64,
) -> Result<Vec<forge::ReviewFileChange>, String> {
    crate::rt::block_on(forge::review_files(state, number))
}

/// The commits a review's source branch puts ahead of its target.
pub fn forge_review_commits(
    state: &AppState,
    number: i64,
) -> Result<Vec<forge::ReviewCommit>, String> {
    crate::rt::block_on(forge::review_commits(state, number))
}

/// Leaves one comment on the conversation itself.
pub fn forge_post_comment(state: &AppState, number: i64, body: String) -> Result<(), String> {
    crate::rt::block_on(forge::post_comment(state, number, &body))
}

/// Answers one comment already on the record.
pub fn forge_reply_comment(
    state: &AppState,
    number: i64,
    parent_id: i64,
    body: String,
) -> Result<(), String> {
    crate::rt::block_on(forge::reply_comment(state, number, parent_id, &body))
}

/// Starts a thread on one line of one file's diff.
#[allow(clippy::too_many_arguments)]
pub fn forge_add_diff_comment(
    state: &AppState,
    number: i64,
    head_sha: String,
    base_sha: String,
    start_sha: String,
    path: String,
    line: i64,
    side: String,
    body: String,
) -> Result<(), String> {
    crate::rt::block_on(async move {
        forge::add_diff_comment(
            state, number, &head_sha, &base_sha, &start_sha, &path, line, &side, &body,
        )
        .await
    })
}

/// Hands down a verdict: approve, request changes or plain comment.
pub fn forge_submit_review(
    state: &AppState,
    number: i64,
    event: String,
    body: String,
    comments: Option<Vec<forge::PendingComment>>,
) -> Result<(), String> {
    crate::rt::block_on(forge::submit_review(state, number, &event, &body, comments.unwrap_or_default()))
}

/// Merges the review as it stands.
pub fn forge_merge_review(
    state: &AppState,
    number: i64,
    squash: Option<bool>,
    method: Option<String>,
    delete_branch: Option<bool>,
    sha: Option<String>,
) -> Result<String, String> {
    crate::rt::block_on(async move {
        // `squash` is the older way of asking, kept so a caller that only knows
        // it still merges the way it meant.
        let method = method.unwrap_or_else(|| {
            if squash.unwrap_or(false) {
                "squash".to_string()
            } else {
                "merge".to_string()
            }
        });
        forge::merge_review(state, number, &method, delete_branch.unwrap_or(false), sha).await
    })
}

/// Closes or reopens a review.
pub fn forge_set_review_state(state: &AppState, number: i64, action: String) -> Result<(), String> {
    crate::rt::block_on(forge::set_review_state(state, number, &action))
}

/// Whether the review can land: its checks, its verdicts, its conflicts.
pub fn forge_review_status(state: &AppState, number: i64) -> Result<forge::ReviewStatus, String> {
    crate::rt::block_on(forge::review_status(state, number))
}

/// Marks one diff thread settled, or unsettles it again.
pub fn forge_resolve_thread(
    state: &AppState,
    number: i64,
    thread: String,
    resolved: bool,
) -> Result<(), String> {
    crate::rt::block_on(forge::resolve_thread(state, number, &thread, resolved))
}

/// Takes back one remark under a review.
pub fn forge_delete_comment(
    state: &AppState,
    number: i64,
    id: i64,
    kind: String,
) -> Result<(), String> {
    crate::rt::block_on(forge::delete_comment(state, number, id, &kind))
}

/// Sets who owns the review and who is being asked to look at it.
pub fn forge_set_review_people(
    state: &AppState,
    number: i64,
    assignees: Vec<forge::Member>,
    reviewers: Vec<forge::Member>,
) -> Result<(), String> {
    crate::rt::block_on(forge::set_review_people(state, number, assignees, reviewers))
}

/// Every label this project has.
pub fn forge_project_labels(state: &AppState) -> Result<Vec<forge::Label>, String> {
    crate::rt::block_on(forge::project_labels(state))
}

/// Sets the review's labels to exactly these.
pub fn forge_set_labels(state: &AppState, number: i64, labels: Vec<String>) -> Result<(), String> {
    crate::rt::block_on(forge::set_labels(state, number, labels))
}

/// Rewrites the review's title and description.
pub fn forge_update_review(
    state: &AppState,
    number: i64,
    title: String,
    body: String,
) -> Result<(), String> {
    crate::rt::block_on(forge::update_review(state, number, &title, &body))
}

/// Marks the review ready to be read, or puts it back to a draft.
pub fn forge_set_draft(state: &AppState, number: i64, draft: bool) -> Result<(), String> {
    crate::rt::block_on(forge::set_draft(state, number, draft))
}

/// One file as it stands at the review's head, for the whole-file view.
pub fn forge_review_file_text(
    state: &AppState,
    number: i64,
    path: String,
) -> Result<String, String> {
    crate::rt::block_on(forge::review_file_text(state, number, &path))
}

/// The open repository's forge project: default branch, merge methods, parent.
pub fn forge_repo_info(state: &AppState) -> Result<forge::RepoFacts, String> {
    crate::rt::block_on(forge::repo_info(state))
}

/// Whether the forge protects a branch, of the project reviews live in or of
/// the project `remote` points at. Asked once a session per branch.
pub fn forge_is_protected(
    state: &AppState,
    branch: String,
    remote: Option<String>,
) -> Result<bool, String> {
    crate::rt::block_on(forge::is_protected(state, &branch, remote.as_deref()))
}

/// Asks somebody who has reviewed already to look again.
pub fn forge_rerequest_review(state: &AppState, number: i64, login: String) -> Result<(), String> {
    crate::rt::block_on(forge::rerequest_review(state, number, &login))
}

/// What every account with a token says is waiting on you.
pub fn forge_inbox(state: &AppState) -> Result<forge::Inbox, String> {
    Ok(crate::rt::block_on(forge::inbox(state)))
}

/// Tidies up after a review merged from here: fetch, step off the merged
/// branch onto the trunk and fast-forward it. Offers the branch for deletion
/// rather than deleting it.
pub fn review_after_merge(
    state: &AppState,
    branch: String,
    head: Option<String>,
    remote: Option<String>,
    from: Option<review::ReviewFrom>,
) -> Result<review::AfterMerge, String> {
    let switch = state.config().global.post_merge_switch;
    review::after_merge(
        state,
        &branch,
        head.as_deref(),
        remote.as_deref(),
        switch,
        from.as_ref(),
    )
}

/// Deletes the branch a merge left behind, if it has not moved since.
pub fn review_delete_merged(state: &AppState, name: String, sha: String) -> Result<String, String> {
    review::delete_merged(state, &name, &sha)
}

/// Puts a branch deleted after a merge back where it was.
pub fn review_restore_branch(
    state: &AppState,
    name: String,
    sha: String,
) -> Result<String, String> {
    review::restore_branch(state, &name, &sha)
}

/// The commits a new review from `source` into `target` would carry.
pub fn review_branch_commits(
    state: &AppState,
    source: String,
    target: String,
) -> Result<Vec<review::DraftCommit>, String> {
    review::branch_commits(state, &source, &target)
}

/// How many files and lines a review from `source` into `target` would change.
pub fn review_branch_size(
    state: &AppState,
    source: String,
    target: String,
) -> Result<review::BranchSize, String> {
    review::branch_size(state, &source, &target)
}

/// Whether the open repository's remote fits the profile it answers to.
pub fn profile_match(state: &AppState) -> forge::ProfileMatch {
    forge::profile_match(state)
}

/// Makes a repository answer to a profile other than the active one, or, with
/// no id, to the active one again.
pub fn repo_profile_set(
    state: &AppState,
    path: String,
    id: Option<String>,
) -> Result<config::Config, String> {
    state.update_config(|config| match id {
        Some(id) if config.profiles.iter().any(|p| p.id == id) => {
            config.repo_profiles.insert(path.clone(), id);
        }
        _ => {
            config.repo_profiles.remove(&path);
        }
    })?;
    // The key git pushes with follows the profile.
    ssh::apply(&state.config());
    Ok(state.config())
}

/// What the open repository commits as, and what its profile would make it,
/// so the window can ask before an address is replaced.
pub fn identity_check(state: &AppState) -> Result<identity::IdentityCheck, String> {
    identity::check(state)
}

// --- authors ----------------------------------------------------------------

/// The picture for one commit author, or `None` when there is none to find.
pub fn avatar(state: &AppState, email: String) -> Result<Option<String>, String> {
    crate::rt::block_on(avatar::find(state, &email))
}

// --- AI ---------------------------------------------------------------------

pub fn ai_status(state: &AppState) -> ai::AiStatus {
    ai::status(state)
}

pub fn ai_cli_info() -> Result<Vec<ai::CliInfo>, String> {
    Ok(ai::cli_info())
}

pub fn ai_cli_models(
    state: &AppState,
    provider: config::AiProvider,
    refresh: Option<bool>,
) -> Result<Vec<ai::CliModel>, String> {
    let refresh = refresh.unwrap_or(false);
    let config_dir = state.config_dir();
    ai::cli_models(&config_dir, provider, refresh)
}

pub fn ai_models(state: &AppState, refresh: Option<bool>) -> Result<Vec<ai::Model>, String> {
    crate::rt::block_on(ai::models(state, refresh.unwrap_or(false)))
}

pub fn ai_commit_message(
    state: &AppState,
    amend: Option<bool>,
    draft: Option<String>,
) -> Result<ai::CommitMessage, String> {
    crate::rt::block_on(ai::commit_message(state, amend.unwrap_or(false), draft))
}

/// A commit message for a commit that already exists, from its own diff.
pub fn ai_commit_message_for(state: &AppState, oid: String) -> Result<ai::CommitMessage, String> {
    crate::rt::block_on(ai::commit_message_for(state, &oid))
}

/// One message for the commits a squash would fold, from their folded diff.
pub fn ai_squash_message(state: &AppState, oids: Vec<String>) -> Result<ai::CommitMessage, String> {
    crate::rt::block_on(ai::squash_message(state, &oids))
}

/// The title and description of a review, written from the branch's commits.
pub fn ai_review_message(
    state: &AppState,
    source: String,
    target: String,
) -> Result<ai::CommitMessage, String> {
    crate::rt::block_on(ai::review_message(state, source, target))
}

pub fn ai_resolve_conflict(
    state: &AppState,
    path: String,
    index: usize,
) -> Result<Vec<String>, String> {
    crate::rt::block_on(ai::resolve_conflict(state, path, index))
}

// --- runs of picks, reopened conflicts, rewrites from one commit -------------

/// Carries on with a cherry-pick or revert of several commits that stopped.
pub fn sequence_continue(state: &AppState) -> Result<work::SequenceOutcome, String> {
    work::sequence_continue(state)
}

/// Leaves out the commit a run of picks stopped on and applies the rest.
pub fn sequence_skip(state: &AppState) -> Result<work::SequenceOutcome, String> {
    work::sequence_skip(state)
}

/// Abandons a run of picks and puts the branch back where it started.
pub fn sequence_abort(state: &AppState) -> Result<work::SequenceOutcome, String> {
    work::sequence_abort(state)
}

/// The files resolved so far in what is under way, which can be reopened.
pub fn conflict_resolved(state: &AppState) -> Result<Vec<String>, String> {
    conflict::resolved(state)
}

/// Puts the conflict markers back into a file that was resolved.
pub fn conflict_reopen(state: &AppState, path: String) -> Result<String, String> {
    conflict::reopen(state, &path)
}

/// Whether this repository has git remember conflict resolutions.
pub fn rerere_enabled(state: &AppState) -> bool {
    rebase::rerere_on(state)
}

pub fn set_rerere(state: &AppState, enabled: bool) -> Result<bool, String> {
    rebase::set_rerere(state, enabled)
}

/// What fixing up, splitting or rewording one commit would involve.
pub fn rewrite_check(state: &AppState, oid: String) -> Result<rewrite::RewriteCheck, String> {
    rewrite::check(state, &oid)
}

/// Turns what is staged into a fixup for an older commit, and folds it in.
pub fn fixup_commit(
    state: &AppState,
    oid: String,
    fold: bool,
    allow_pushed: bool,
) -> Result<String, String> {
    rewrite::fixup(state, &oid, fold, allow_pushed)
}

/// Gives any commit on the branch a new message.
pub fn reword_commit(
    state: &AppState,
    oid: String,
    message: String,
    allow_pushed: bool,
) -> Result<String, String> {
    rewrite::reword_commit(state, &oid, &message, allow_pushed)
}

/// Stops a rebase at a commit with its changes unstaged, to commit in pieces.
pub fn split_start(state: &AppState, oid: String, allow_pushed: bool) -> Result<String, String> {
    rewrite::split_start(state, &oid, allow_pushed)
}

/// Carries on from a split once its pieces are committed.
pub fn split_continue(
    state: &AppState,
    rest: rewrite::Rest,
) -> Result<rewrite::SplitOutcome, String> {
    rewrite::split_continue(state, rest)
}

/// Where each staged hunk would go if it were absorbed.
pub fn absorb_plan(state: &AppState) -> Result<rewrite::AbsorbPlan, String> {
    rewrite::absorb_plan(state)
}

/// Absorbs the staged hunks into the commits the plan named.
pub fn absorb(state: &AppState, fingerprint: String, fold: bool) -> Result<String, String> {
    rewrite::absorb(state, &fingerprint, fold)
}

// --- misc -------------------------------------------------------------------

/// Hands a URL to the desktop, for opening a pull request in the browser.
pub fn open_external(url: String) -> Result<(), String> {
    // Only ever open web links; never a local path or a shell command.
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("Only http and https links can be opened".to_string());
    }
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(&url)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not open {url}: {e}"))
}

// --- recovery ---------------------------------------------------------------

/// Takes a step that can no longer be taken out of the undo history.
pub fn history_forget(state: &AppState, id: usize) -> Result<String, String> {
    journal::forget(state, id)
}

/// Where HEAD and the current branch have been, newest first.
pub fn reflog_moments(
    state: &AppState,
    limit: Option<usize>,
) -> Result<Vec<recover::Moment>, String> {
    recover::moments(state, limit.unwrap_or(200))
}

/// Stash commits that fell off the list and are still in the repository.
/// Runs `git fsck`, so only when asked.
pub fn lost_stashes(state: &AppState) -> Result<Vec<recover::LostStash>, String> {
    recover::lost_stashes(state)
}

/// Puts a stash commit back on the stash list.
pub fn restore_stash(state: &AppState, oid: String) -> Result<String, String> {
    recover::restore_stash(state, &oid)
}

// --- keeping in sync ----------------------------------------------------------

/// Fetches the repository's own remote only, for the fetch on a timer.
pub fn fetch_primary(state: &AppState) -> Result<git_cmd::CmdOutput, String> {
    remote::fetch_primary(state)
}

/// Fast-forwards the local trunk to its upstream when that is safe and the
/// setting allows it.
pub fn keep_trunk_current(state: &AppState) -> Result<Option<remote::TrunkMove>, String> {
    remote::keep_trunk_current(state)
}

/// What new work starts from: the trunk as its remote has it.
pub fn trunk_target(state: &AppState) -> Option<String> {
    refs::trunk_target(state)
}

/// Fetches, then branches from the trunk (or `from`) without tracking it.
pub fn start_work(state: &AppState, name: String, from: Option<String>) -> Result<String, String> {
    refs::start_work(state, &name, from.as_deref())
}

/// Fetches, then rebases a branch onto the trunk or merges the trunk into it.
pub fn update_from_trunk(
    state: &AppState,
    branch: String,
    how: Option<String>,
) -> Result<remote::MergeOutcome, String> {
    remote::update_from_trunk(state, &branch, how.as_deref())
}

/// The local branches that look merged, squashed in, or left behind by a
/// deleted upstream.
pub fn tidy_candidates(state: &AppState) -> Result<Vec<refs::Tidy>, String> {
    refs::tidy_candidates(state)
}

/// Deletes local branches, each only while it points where the list said,
/// handing back the undo step that puts them back.
pub fn delete_branches(
    state: &AppState,
    branches: Vec<refs::Doomed>,
) -> Result<refs::Removal, String> {
    refs::delete_branches(state, &branches)
}

/// The remotes gitnoob added to check out reviews from forks.
pub fn review_remotes(state: &AppState) -> Vec<String> {
    remote::review_remotes(state)
}

// --- updates ----------------------------------------------------------------

/// A newer release than this build, when GitHub has one. Respects the
/// "check for updates" setting unless `force` (the Settings button) says to
/// ask anyway. Replaces the Tauri updater plugin; see `update.rs`.
pub fn check_update(state: &AppState, force: Option<bool>) -> Result<Option<update::Update>, String> {
    update::check(state, force.unwrap_or(false))
}

/// Downloads, verifies and puts `update` in place; see [`update::install`].
pub fn install_update(update: &update::Update) -> Result<update::Restart, String> {
    update::install(update)
}

/// The version compiled into this build.
pub fn app_version() -> String {
    update::current_version().to_string()
}
