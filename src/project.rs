//! One open repository (a project tab): the shared store every view reads, like `useGit.ts`.
//! SHARED CONTRACT (see DESIGN.md). OWNER: shell agent. Others may ADD fields/methods; don't
//! change or remove existing ones.
//!
//! Views hold an `Entity<Project>`, read its fields in `render`, and `cx.observe` it (any
//! refresh calls `cx.notify()`) or subscribe to `ProjectEvent`s.
use crate::state;
use crate::views::{CenterItem, Notice};
use gitnoob_core::graph::GraphPage;
use gitnoob_core::journal::Stacks;
use gitnoob_core::refs::{RefTree, RepoInfo, Tidy, WorkingStatus};
use gitnoob_core::remote::InProgress;
use gitnoob_core::submodule::Submodule;
use gitnoob_core::work::StashEntry;
use gitnoob_core::worktree::Worktree;
use gitnoob_core::state::AppState;
use gitnoob_core::watch::{self, Watch};
use gpui::*;
use std::path::PathBuf;
use std::sync::Arc;

/// The pull / merge requests the sidebar, toolbar and graph show.
#[derive(Clone, Default)]
pub enum Reviews {
    /// Not asked yet.
    #[default]
    Unknown,
    /// The remote is not on GitHub or GitLab.
    NoForge,
    /// On a forge, but the profile has no token for it; `unreadable` when the keychain would
    /// not hand the token out (a stored one made by an older build that this one may not read).
    NoToken { unreadable: bool },
    /// The forge could not be asked, in readable words.
    Failed(String),
    Loaded(Arc<Vec<gitnoob_core::forge::Review>>),
}

pub enum ProjectEvent {
    /// Show this in the center pane (the center pane listens).
    Open(CenterItem),
    /// Select / scroll to this commit in the graph (graph listens).
    RevealCommit(String),
    /// Show this path in the Files tree (sidebar listens).
    RevealInFiles(String),
    /// Toast (the window listens).
    Notify(Notice),
    /// The repository finished a refresh of `what`.
    Refreshed(Refresh),
    /// ↑ ↓ in a commit's diff: the next / previous file of that commit (`delta` 0 = only give the
    /// commit's file list the keys). The commit details panel listens.
    StepCommitFile { oid: String, path: String, delta: isize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refresh {
    pub info: bool,
    pub refs: bool,
    pub status: bool,
    pub graph: bool,
}

impl Refresh {
    pub const ALL: Refresh = Refresh { info: true, refs: true, status: true, graph: true };
    pub const STATUS: Refresh = Refresh { info: false, refs: false, status: true, graph: false };

    /// What covers both.
    fn and(self, o: Refresh) -> Refresh {
        Refresh { info: self.info || o.info, refs: self.refs || o.refs, status: self.status || o.status, graph: self.graph || o.graph }
    }
}

/// Refreshes of one project reading at the same time. A second one may start next to a slow one,
/// so a stage shows up while the history is still being read; anything after that waits and is
/// folded into one, instead of every file a build writes piling up another read.
const READING_AT_ONCE: usize = 2;

type QueuedOp = Box<dyn FnOnce(&mut Project, &mut Context<Project>)>;

pub struct Project {
    /// The work tree root (canonical, as `discover_workdir` gives it).
    pub root: PathBuf,
    pub name: SharedString,
    pub info: Option<Arc<RepoInfo>>,
    pub refs: Option<Arc<RefTree>>,
    pub status: Option<Arc<WorkingStatus>>,
    pub graph: Option<Arc<GraphPage>>,
    /// How many graph rows to ask for (grows as the graph scrolls).
    pub graph_limit: usize,
    /// Branches soloed in the graph (empty = all).
    pub solo: Vec<String>,
    /// The commit selected in the graph (the right panel shows its details), `None` = the
    /// working tree.
    pub selected_commit: Option<String>,
    /// A commit's files open in File mode (the last Diff/File pick on one); not saved.
    pub commit_files_as_file: bool,
    /// Labels of operations running now ("Pulling…"); the status bar shows the first.
    pub busy: Vec<SharedString>,
    /// The last load error (e.g. the folder is no longer a repository).
    pub error: Option<SharedString>,
    /// The main branch ("what safe to delete is measured against"), local name or remote ref.
    pub trunk: Option<String>,
    /// Whether the user picked the trunk (vs. guessed).
    pub trunk_chosen: bool,
    pub remotes: Arc<Vec<String>>,
    pub worktrees: Arc<Vec<Worktree>>,
    pub submodules: Arc<Vec<Submodule>>,
    /// Git LFS: used by this repository / installed on the machine.
    pub lfs: Option<gitnoob_core::lfs::Status>,
    /// Stashes with their branch, time and file count.
    pub stashes: Arc<Vec<StashEntry>>,
    /// A merge / rebase / cherry-pick / revert in progress.
    pub in_progress: Option<Arc<InProgress>>,
    /// The undo / redo stacks (`.git/gitnoob-journal.json`).
    pub history: Option<Arc<Stacks>>,
    /// Branches that look safe to delete (after a fetch), for the tidy nudge.
    pub tidy: Arc<Vec<Tidy>>,
    /// The tidy list the user dismissed (its key), so the nudge stays away until it changes.
    pub tidy_dismissed: String,
    /// When the last fetch (manual or automatic) finished, unix seconds.
    pub last_fetch: Option<i64>,
    /// GitHub / GitLab for this repository (`None` = neither) and its open reviews.
    pub forge_kind: Option<gitnoob_core::config::ForgeKind>,
    pub reviews: Reviews,
    /// The branch tips the reviews were last read for, so they are read again only when a
    /// branch moved (fetch, push, checkout), not on every index write.
    reviews_refs: u64,
    reviews_seq: u64,
    /// Refreshes run concurrently and can finish out of order: each takes a number, and a part
    /// (info, refs, status, graph) is only replaced by a newer read than the one shown.
    refresh_seq: u64,
    applied: [u64; 4],
    /// Refreshes reading now, and what is read once one of them is done.
    reading: usize,
    waiting: Option<Refresh>,
    /// Operations that write the index run one after the other, in the order they were asked
    /// for: git refuses the second of two (`index.lock`), and two quick clicks on Stage are two.
    index_busy: bool,
    index_queue: std::collections::VecDeque<QueuedOp>,
    extras_seq: u64,
    extras_applied: u64,
    more_applied: u64,
    _watch: Option<Watch>,
    _watch_task: Option<Task<()>>,
}

impl EventEmitter<ProjectEvent> for Project {}

/// Open projects per work tree root. A profile switch drops the old tabs after the new ones
/// (maybe of the same repositories) were made, so the core's caches for a root go only when
/// the last project on it is released.
fn live_roots() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, usize>> {
    static ROOTS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, usize>>> = std::sync::OnceLock::new();
    ROOTS.get_or_init(Default::default)
}

fn opened(root: &std::path::Path) {
    if let Ok(mut all) = live_roots().lock() {
        *all.entry(root.to_path_buf()).or_default() += 1;
    }
}

/// A project was released: when it was the last one on `root`, lets go of the file lists, code
/// indexes, framework detection and undo history the core keeps for it.
fn closed(root: &std::path::Path, cx: &App) {
    let last = match live_roots().lock() {
        Ok(mut all) => match all.get_mut(root) {
            Some(n) if *n > 1 => {
                *n -= 1;
                false
            }
            _ => {
                all.remove(root);
                true
            }
        },
        Err(_) => false,
    };
    if !last {
        return;
    }
    use gitnoob_core::{cargo, deps, files, frameworks, gomod, gonav, rustnav, symbols};
    files::release(root);
    symbols::forget(root);
    cargo::forget(root);
    rustnav::forget(root);
    gomod::forget(root);
    gonav::forget(root);
    deps::forget(root);
    frameworks::forget(root);
    state::core(cx).forget_repo(root);
}

/// Projects alive right now (debug builds): the memory checks count them after closing tabs.
#[cfg(debug_assertions)]
pub static LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(debug_assertions)]
impl Drop for Project {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Project {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        let name = crate::shell_store::project_name(cx, &root.to_string_lossy());
        let limit = state::config(cx).global.graph_page_size.max(100);
        let mut this = Project {
            root,
            name: name.into(),
            info: None,
            refs: None,
            status: None,
            graph: None,
            graph_limit: limit,
            solo: Vec::new(),
            selected_commit: None,
            commit_files_as_file: false,
            busy: Vec::new(),
            error: None,
            refresh_seq: 0,
            applied: [0; 4],
            reading: 0,
            waiting: None,
            index_busy: false,
            index_queue: Default::default(),
            extras_seq: 0,
            extras_applied: 0,
            more_applied: 0,
            trunk: None,
            trunk_chosen: false,
            remotes: Arc::new(Vec::new()),
            worktrees: Arc::new(Vec::new()),
            submodules: Arc::new(Vec::new()),
            lfs: None,
            stashes: Arc::new(Vec::new()),
            in_progress: None,
            history: None,
            tidy: Arc::new(Vec::new()),
            tidy_dismissed: String::new(),
            last_fetch: None,
            forge_kind: None,
            reviews: Reviews::Unknown,
            reviews_refs: 0,
            reviews_seq: 0,
            _watch: None,
            _watch_task: None,
        };
        #[cfg(debug_assertions)]
        LIVE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        this.start_watch(cx);
        // What the core keeps for the repository goes when its last project does.
        opened(&this.root);
        cx.on_release(|this, cx| closed(&this.root, cx)).detach();
        this.refresh(Refresh::ALL, cx);
        this
    }

    /// Shows the project under `name`, which only the app knows: the folder keeps its own. Empty
    /// goes back to the folder's.
    pub fn rename(&mut self, name: &str, cx: &mut Context<Self>) {
        let root = self.root.to_string_lossy().into_owned();
        crate::shell_store::set_project_name(cx, &root, name);
        self.name = crate::shell_store::project_name(cx, &root).into();
        cx.notify();
    }

    fn start_watch(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = async_channel::unbounded::<watch::Changed>();
        let report: Arc<dyn Fn(watch::Changed) + Send + Sync> = Arc::new(move |changed| {
            let _ = tx.try_send(changed);
        });
        self._watch = watch::start(report, self.root.clone());
        self._watch_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(changed) = rx.recv().await {
                let what = if changed.git_dir { Refresh::ALL } else { Refresh::STATUS };
                if this.update(cx, |this, cx| this.refresh(what, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Builds the index of the names in its code (⌘-click, unused code) on a thread of its
    /// own, once. Only for the project in front: a tab behind builds it when it comes forward.
    pub fn index_code(&self) {
        gitnoob_core::symbols::warm(self.root.clone());
    }

    /// A state pinned to this repository, for calls made from here.
    pub fn state(&self, cx: &App) -> AppState {
        state::pinned(cx, &self.root)
    }

    /// Runs a fallible core call against this repository on a background thread.
    pub fn call<T: Send + 'static>(
        &self,
        cx: &App,
        f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
    ) -> Task<Result<T, String>> {
        state::repo_call(cx, &self.root, f)
    }

    /// Reloads what `what` names and notifies observers.
    pub fn refresh(&mut self, what: Refresh, cx: &mut Context<Self>) {
        if self.reading >= READING_AT_ONCE {
            self.waiting = Some(self.waiting.map_or(what, |w| w.and(what)));
            return;
        }
        self.reading += 1;
        let limit = self.graph_limit;
        let solo = self.solo.clone();
        self.refresh_seq += 1;
        let seq = self.refresh_seq;
        let task = self.call(cx, move |s| {
            let info = if what.info { Some(gitnoob_core::refs::describe(s)?) } else { None };
            // Side by side: the window waits for the slowest instead of for all of them in turn.
            // A panic in one is passed on, and `call` turns it into the error it always was.
            std::thread::scope(|scope| {
                let refs = what.refs.then(|| scope.spawn(|| gitnoob_core::refs::tree(s).ok()));
                let graph = what.graph.then(|| scope.spawn(|| gitnoob_core::graph::soloed(s, limit, &solo).ok()));
                let status = if what.status { gitnoob_core::refs::status_counted(s).ok() } else { None };
                let refs = refs.and_then(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p)));
                let graph = graph.and_then(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p)));
                Ok((info, refs, status, graph))
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.reading -= 1;
                match result {
                    Ok((info, refs, status, graph)) => {
                        this.error = None;
                        let mut fresh = |part: usize, has: bool| {
                            let ok = has && this.applied[part] < seq;
                            if ok {
                                this.applied[part] = seq;
                            }
                            ok
                        };
                        let (fi, fr, fs, fg) = (fresh(0, info.is_some()), fresh(1, refs.is_some()), fresh(2, status.is_some()), fresh(3, graph.is_some()));
                        if let Some(info) = info.filter(|_| fi) {
                            this.info = Some(Arc::new(info));
                        }
                        if let Some(refs) = refs.filter(|_| fr) {
                            this.refs = Some(Arc::new(refs));
                            let tips = this.ref_tips();
                            if tips != this.reviews_refs {
                                this.reviews_refs = tips;
                                this.load_reviews(cx);
                            }
                        }
                        if let Some(status) = status.filter(|_| fs) {
                            this.status = Some(Arc::new(status));
                        }
                        if let Some(graph) = graph.filter(|_| fg) {
                            this.graph = Some(Arc::new(graph));
                        }
                    }
                    Err(e) => this.error = Some(e.into()),
                }
                if std::env::var_os("GITNOOB_TRACE").is_some() {
                    eprintln!("refresh {:?} info={} refs={} err={:?}", what, this.info.is_some(), this.refs.is_some(), this.error);
                }
                cx.emit(ProjectEvent::Refreshed(what));
                cx.notify();
                if let Some(next) = this.waiting.take() {
                    this.refresh(next, cx);
                }
            })
            .ok();
        })
        .detach();
        if what.refs || what.info || what.status {
            self.refresh_extras(what.refs || what.info, cx);
        }
    }

    fn ref_tips(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(r) = &self.refs {
            for b in &r.locals {
                (&b.name, &b.oid, b.is_head).hash(&mut h);
            }
            for b in &r.remotes {
                (&b.remote, &b.name, &b.oid).hash(&mut h);
            }
        }
        h.finish()
    }

    /// The open review of the checked-out branch, when the forge has one.
    pub fn current_review(&self) -> Option<gitnoob_core::forge::Review> {
        let Reviews::Loaded(list) = &self.reviews else { return None };
        let head = self.head_branch();
        list.iter().find(|r| r.is_current || head.as_deref() == Some(r.source_branch.as_str())).cloned()
    }

    /// The open review whose source branch is `branch` (a local name or `remote/name`).
    pub fn review_for(&self, branch: &str) -> Option<gitnoob_core::forge::Review> {
        let Reviews::Loaded(list) = &self.reviews else { return None };
        let short = self.remotes.iter().find_map(|r| branch.strip_prefix(&format!("{r}/"))).unwrap_or(branch);
        list.iter().find(|r| r.source_branch == short).cloned()
    }

    /// "Pull requests" or "Merge requests", by forge.
    pub fn reviews_label(&self) -> &'static str {
        match self.forge_kind {
            Some(gitnoob_core::config::ForgeKind::GitLab) => "Merge requests",
            _ => "Pull requests",
        }
    }

    /// "#12" on GitHub, "!12" on GitLab.
    pub fn review_ref(&self, number: i64) -> String {
        match self.forge_kind {
            Some(gitnoob_core::config::ForgeKind::GitLab) => format!("!{number}"),
            _ => format!("#{number}"),
        }
    }

    /// Reads which forge the repository is on and its open reviews again (after a branch
    /// moved, a profile or token change, or on request).
    pub fn load_reviews(&mut self, cx: &mut Context<Self>) {
        use gitnoob_core::commands as cmd;
        use gitnoob_core::config::ForgeKind;
        #[cfg(debug_assertions)]
        if std::env::var_os("GITNOOB_REVIEW_FIXTURE").is_some() {
            self.forge_kind = Some(ForgeKind::GitHub);
            self.reviews = Reviews::Loaded(Arc::new(fixture_reviews(self.head_branch())));
            cx.notify();
            return;
        }
        self.reviews_seq += 1;
        let seq = self.reviews_seq;
        let task = self.call(cx, |s| {
            let st = cmd::forge_status(s)?;
            let host = st.slug.as_ref().map(|s| s.host.to_ascii_lowercase()).unwrap_or_default();
            let kind = match st.kind {
                ForgeKind::None if host.contains("github") => ForgeKind::GitHub,
                ForgeKind::None if host.contains("gitlab") => ForgeKind::GitLab,
                k => k,
            };
            if kind == ForgeKind::None {
                return Ok((None, Reviews::NoForge));
            }
            if st.kind == ForgeKind::None || !st.has_token {
                let unreadable = st.profile.as_ref().is_some_and(|id| gitnoob_core::config::secret_readable(&gitnoob_core::config::forge_key(id)).is_none());
                return Ok((Some(kind), Reviews::NoToken { unreadable }));
            }
            if let Some(e) = st.error {
                return Ok((Some(kind), Reviews::Failed(e)));
            }
            Ok((Some(kind), match cmd::forge_reviews(s) {
                Ok(list) => Reviews::Loaded(Arc::new(list)),
                Err(e) => Reviews::Failed(e),
            }))
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                if seq != this.reviews_seq {
                    return;
                }
                match res {
                    Ok((kind, reviews)) => {
                        this.forge_kind = kind;
                        this.reviews = reviews;
                    }
                    Err(e) => this.reviews = Reviews::Failed(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reloads what the sidebar, title bar and status bar show besides refs and status:
    /// operation in progress and undo history always; trunk, remotes, worktrees, submodules,
    /// LFS and stashes when `refs` changed.
    pub fn refresh_extras(&mut self, refs: bool, cx: &mut Context<Self>) {
        use gitnoob_core::commands as cmd;
        self.extras_seq += 1;
        let seq = self.extras_seq;
        let task = self.call(cx, move |s| {
            let in_progress = cmd::in_progress(s).ok();
            let history = cmd::history(s);
            let more = if refs {
                let trunk = cmd::trunk_branch(s);
                Some((
                    trunk,
                    cmd::remotes(s).unwrap_or_default(),
                    cmd::worktree_list(s).unwrap_or_default(),
                    cmd::submodule_list(s).unwrap_or_default(),
                    cmd::lfs_status(s).ok(),
                    cmd::stash_list(s).unwrap_or_default(),
                ))
            } else {
                None
            };
            Ok((in_progress, history, more))
        });
        cx.spawn(async move |this, cx| {
            let Ok((in_progress, history, more)) = task.await else { return };
            this.update(cx, |this, cx| {
                // An older read finishing late never replaces a newer one.
                if seq > this.extras_applied {
                    this.extras_applied = seq;
                    this.in_progress = in_progress.map(Arc::new);
                    this.history = Some(Arc::new(history));
                }
                if let Some((trunk, remotes, worktrees, submodules, lfs, stashes)) = more.filter(|_| seq > this.more_applied) {
                    this.more_applied = seq;
                    this.trunk = trunk.name;
                    this.trunk_chosen = trunk.chosen;
                    this.remotes = Arc::new(remotes);
                    this.worktrees = Arc::new(worktrees);
                    this.submodules = Arc::new(submodules);
                    this.lfs = lfs;
                    this.stashes = Arc::new(stashes);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The branch HEAD is on (`None` when detached or not loaded).
    pub fn head_branch(&self) -> Option<String> {
        self.info.as_ref().filter(|i| !i.detached && !i.head.is_empty()).map(|i| i.head.clone())
    }

    /// The local name of the trunk (`origin/main` -> `main` when there is no local `origin/main`).
    pub fn trunk_local(&self) -> Option<String> {
        let name = self.trunk.clone()?;
        let locals = self.refs.as_ref().map(|r| r.locals.as_slice()).unwrap_or_default();
        if locals.iter().any(|b| b.name == name) {
            return Some(name);
        }
        Some(name.split_once('/').map(|(_, rest)| rest.to_string()).unwrap_or(name))
    }

    /// Whether any operation is running (busy label shown).
    pub fn is_busy(&self) -> bool {
        !self.busy.is_empty()
    }

    /// Changes the soloed branches and reloads the graph.
    pub fn set_solo(&mut self, solo: Vec<String>, cx: &mut Context<Self>) {
        self.solo = solo;
        self.refresh(Refresh { info: false, refs: false, status: false, graph: true }, cx);
        cx.notify();
    }

    /// Runs a git operation that changes the repository: shows `label` as busy, toasts an
    /// error, refreshes everything afterwards and hands the result to `done`.
    pub fn op<T: Send + 'static>(
        &mut self,
        label: impl Into<SharedString>,
        f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Project, Result<T, String>, &mut Context<Project>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let label: SharedString = label.into();
        self.busy.push(label.clone());
        cx.notify();
        self.run_op(label, f, done, Refresh::ALL, cx);
    }

    /// Like `op`, for one that only moves changes between the work tree and the index (stage,
    /// unstage, discard): no branch and no commit changes, so only the status is read again.
    pub fn op_index<T: Send + 'static>(
        &mut self,
        label: impl Into<SharedString>,
        f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Project, Result<T, String>, &mut Context<Project>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.queue_op(label.into(), f, done, Refresh::STATUS, cx);
    }

    /// Like `op`, for a commit: it takes its turn behind the stages asked for before it.
    pub fn op_commit<T: Send + 'static>(
        &mut self,
        label: impl Into<SharedString>,
        f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Project, Result<T, String>, &mut Context<Project>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.queue_op(label.into(), f, done, Refresh::ALL, cx);
    }

    fn queue_op<T: Send + 'static>(
        &mut self,
        label: SharedString,
        f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Project, Result<T, String>, &mut Context<Project>) + 'static,
        after: Refresh,
        cx: &mut Context<Self>,
    ) {
        self.busy.push(label.clone());
        cx.notify();
        self.index_queue.push_back(Box::new(move |this, cx| {
            this.run_op(
                label,
                f,
                move |this, res, cx| {
                    this.index_busy = false;
                    done(this, res, cx);
                    this.next_index_op(cx);
                },
                after,
                cx,
            )
        }));
        self.next_index_op(cx);
    }

    fn next_index_op(&mut self, cx: &mut Context<Self>) {
        if self.index_busy {
            return;
        }
        if let Some(run) = self.index_queue.pop_front() {
            self.index_busy = true;
            run(self, cx);
        }
    }

    /// Runs an operation whose label is in `busy` already.
    fn run_op<T: Send + 'static>(
        &mut self,
        label: SharedString,
        f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Project, Result<T, String>, &mut Context<Project>) + 'static,
        after: Refresh,
        cx: &mut Context<Self>,
    ) {
        let task = self.call(cx, f);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(at) = this.busy.iter().position(|l| *l == label) {
                    this.busy.remove(at);
                }
                if let Err(e) = &result {
                    let title = label.trim_end_matches('…').to_string();
                    cx.emit(ProjectEvent::Notify(Notice::error(format!("{title} failed"), e.clone())));
                }
                done(this, result, cx);
                this.refresh(after, cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn open(&mut self, item: CenterItem, cx: &mut Context<Self>) {
        cx.emit(ProjectEvent::Open(item));
    }

    pub fn notify(&mut self, notice: Notice, cx: &mut Context<Self>) {
        cx.emit(ProjectEvent::Notify(notice));
    }

    pub fn select_commit(&mut self, oid: Option<String>, cx: &mut Context<Self>) {
        self.selected_commit = oid;
        cx.notify();
    }

    pub fn reveal_commit(&mut self, oid: String, cx: &mut Context<Self>) {
        self.selected_commit = Some(oid.clone());
        cx.emit(ProjectEvent::Open(CenterItem::Graph));
        cx.emit(ProjectEvent::RevealCommit(oid));
        cx.notify();
    }
}

/// Sample reviews for screenshots (`GITNOOB_REVIEW_FIXTURE=1`): one on the checked-out branch.
#[cfg(debug_assertions)]
fn fixture_reviews(head: Option<String>) -> Vec<gitnoob_core::forge::Review> {
    let make = |number: i64, title: &str, author: &str, branch: &str, draft: bool, checks: &str| gitnoob_core::forge::Review {
        number,
        title: title.into(),
        author: author.into(),
        state: "open".into(),
        draft,
        source_branch: branch.into(),
        target_branch: "master".into(),
        url: String::new(),
        updated_at: String::new(),
        is_current: head.as_deref() == Some(branch),
        head_sha: String::new(),
        source: None,
        warning: None,
        checks: Some(checks.into()),
        review_state: None,
    };
    vec![
        make(128, "Fix the postal code check for Belgian addresses", "AVMG20", head.as_deref().unwrap_or("master"), false, "success"),
        make(131, "Return label for RMA orders", "AVMG20", "ASANA-1210580957476580", false, "pending"),
        make(97, "Credit payment for showrooms", "colleague", "ASANA-1210580957539932", true, "failure"),
    ]
}
