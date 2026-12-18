//! The pull / merge request page: a center tab per review.
//!
//! Layout (Zed's agent panel / Delta threads in spirit): a header with the title, state and the
//! actions, a row of tabs (Conversation · Files · Commits · Checks), and the tab's page. The
//! conversation is one readable column of threads with a facts rail on the right; the files tab
//! is the changed-file list of a commit (on the right) next to one file at a time: its diff
//! (gpui-component's `Diff`, with threads, drafts and pending remarks drawn under their lines) or,
//! after Tab, its whole text at the review's head. Drawing lives in `review_conversation.rs`,
//! `review_files.rs` and `review_dialogs.rs`; this file holds the state, the loading and every
//! action. OWNER: core agent.
use crate::changes_list::{self, Entry, Row};
use crate::editor::{EditorEvent, FileEditor, Source};
use crate::project::Project;
use crate::review_model::{Folded, LineKey, Thread, Tone, check_look, fold_threads, merge_summary, when};
use crate::review_store::{self, KeptDrafts};
use crate::review_ui::*;
use crate::theme::{u, ui};
use crate::views::{Notice, ViewEvent};
use gitnoob_core::commands;
use gitnoob_core::config::ForgeKind;
use gitnoob_core::forge::{
    Member, PendingComment, Review, ReviewComment, ReviewCommit, ReviewDetail, ReviewFileChange, ReviewStatus,
};
use gitnoob_core::state::AppState;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::diff::{DiffFile, DiffMode, DiffState};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenu};
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use std::collections::{HashMap, HashSet};

actions!(review_view, [ReviewPrevFile, ReviewNextFile]);

fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // The file tab's keys first, so these come later and win where both match.
        crate::file_tab::bind_keys(cx);
        cx.bind_keys([
            // ↑ ↓ in a review's diff walk its files, like a commit's.
            KeyBinding::new("up", ReviewPrevFile, Some("ReviewFiles > Diff")),
            KeyBinding::new("down", ReviewNextFile, Some("ReviewFiles > Diff")),
            // Tab in the read-only file goes back to its diff instead of indenting.
            KeyBinding::new("tab", crate::actions::SwitchFileMode, Some("ReviewFiles > read_only > Input")),
        ]);
    });
}

/// What the forge said the merge was refused for when the head moved since the page loaded.
pub const HEAD_MOVED: &str = "New commits were pushed to this branch";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Conversation,
    Files,
    Commits,
    Checks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileFilter {
    All,
    Unread,
    Open,
}

/// Everything the forge says about one review, as loaded (or from the dev fixture).
#[derive(Clone, Default)]
pub struct ReviewData {
    pub review: Option<Review>,
    pub detail: Option<ReviewDetail>,
    pub comments: Vec<ReviewComment>,
    pub files: Vec<ReviewFileChange>,
    pub commits: Vec<ReviewCommit>,
    pub status: Option<ReviewStatus>,
}

pub struct ReviewView {
    pub(crate) project: Entity<Project>,
    /// The pane's width (unzoomed px): narrow panes stack the conversation's side rail under
    /// it and narrow the file list.
    pub(crate) width: f32,
    /// The review shown; 0 while the branch's review is being looked up, or when it has none.
    pub(crate) number: i64,
    /// Opened as "the review of the checked out branch".
    pub(crate) for_branch: bool,
    /// The branch has no review (only when `for_branch`).
    pub(crate) no_review: bool,
    pub(crate) focus: FocusHandle,
    pub(crate) gitlab: bool,
    /// The forge account of the active profile.
    pub(crate) me: Option<String>,
    /// `kind@host/owner/name`, for keeping drafts per review.
    forge_key: String,

    pub(crate) review: Option<Review>,
    pub(crate) detail: Option<ReviewDetail>,
    pub(crate) comments: Vec<ReviewComment>,
    pub(crate) folded: Folded,
    pub(crate) files: Vec<ReviewFileChange>,
    pub(crate) commits: Vec<ReviewCommit>,
    pub(crate) status: Option<ReviewStatus>,
    pub(crate) loading: Loading,
    pub(crate) errors: Vec<String>,

    pub(crate) tab: Tab,
    pub(crate) viewed: HashSet<String>,
    pub(crate) selected_path: Option<String>,
    pub(crate) filter: FileFilter,
    pub(crate) diff: Entity<DiffState>,
    pub(crate) split: bool,
    /// Each file's parsed patch, by path. The diff holds only the selected one.
    pub(crate) parsed: HashMap<String, DiffFile>,
    /// The file the diff holds now.
    shown_path: Option<String>,
    /// Files open as their whole text at the head (File) instead of their diff. Kept for the
    /// next files, like a commit's.
    pub(crate) as_file: bool,
    /// The selected file's read-only text in File mode.
    file_editor: Option<(String, Entity<FileEditor>, Subscription)>,
    /// Folders folded in the file list's tree.
    pub(crate) rail_collapsed: HashSet<String>,
    pub(crate) rail_scroll: ScrollHandle,

    /// The line an inline remark is being written on.
    pub(crate) draft: Option<LineKey>,
    pub(crate) draft_input: Entity<TextareaState>,
    /// Line remarks held back until the verdict carries them.
    pub(crate) pending: Vec<PendingComment>,
    /// The thread a reply is being written in (its root id).
    pub(crate) replying: Option<i64>,
    pub(crate) reply_input: Entity<TextareaState>,
    pub(crate) talk_input: Entity<TextareaState>,
    pub(crate) editing: bool,
    pub(crate) title_input: Entity<InputState>,
    pub(crate) body_input: Entity<TextareaState>,
    /// Settled threads the user unfolded.
    pub(crate) unfolded: HashSet<i64>,
    /// The action in flight, named for its button ("merge", "approve"…).
    pub(crate) acting: Option<SharedString>,
    pub(crate) error: Option<String>,
    /// Half-written remarks per line, kept with the drafts.
    line_drafts: std::collections::HashMap<String, String>,
    /// The kept composer text, set on the next frame (setting a value needs a window).
    pending_talk: Option<String>,
    generation: u64,
    pub(crate) fixture: bool,
    dialog_shown: bool,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Copy, Default)]
pub struct Loading {
    pub detail: bool,
    pub comments: bool,
    pub files: bool,
    pub commits: bool,
    pub status: bool,
}

impl EventEmitter<ViewEvent> for ReviewView {}

impl ReviewView {
    pub fn new(project: Entity<Project>, number: u64, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let textarea = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder))
        };
        let draft_input = textarea("Leave a remark on this line… (⌘↵ adds it to your review)", window, cx);
        let reply_input = textarea("Reply… (⌘↵ sends)", window, cx);
        let talk_input = textarea("Write a comment… Markdown works. (⌘↵ sends)", window, cx);
        let body_input = textarea("Describe the change…", window, cx);
        let title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let diff = cx.new(|cx| DiffState::new(Vec::<DiffFile>::new(), cx).with_mode(DiffMode::Unified));
        set_highlighter(&diff, cx);

        let mut subs = Vec::new();
        // The highlighter hands out finished colours: a theme switch has to colour the diff again.
        subs.push(cx.observe_global::<gpui_component::Theme>({
            let diff = diff.clone();
            let mut shown = cx.theme().highlight_theme.clone();
            move |_, cx| {
                if !std::sync::Arc::ptr_eq(&shown, &cx.theme().highlight_theme) {
                    shown = cx.theme().highlight_theme.clone();
                    set_highlighter(&diff, cx);
                }
            }
        }));
        subs.push(cx.subscribe_in(&talk_input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { secondary: true, .. } => this.post(window, cx),
            InputEvent::Change => this.keep_drafts(cx),
            _ => {}
        }));
        subs.push(cx.subscribe_in(&reply_input, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = ev {
                if let Some(id) = this.replying {
                    this.reply(id, window, cx);
                }
            }
        }));
        subs.push(cx.subscribe_in(&draft_input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { secondary: true, .. } => this.queue_draft(window, cx),
            InputEvent::Change => {
                if let Some(key) = this.draft.clone() {
                    let text = this.draft_input.read(cx).value().to_string();
                    this.line_drafts.insert(line_draft_key(&key), text);
                    this.keep_drafts(cx);
                }
            }
            _ => {}
        }));

        let fixture = cfg!(debug_assertions) && std::env::var_os("GITNOOB_REVIEW_FIXTURE").is_some();
        let mut this = ReviewView {
            width: 1000.,
            project,
            number: number as i64,
            for_branch: number == 0,
            no_review: false,
            focus: cx.focus_handle(),
            gitlab: false,
            me: None,
            forge_key: String::new(),
            review: None,
            detail: None,
            comments: Vec::new(),
            folded: Folded::default(),
            files: Vec::new(),
            commits: Vec::new(),
            status: None,
            loading: Loading { detail: true, comments: true, files: true, commits: true, status: true },
            errors: Vec::new(),
            tab: Tab::Conversation,
            viewed: HashSet::new(),
            selected_path: None,
            filter: FileFilter::All,
            diff,
            split: false,
            parsed: HashMap::new(),
            shown_path: None,
            as_file: false,
            file_editor: None,
            rail_collapsed: HashSet::new(),
            rail_scroll: ScrollHandle::new(),
            draft: None,
            draft_input,
            pending: Vec::new(),
            replying: None,
            reply_input,
            talk_input,
            editing: false,
            title_input,
            body_input,
            unfolded: HashSet::new(),
            acting: None,
            error: None,
            line_drafts: Default::default(),
            pending_talk: None,
            generation: 0,
            fixture,
            dialog_shown: false,
            _subs: subs,
        };
        if fixture {
            this.load_fixture(window, cx);
        } else {
            this.start(window, cx);
        }
        this
    }

    pub fn title(&self, _cx: &App) -> SharedString {
        if self.number == 0 {
            return if self.no_review { "No review".into() } else { "Review".into() };
        }
        let r = review_ref(self.number, self.gitlab);
        match self.detail.as_ref().map(|d| d.title.as_str()).or(self.review.as_ref().map(|r| r.title.as_str())) {
            Some(t) => format!("{r} {t}").into(),
            None => r.into(),
        }
    }

    // --- loading ----------------------------------------------------------------------------

    fn call<T: Send + 'static>(
        &self,
        cx: &App,
        f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
    ) -> Task<Result<T, String>> {
        self.project.read(cx).call(cx, f)
    }

    /// Asks who we are and on which forge, finds the review when opened for the branch, then
    /// loads it.
    fn start(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let for_branch = self.for_branch;
        let number = self.number;
        let task = self.call(cx, move |s| {
            let status = gitnoob_core::rt::block_on(gitnoob_core::forge::status(s));
            let me = gitnoob_core::rt::block_on(gitnoob_core::forge::me(s)).ok().map(|u| u.login);
            // The list entry carries what the detail does not: the fork the branch is in.
            let reviews = commands::forge_reviews(s);
            let review = match &reviews {
                Ok(list) if for_branch => list.iter().find(|r| r.is_current).cloned(),
                Ok(list) => list.iter().find(|r| r.number == number).cloned(),
                Err(_) => None,
            };
            if for_branch {
                if let Err(e) = &reviews {
                    return Err(e.clone());
                }
            }
            Ok((status, me, review))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok((status, me, review)) => {
                    this.gitlab = status.kind == ForgeKind::GitLab;
                    this.me = me;
                    this.forge_key = match &status.slug {
                        Some(slug) => format!("{:?}@{}/{}/{}", status.kind, status.host, slug.owner, slug.name).to_lowercase(),
                        None => "unknown".into(),
                    };
                    if this.for_branch {
                        match &review {
                            Some(r) => this.number = r.number,
                            None => {
                                this.no_review = true;
                                this.loading = Loading::default();
                                cx.emit(ViewEvent::TitleChanged);
                                cx.notify();
                                return;
                            }
                        }
                    }
                    this.review = review;
                    this.recall_drafts(cx);
                    this.load_all(cx);
                    cx.emit(ViewEvent::TitleChanged);
                }
                Err(e) => {
                    this.loading = Loading::default();
                    this.errors = vec![e];
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// (Re)loads everything about the review, each part on its own so the page fills in as the
    /// answers arrive. Answers for an older generation (a reload since) are dropped.
    pub(crate) fn load_all(&mut self, cx: &mut Context<Self>) {
        if self.fixture || self.number == 0 {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let number = self.number;
        self.loading = Loading { detail: true, comments: true, files: true, commits: true, status: true };
        self.errors.clear();
        cx.notify();

        let detail = self.call(cx, move |s| commands::forge_review_detail(s, number));
        self.land(detail, generation, |this, r, _| {
            this.loading.detail = false;
            match r {
                Ok(d) => this.detail = Some(d),
                Err(e) => this.errors.push(e),
            }
        }, cx);
        self.load_comments(cx);
        let files = self.call(cx, move |s| commands::forge_review_files(s, number));
        self.land(files, generation, |this, r, cx| {
            this.loading.files = false;
            match r {
                Ok(files) => this.set_files(files, cx),
                Err(e) => this.errors.push(format!("Files: {e}")),
            }
        }, cx);
        let commits = self.call(cx, move |s| commands::forge_review_commits(s, number));
        self.land(commits, generation, |this, r, _| {
            this.loading.commits = false;
            match r {
                Ok(c) => this.commits = c,
                Err(e) => this.errors.push(format!("Commits: {e}")),
            }
        }, cx);
        self.load_status(cx);
    }

    fn land<T: 'static>(
        &self,
        task: Task<Result<T, String>>,
        generation: u64,
        apply: impl FnOnce(&mut Self, Result<T, String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    apply(this, result, cx);
                    cx.emit(ViewEvent::TitleChanged);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn load_comments(&mut self, cx: &mut Context<Self>) {
        if self.fixture {
            return;
        }
        let number = self.number;
        self.loading.comments = true;
        let task = self.call(cx, move |s| commands::forge_review_comments(s, number));
        self.land(task, self.generation, |this, r, _| {
            this.loading.comments = false;
            match r {
                Ok(c) => this.set_comments(c),
                Err(e) => this.errors.push(format!("Comments: {e}")),
            }
        }, cx);
    }

    pub(crate) fn load_status(&mut self, cx: &mut Context<Self>) {
        if self.fixture {
            return;
        }
        let number = self.number;
        self.loading.status = true;
        cx.notify();
        let task = self.call(cx, move |s| commands::forge_review_status(s, number));
        self.land(task, self.generation, |this, r, _| {
            this.loading.status = false;
            this.status = r.ok();
        }, cx);
    }

    /// The detail, the standing and the comments again: after most actions.
    pub(crate) fn refresh_conversation(&mut self, cx: &mut Context<Self>) {
        if self.fixture {
            cx.notify();
            return;
        }
        let number = self.number;
        let task = self.call(cx, move |s| commands::forge_review_detail(s, number));
        self.land(task, self.generation, |this, r, _| {
            if let Ok(d) = r {
                this.detail = Some(d);
            }
        }, cx);
        self.load_status(cx);
        self.load_comments(cx);
    }

    pub(crate) fn set_comments(&mut self, comments: Vec<ReviewComment>) {
        self.folded = fold_threads(&comments);
        self.comments = comments;
    }

    pub(crate) fn set_files(&mut self, files: Vec<ReviewFileChange>, cx: &mut Context<Self>) {
        self.parsed.clear();
        for f in &files {
            match DiffFile::parse(&file_patch(f)) {
                Ok(list) => {
                    if let Some(d) = list.into_iter().next() {
                        // The app's language names (a `.phtml` template is PHP), for `set_highlighter`.
                        let d = d.with_language(crate::editor_lang::for_path(&f.path));
                        self.parsed.insert(f.path.clone(), d);
                    }
                }
                Err(e) => self.errors.push(format!("Could not read the diff of {}: {}", f.path, e.message())),
            }
        }
        self.files = files;
        // The head may have moved: everything shown is read again.
        self.shown_path = None;
        self.file_editor = None;
        let keep = self.selected_path.clone().filter(|p| self.files.iter().any(|f| &f.path == p));
        match keep.or_else(|| self.visible_files().into_iter().next()) {
            Some(path) => self.show_file(path, cx),
            None => {
                self.selected_path = None;
                self.diff.update(cx, |d, cx| d.set_files(Vec::<DiffFile>::new(), cx));
            }
        }
    }

    fn load_fixture(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let data = crate::review_fixture::data();
        self.gitlab = false;
        self.me = Some("arno".into());
        self.forge_key = "fixture".into();
        self.number = data.review.as_ref().map(|r| r.number).unwrap_or(1);
        let (mut review, mut detail) = (data.review, data.detail);
        // `GITNOOB_REVIEW_HEAD=<sha>`: a commit in the scratch repository stands in for the head.
        if let Ok(head) = std::env::var("GITNOOB_REVIEW_HEAD") {
            if let Some(r) = review.as_mut() {
                r.head_sha = head.clone();
            }
            if let Some(d) = detail.as_mut() {
                d.head_sha = head;
            }
        }
        self.review = review;
        self.detail = detail;
        self.set_comments(data.comments);
        self.set_files(data.files, cx);
        self.commits = data.commits;
        self.status = data.status;
        self.loading = Loading::default();
        if let Ok(tab) = std::env::var("GITNOOB_REVIEW_TAB") {
            self.tab = match tab.as_str() {
                "files" => Tab::Files,
                "commits" => Tab::Commits,
                "checks" => Tab::Checks,
                _ => Tab::Conversation,
            };
        }
        self.pending.push(PendingComment { path: "src/review.rs".into(), line: 4, side: "new".into(), body: "Could this use `when()` instead?".into() });
    }

    // --- drafts kept on disk ----------------------------------------------------------------

    fn drafts_id(&self) -> String {
        format!("{}#{}", self.forge_key, self.number)
    }

    fn recall_drafts(&mut self, cx: &mut Context<Self>) {
        let Some(kept) = review_store::recall(&self.drafts_id()) else { return };
        self.pending = kept.pending;
        self.line_drafts = kept.lines;
        let talk = kept.talk;
        if !talk.is_empty() {
            self.pending_talk = Some(talk);
            cx.notify();
        }
    }

    pub(crate) fn keep_drafts(&mut self, cx: &mut Context<Self>) {
        if self.fixture || self.number == 0 {
            return;
        }
        let kept = KeptDrafts {
            at: crate::review_model::now_secs() * 1000,
            talk: self.talk_input.read(cx).value().to_string(),
            lines: self.line_drafts.clone(),
            pending: self.pending.clone(),
        };
        review_store::keep(&self.drafts_id(), kept);
    }

    // --- actions ----------------------------------------------------------------------------

    /// Runs a forge action: names it for its button, shows its error, and hands the answer on.
    pub(crate) fn act<T: Send + 'static>(
        &mut self,
        name: &'static str,
        f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.acting.is_some() {
            return;
        }
        if self.fixture {
            self.project.update(cx, |p, cx| p.notify(Notice::info(format!("{name}: not sent (fixture)")), cx));
            return;
        }
        self.acting = Some(name.into());
        self.error = None;
        cx.notify();
        let task = self.call(cx, f);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.acting = None;
                match result {
                    Ok(v) => done(this, v, window, cx),
                    Err(e) => {
                        this.error = Some(e.clone());
                        let project = this.project.clone();
                        project.update(cx, |p, cx| p.notify(Notice::error(action_title(name), e), cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.talk_input.read(cx).value().to_string();
        if body.trim().is_empty() {
            return;
        }
        let number = self.number;
        self.act("comment", move |s| commands::forge_post_comment(s, number, body), |this, _, window, cx| {
            this.talk_input.update(cx, |i, cx| i.set_value("", window, cx));
            this.keep_drafts(cx);
            this.refresh_conversation(cx);
        }, window, cx);
    }

    pub(crate) fn reply(&mut self, parent: i64, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.reply_input.read(cx).value().to_string();
        if body.trim().is_empty() {
            return;
        }
        let number = self.number;
        self.act("reply", move |s| commands::forge_reply_comment(s, number, parent, body), |this, _, window, cx| {
            this.reply_input.update(cx, |i, cx| i.set_value("", window, cx));
            this.replying = None;
            this.refresh_conversation(cx);
        }, window, cx);
    }

    pub(crate) fn start_reply(&mut self, root: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.replying != Some(root) {
            self.reply_input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.replying = Some(root);
        self.reply_input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    /// Quotes a remark into the conversation composer.
    pub(crate) fn quote(&mut self, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.talk_input.read(cx).value().to_string();
        let next = crate::review_model::quoted_into(&held, body);
        self.talk_input.update(cx, |i, cx| {
            i.set_value(next, window, cx);
            i.focus(window, cx);
        });
        self.tab = Tab::Conversation;
        cx.notify();
    }

    pub(crate) fn begin_draft(&mut self, key: LineKey, window: &mut Window, cx: &mut Context<Self>) {
        let held = self
            .pending
            .iter()
            .find(|p| p.path == key.0 && p.side == key.1 && p.line == key.2)
            .map(|p| p.body.clone())
            .or_else(|| self.line_drafts.get(&line_draft_key(&key)).cloned())
            .unwrap_or_default();
        self.draft_input.update(cx, |i, cx| {
            i.set_value(held, window, cx);
            i.focus(window, cx);
        });
        self.draft = Some(key.clone());
        self.as_file = false;
        self.reveal_file(key.0, cx);
    }

    pub(crate) fn cancel_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.draft.take() {
            self.line_drafts.remove(&line_draft_key(&key));
            self.keep_drafts(cx);
        }
        cx.notify();
    }

    /// Holds the draft back for the verdict: one pending remark per line.
    pub(crate) fn queue_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.draft.clone() else { return };
        let body = self.draft_input.read(cx).value().to_string();
        if body.trim().is_empty() {
            return;
        }
        self.pending.retain(|p| !(p.path == key.0 && p.side == key.1 && p.line == key.2));
        self.pending.push(PendingComment { path: key.0.clone(), line: key.2, side: key.1.clone(), body });
        self.line_drafts.remove(&line_draft_key(&key));
        self.draft = None;
        self.draft_input.update(cx, |i, cx| i.set_value("", window, cx));
        self.keep_drafts(cx);
        cx.notify();
    }

    /// Sends the draft as a remark of its own, now.
    pub(crate) fn send_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.draft.clone() else { return };
        let body = self.draft_input.read(cx).value().to_string();
        if body.trim().is_empty() {
            return;
        }
        let one = PendingComment { path: key.0.clone(), line: key.2, side: key.1.clone(), body };
        let (number, head, base, start) = self.shas();
        self.act(
            "comment",
            move |s| commands::forge_add_diff_comment(s, number, head, base, start, one.path, one.line, one.side, one.body),
            move |this, _, window, cx| {
                this.line_drafts.remove(&line_draft_key(&key));
                this.draft = None;
                this.draft_input.update(cx, |i, cx| i.set_value("", window, cx));
                this.keep_drafts(cx);
                this.refresh_conversation(cx);
            },
            window,
            cx,
        );
    }

    pub(crate) fn drop_pending(&mut self, key: &LineKey, cx: &mut Context<Self>) {
        self.pending.retain(|p| !(p.path == key.0 && p.side == key.1 && p.line == key.2));
        self.keep_drafts(cx);
        cx.notify();
    }

    fn shas(&self) -> (i64, String, String, String) {
        let d = self.detail.as_ref();
        let head = d.map(|d| d.head_sha.clone()).filter(|s| !s.is_empty()).or_else(|| self.review.as_ref().map(|r| r.head_sha.clone())).unwrap_or_default();
        (self.number, head, d.map(|d| d.base_sha.clone()).unwrap_or_default(), d.map(|d| d.start_sha.clone()).unwrap_or_default())
    }

    /// Hands down a verdict with the held-back remarks. GitHub sends them inside the review;
    /// GitLab has no such thing, so each is posted first, leaving only the unsent on a failure.
    pub(crate) fn verdict(&mut self, event: &'static str, body: String, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.pending.clone();
        let gitlab = self.gitlab;
        let (number, head, base, start) = self.shas();
        self.act(
            event,
            move |s| {
                let mut sent = 0;
                if gitlab {
                    for one in &pending {
                        commands::forge_add_diff_comment(s, number, head.clone(), base.clone(), start.clone(), one.path.clone(), one.line, one.side.clone(), one.body.clone())
                            .map_err(|e| format!("{e} ({sent} of {} remarks were sent)", pending.len()))?;
                        sent += 1;
                    }
                }
                let comments = if gitlab { Vec::new() } else { pending };
                commands::forge_submit_review(s, number, event.to_string(), body, Some(comments))
            },
            |this, _, _, cx| {
                this.pending.clear();
                this.keep_drafts(cx);
                this.refresh_conversation(cx);
                let project = this.project.clone();
                project.update(cx, |p, cx| p.notify(Notice::success("Review sent"), cx));
            },
            window,
            cx,
        );
    }

    pub(crate) fn resolve_thread(&mut self, root: i64, resolved: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.comments.iter().find(|c| c.id == root).map(|c| c.thread.clone()) else { return };
        if thread_id.is_empty() {
            return;
        }
        // Optimistic: flip it now, put it back if the forge refuses.
        let flip = move |this: &mut Self, to: bool| {
            let ids: HashSet<i64> = this.thread_ids(root);
            for c in this.comments.iter_mut().filter(|c| ids.contains(&c.id)) {
                c.resolved = to;
            }
            let comments = std::mem::take(&mut this.comments);
            this.set_comments(comments);
        };
        flip(self, resolved);
        let number = self.number;
        if self.fixture {
            cx.notify();
            return;
        }
        let task = self.call(cx, move |s| commands::forge_resolve_thread(s, number, thread_id, resolved));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    flip(this, !resolved);
                    let project = this.project.clone();
                    project.update(cx, |p, cx| p.notify(Notice::error("Could not settle the thread", e), cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn thread_ids(&self, root: i64) -> HashSet<i64> {
        let thread: Option<&Thread> = self.folded.talk.iter().chain(self.folded.diff_threads()).find(|t| t.root.id == root);
        thread.map(|t| std::iter::once(t.root.id).chain(t.replies.iter().map(|c| c.id)).collect()).unwrap_or_default()
    }

    pub(crate) fn delete_comment(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.comments.iter().find(|c| c.id == id).map(|c| c.kind.clone()) else { return };
        let before = self.comments.clone();
        let after: Vec<ReviewComment> = before.iter().filter(|c| c.id != id).cloned().collect();
        self.set_comments(after);
        let number = self.number;
        if self.fixture {
            cx.notify();
            return;
        }
        let task = self.call(cx, move |s| commands::forge_delete_comment(s, number, id, kind));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.refresh_conversation(cx),
                    Err(e) => {
                        this.set_comments(before);
                        let project = this.project.clone();
                        project.update(cx, |p, cx| p.notify(Notice::error("Could not delete the comment", e), cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn set_people(&mut self, assignees: Vec<Member>, reviewers: Vec<Member>, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number;
        self.act("people", move |s| commands::forge_set_review_people(s, number, assignees, reviewers), |this, _, _, cx| {
            this.refresh_conversation(cx)
        }, window, cx);
    }

    pub(crate) fn set_labels(&mut self, labels: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number;
        self.act("labels", move |s| commands::forge_set_labels(s, number, labels), |this, _, _, cx| this.refresh_conversation(cx), window, cx);
    }

    pub(crate) fn rerequest(&mut self, login: String, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number;
        self.act("rerequest", move |s| commands::forge_rerequest_review(s, number, login), |this, _, _, cx| this.refresh_conversation(cx), window, cx);
    }

    pub(crate) fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (title, body) = self.detail.as_ref().map(|d| (d.title.clone(), d.body.clone())).unwrap_or_default();
        self.title_input.update(cx, |i, cx| i.set_value(title, window, cx));
        self.body_input.update(cx, |i, cx| i.set_value(body, window, cx));
        self.editing = true;
        self.tab = Tab::Conversation;
        cx.notify();
    }

    pub(crate) fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title_input.read(cx).value().trim().to_string();
        let body = self.body_input.read(cx).value().to_string();
        if title.is_empty() {
            return;
        }
        let number = self.number;
        self.act("edit", move |s| commands::forge_update_review(s, number, title, body), |this, _, _, cx| {
            this.editing = false;
            this.refresh_conversation(cx);
            cx.emit(ViewEvent::TitleChanged);
        }, window, cx);
    }

    pub(crate) fn set_draft_state(&mut self, draft: bool, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number;
        self.act(if draft { "draft" } else { "ready" }, move |s| commands::forge_set_draft(s, number, draft), |this, _, _, cx| {
            this.refresh_conversation(cx)
        }, window, cx);
    }

    pub(crate) fn set_state(&mut self, action: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number;
        self.act(action, move |s| commands::forge_set_review_state(s, number, action.to_string()), |this, _, _, cx| {
            this.refresh_conversation(cx)
        }, window, cx);
    }

    /// Checks out the review's branch, adding the fork as a remote when it lives in one.
    pub(crate) fn checkout(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target() else { return };
        self.project.update(cx, |p, cx| {
            p.op("Checking out the review…", move |s| commands::checkout_review(s, target), |p, r, cx| {
                if let Ok(msg) = r {
                    p.notify(Notice::success(msg), cx);
                }
            }, cx)
        });
    }

    fn target(&self) -> Option<gitnoob_core::review::ReviewTarget> {
        let branch = self.detail.as_ref().map(|d| d.source_branch.clone()).or(self.review.as_ref().map(|r| r.source_branch.clone()))?;
        let source = self.review.as_ref().and_then(|r| r.source.as_ref()).map(|s| gitnoob_core::review::Source {
            owner: s.owner.clone(),
            ssh_url: s.ssh_url.clone(),
            https_url: s.https_url.clone(),
            is_fork: s.is_fork,
        });
        Some(gitnoob_core::review::ReviewTarget { number: self.number, branch, head_sha: self.shas().1, source })
    }

    pub(crate) fn url(&self) -> String {
        self.detail.as_ref().map(|d| d.url.clone()).or(self.review.as_ref().map(|r| r.url.clone())).unwrap_or_default()
    }

    pub(crate) fn state_name(&self) -> String {
        let s = self.detail.as_ref().map(|d| d.state.clone()).or(self.review.as_ref().map(|r| r.state.clone())).unwrap_or_default();
        if s == "opened" { "open".into() } else { s }
    }

    pub(crate) fn is_draft(&self) -> bool {
        self.detail.as_ref().map(|d| d.draft).or(self.review.as_ref().map(|r| r.draft)).unwrap_or(false)
    }

    pub(crate) fn settled(&self) -> bool {
        matches!(self.state_name().as_str(), "merged" | "closed")
    }

    pub(crate) fn forge_name(&self) -> &'static str {
        if self.gitlab { "GitLab" } else { "GitHub" }
    }

    pub(crate) fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Files && self.selected_path.is_none() {
            if let Some(path) = self.visible_files().into_iter().next() {
                self.show_file(path, cx);
            }
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        if key == "escape" {
            if self.draft.is_some() {
                self.cancel_draft(cx);
            } else if self.replying.is_some() {
                self.replying = None;
                cx.notify();
            } else if self.editing {
                self.editing = false;
                cx.notify();
            } else {
                return;
            }
            cx.stop_propagation();
        } else if m.alt && (key == "left" || key == "right") {
            self.step_file(if key == "left" { -1 } else { 1 }, cx);
            cx.stop_propagation();
        } else if self.tab == Tab::Files && !m.modified() && (key == "up" || key == "down") {
            // Reaches here only when no input took the key (a remark box, the file's text).
            self.step_file(if key == "up" { -1 } else { 1 }, cx);
            cx.stop_propagation();
        } else if self.tab == Tab::Files && (m.platform || m.control) && key == "enter" && self.draft.is_none() {
            self.viewed_next(window, cx);
            cx.stop_propagation();
        }
    }

    // --- drawing ----------------------------------------------------------------------------

    fn render_header(&mut self, cx: &mut Context<Self>) -> Div {
        let c = ui(cx);
        let state = self.state_name();
        let draft = self.is_draft();
        let (state_label, state_color, state_icon) = match (state.as_str(), draft) {
            ("merged", _) => ("Merged", hsla(286. / 360., 0.6, 0.66, 1.), "git-merge"),
            ("closed", _) => ("Closed", c.danger, "circle-x"),
            (_, true) => ("Draft", c.muted, "git-pull-request"),
            _ => ("Open", c.success, "git-pull-request"),
        };
        let title = self.detail.as_ref().map(|d| d.title.clone()).or(self.review.as_ref().map(|r| r.title.clone())).unwrap_or_else(|| "Reading the review…".into());
        let author = self.detail.as_ref().map(|d| d.author.clone());
        let (source, target) = self
            .detail
            .as_ref()
            .map(|d| (d.source_branch.clone(), d.target_branch.clone()))
            .or(self.review.as_ref().map(|r| (r.source_branch.clone(), r.target_branch.clone())))
            .unwrap_or_default();
        let (adds, dels) = self.files.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
        let open_threads = self.folded.open_threads();
        let mine = self.me.clone();
        let my_remarks = self.comments.iter().filter(|c| Some(&c.author.login) == mine.as_ref()).count();
        let acting = self.acting.clone();
        let busy = acting.is_some();
        let weak = cx.entity().downgrade();
        let url = self.url();
        let forge = self.forge_name();
        let mono = cx.theme().mono_font_family.clone();
        let gitlab = self.gitlab;
        let number = self.number;
        let settled = self.settled();
        let created = self.detail.as_ref().map(|d| d.created_at.clone()).unwrap_or_default();

        let tabs = [
            (Tab::Conversation, "Conversation", "message-square", self.folded.talk.len() + open_threads),
            (Tab::Files, "Files", "file-diff", self.files.len()),
            (Tab::Commits, "Commits", "git-commit-horizontal", self.commits.len()),
            (Tab::Checks, "Checks", check_look(self.status.as_ref().map(|s| s.checks_state.as_str()).unwrap_or("")).icon.trim_start_matches("icons/").trim_end_matches(".svg"), self.status.as_ref().map(|s| s.checks.len()).unwrap_or(0)),
        ];
        let checks_tone = check_look(self.status.as_ref().map(|s| s.checks_state.as_str()).unwrap_or("")).tone;
        // A narrow pane: tabs show their icon and count (the name in a tooltip), line 2 wraps.
        let narrow = self.width < 760.;

        let review_badge = if !self.pending.is_empty() {
            Some((self.pending.len(), c.warning))
        } else if my_remarks > 0 {
            Some((my_remarks, c.muted))
        } else {
            None
        };

        v_flex()
            .flex_none()
            .w_full()
            .bg(c.title_bar)
            .border_b_1()
            .border_color(c.border)
            .px(u(20.))
            .pt(u(14.))
            .gap(u(8.))
            // Line 1: number, title, state, actions.
            .child(
                h_flex()
                    .gap(u(10.))
                    .min_w_0()
                    .child(div().flex_none().text_size(u(18.)).text_color(c.muted).child(review_ref(number, gitlab)))
                    .child(div().flex_1().min_w_0().truncate().text_size(u(18.)).font_weight(FontWeight::SEMIBOLD).text_color(c.text).child(title))
                    .child(
                        h_flex()
                            .flex_none()
                            .gap(u(5.))
                            .px(u(9.))
                            .h(u(24.))
                            .rounded(px(12.))
                            .bg(state_color.opacity(0.15))
                            .text_color(state_color)
                            .text_size(u(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(ico(state_icon).size(u(13.)))
                            .child(state_label),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap(u(2.))
                            .child(icon_btn("rv-refresh", "refresh-cw", "Refresh").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.load_all(cx))))
                            .child(icon_btn("rv-open", "external-link", if gitlab { "Open on GitLab" } else { "Open on GitHub" }).on_click({
                                let url = url.clone();
                                move |_, _, cx| open_url(&url, cx)
                            }))
                            .child(icon_btn("rv-checkout", "git-branch", "Check out the branch").on_click(cx.listener(|this, _, window, cx| this.checkout(window, cx))))
                            .child(
                                icon_btn("rv-more", "ellipsis", "More").dropdown_menu({
                                    let weak = weak.clone();
                                    let url = url.clone();
                                    let source = source.clone();
                                    move |menu: PopupMenu, _, _| {
                                        let w = weak.clone();
                                        let menu = crate::shell_menu::menu(menu)
                                            .item(crate::shell_menu::item("Edit title and description").icon(ico("pencil")).on_click({
                                                let w = w.clone();
                                                move |_, window, cx| {
                                                    w.update(cx, |this, cx| this.begin_edit(window, cx)).ok();
                                                }
                                            }));
                                        let menu = if settled {
                                            menu
                                        } else if draft {
                                            menu.item(crate::shell_menu::item("Mark ready for review").icon(ico("eye")).on_click({
                                                let w = w.clone();
                                                move |_, window, cx| {
                                                    w.update(cx, |this, cx| this.set_draft_state(false, window, cx)).ok();
                                                }
                                            }))
                                        } else {
                                            menu.item(crate::shell_menu::item("Convert back to a draft").icon(ico("pencil")).on_click({
                                                let w = w.clone();
                                                move |_, window, cx| {
                                                    w.update(cx, |this, cx| this.set_draft_state(true, window, cx)).ok();
                                                }
                                            }))
                                        };
                                        menu.item(crate::shell_menu::item("Check out the branch").icon(ico("git-branch")).on_click({
                                            let w = w.clone();
                                            move |_, window, cx| {
                                                w.update(cx, |this, cx| this.checkout(window, cx)).ok();
                                            }
                                        }))
                                        .separator()
                                        .item(crate::shell_menu::item("Copy the link").icon(ico("link")).on_click({
                                            let url = url.clone();
                                            move |_, _, cx| copy(url.clone(), cx)
                                        }))
                                        .item(crate::shell_menu::item("Copy the branch name").icon(ico("copy")).on_click({
                                            let source = source.clone();
                                            move |_, _, cx| copy(source.clone(), cx)
                                        }))
                                        .item(crate::shell_menu::item(format!("Open on {forge}")).icon(ico("external-link")).on_click({
                                            let url = url.clone();
                                            move |_, _, cx| open_url(&url, cx)
                                        }))
                                        .separator()
                                        .item(if state == "closed" {
                                            crate::shell_menu::item("Reopen").icon(ico("rotate-ccw")).on_click({
                                                let w = w.clone();
                                                move |_, window, cx| {
                                                    w.update(cx, |this, cx| this.set_state("reopen", window, cx)).ok();
                                                }
                                            })
                                        } else {
                                            crate::shell_menu::item("Close without merging").icon(ico("circle-x")).danger().disabled(settled).on_click({
                                                let w = w.clone();
                                                move |_, window, cx| {
                                                    w.update(cx, |this, cx| this.set_state("close", window, cx)).ok();
                                                }
                                            })
                                        })
                                    }
                                }),
                            ),
                    ),
            )
            // Line 2: who, when, where to.
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x(u(8.))
                    .gap_y(u(2.))
                    .text_size(u(13.))
                    .text_color(c.muted)
                    .min_w_0()
                    .when_some(author, |el, a| {
                        el.child(initials_avatar(if a.name.is_empty() { &a.login } else { &a.name }, 20., cx))
                            .child(div().text_color(c.text).child(a.login.clone()))
                            .child(format!("opened {}", when(&created)))
                            .child("·")
                    })
                    .child(div().font_family(mono.clone()).text_size(u(12.5)).text_color(c.text).child(source))
                    .child(ico("arrow-right").size(u(12.)))
                    .child(div().font_family(mono).text_size(u(12.5)).text_color(c.text).child(target))
                    .when(!self.files.is_empty(), |el| {
                        el.child("·")
                            .child(format!("{} file{}", self.files.len(), if self.files.len() == 1 { "" } else { "s" }))
                            .child(div().text_color(c.success).child(format!("+{adds}")))
                            .child(div().text_color(c.danger).child(format!("−{dels}")))
                    })
                    .when(open_threads > 0, |el| {
                        el.child("·").child(div().text_color(c.warning).child(format!("{open_threads} open thread{}", if open_threads == 1 { "" } else { "s" })))
                    }),
            )
            // Line 3: tabs, then Review and Merge.
            .child(
                h_flex()
                    .h(u(40.))
                    .gap(u(8.))
                    .child(h_flex().h_full().flex_1().min_w_0().overflow_hidden().gap(u(4.)).children(tabs.into_iter().map(|(tab, label, icon, count)| {
                        let active = self.tab == tab;
                        let icon_color = if tab == Tab::Checks && checks_tone != Tone::None { tone_color(checks_tone, cx) } else if active { c.text } else { c.muted };
                        h_flex()
                            .id(SharedString::from(format!("rv-tab-{label}")))
                            .h_full()
                            .px(u(10.))
                            .gap(u(7.))
                            .cursor_pointer()
                            .border_b_2()
                            .border_color(if active { c.accent } else { transparent_black() })
                            .text_size(u(13.5))
                            .text_color(if active { c.text } else { c.muted })
                            .hover(|s| s.text_color(c.text))
                            .child(ico(icon).size(u(14.)).text_color(icon_color))
                            .when(!narrow, |el| el.child(label))
                            .when(narrow, |el| el.tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(label).build(window, cx)))
                            .when(count > 0, |el| el.child(count_badge(count, active, cx)))
                            .flex_none()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // The page takes the keys (↑ ↓ and Tab in Files).
                                window.focus(&this.focus, cx);
                                this.select_tab(tab, cx);
                            }))
                    })))
                    .child(
                        Button::new("rv-finish")
                            .flex_none()
                            .small()
                            .outline()
                            .icon(ico("message-square"))
                            .label(match review_badge {
                                Some((n, _)) if !self.pending.is_empty() && narrow => format!("{n} pending"),
                                Some((n, _)) if !self.pending.is_empty() => format!("Review · {n} pending"),
                                _ => "Review".to_string(),
                            })
                            .disabled(busy || self.number == 0)
                            .on_click(cx.listener(|_, _, window, cx| crate::review_dialogs::open_finish(cx.entity(), window, cx))),
                    )
                    .when(!settled, |el| {
                        if draft {
                            el.child(
                                Button::new("rv-ready")
                                    .flex_none()
                                    .small()
                                    .primary()
                                    .label("Mark ready")
                                    .loading(acting.as_deref() == Some("ready"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| this.set_draft_state(false, window, cx))),
                            )
                        } else {
                            el.child(
                                Button::new("rv-merge")
                                    .flex_none()
                                    .small()
                                    .primary()
                                    .icon(ico("git-merge"))
                                    .label("Merge")
                                    .loading(acting.as_deref() == Some("merge"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|_, _, window, cx| {
                                        crate::review_dialogs::open_merge(cx.entity(), window, cx);
                                    })),
                            )
                        }
                    }),
            )
    }

    fn render_commits(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        if self.commits.is_empty() {
            return if self.loading.commits {
                skeleton_rows(4, cx).into_any_element()
            } else {
                empty_state("git-commit-horizontal", "No commits yet.", None, cx).into_any_element()
            };
        }
        let mono = cx.theme().mono_font_family.clone();
        div()
            .id("rv-commits")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex().max_w(u(900.)).mx_auto().w_full().p(u(20.)).children(self.commits.iter().enumerate().map(|(ix, commit)| {
                    let sha = commit.sha.clone();
                    h_flex()
                        .gap(u(12.))
                        .px(u(12.))
                        .py(u(10.))
                        .border_b_1()
                        .border_color(c.border)
                        .child(initials_avatar(&commit.author, 28., cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(u(2.))
                                .child(div().truncate().text_size(u(14.)).text_color(c.text).child(subject(&commit.message).to_string()))
                                .child(div().text_size(u(12.5)).text_color(c.muted).child(format!("{} · {}", commit.author, when(&commit.created_at)))),
                        )
                        .child(
                            div()
                                .id(("rv-sha", ix))
                                .px(u(7.))
                                .h(u(24.))
                                .flex()
                                .items_center()
                                .rounded(px(4.))
                                .bg(c.elevated)
                                .cursor_pointer()
                                .font_family(mono.clone())
                                .text_size(u(12.5))
                                .text_color(c.text)
                                .hover(|s| s.bg(c.selected))
                                .child(commit.sha.chars().take(7).collect::<String>())
                                .on_click(move |_, _, cx| copy(sha.clone(), cx)),
                        )
                })),
            )
            .into_any_element()
    }

    fn render_checks(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let Some(status) = self.status.clone() else {
            return if self.loading.status {
                skeleton_rows(3, cx).into_any_element()
            } else {
                empty_state("circle-dashed", "The forge did not say how the checks stand.", None, cx).into_any_element()
            };
        };
        let overall = check_look(&status.checks_state);
        let mut checks = status.checks.clone();
        let rank = |s: &str| match s {
            "failure" => 0,
            "pending" => 1,
            "success" => 2,
            "cancelled" => 3,
            _ => 4,
        };
        checks.sort_by_key(|k| rank(&k.state));
        div()
            .id("rv-checks")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .max_w(u(900.))
                    .mx_auto()
                    .w_full()
                    .p(u(20.))
                    .gap(u(12.))
                    .child(
                        h_flex()
                            .gap(u(8.))
                            .child(ico_path(overall.icon).size(u(16.)).text_color(tone_color(overall.tone, cx)))
                            .child(div().text_size(u(15.)).text_color(c.text).child(format!("{} check{} · {}", checks.len(), if checks.len() == 1 { "" } else { "s" }, overall.label)))
                            .child(div().flex_1())
                            .child(icon_btn("rv-checks-refresh", "refresh-cw", "Ask again").on_click(cx.listener(|this, _, _, cx| this.load_status(cx)))),
                    )
                    .when(checks.is_empty(), |el| {
                        el.child(empty_state("circle-dashed", "Nothing ran", Some("No pipeline, no workflow, no status on this review's head.".into()), cx).h(u(220.)))
                    })
                    .child(card(cx).children(checks.into_iter().enumerate().map(|(ix, check)| {
                        let look = check_look(&check.state);
                        let url = check.url.clone();
                        h_flex()
                            .id(("rv-check", ix))
                            .gap(u(10.))
                            .px(u(14.))
                            .py(u(10.))
                            .when(ix > 0, |el| el.border_t_1().border_color(c.border))
                            .child(ico_path(look.icon).size(u(15.)).text_color(tone_color(look.tone, cx)))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().text_size(u(14.)).text_color(c.text).child(check.name.clone()))
                                    .when(!check.description.is_empty(), |el| el.child(div().truncate().text_size(u(12.5)).text_color(c.muted).child(check.description.clone()))),
                            )
                            .child(div().text_size(u(12.5)).text_color(tone_color(look.tone, cx)).child(look.label))
                            .when(!url.is_empty(), |el| el.child(icon_btn(("rv-check-open", ix), "external-link", "Open the run").on_click(move |_, _, cx| open_url(&url, cx))))
                    }))),
            )
            .into_any_element()
    }

    fn render_no_review(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let project = self.project.clone();
        v_flex()
            .size_full()
            .child(empty_state(
                "git-pull-request",
                "This branch has no open review",
                Some("Open a pull request for it, or pick one from the reviews list.".into()),
                cx,
            ))
            .child(
                h_flex().justify_center().pb(u(48.)).child(
                    Button::new("rv-create")
                        .primary()
                        .icon(ico("git-pull-request-create"))
                        .label("Create a review…")
                        .on_click(move |_, window, cx| crate::review_dialogs::open_create(project.clone(), None, window, cx)),
                ),
            )
            .into_any_element()
    }
}

fn entry_of(f: &ReviewFileChange) -> Entry {
    Entry { path: f.path.clone(), from: f.old_path.clone(), kind: f.status.clone(), additions: f.additions.max(0) as usize, deletions: f.deletions.max(0) as usize }
}

/// Colours the review's diff with the app's own grammars, as the local diff view does. The diff
/// component's own highlighter reads a PHP hunk from the middle of a file as HTML text (it has no
/// `<?php`), so nothing in it got coloured.
fn set_highlighter(diff: &Entity<DiffState>, cx: &mut App) {
    let theme = cx.theme().highlight_theme.clone();
    diff.update(cx, |d, cx| d.set_syntax_highlighter(move |language, text| crate::editor_lang::highlight_piece(language, text, &theme), cx));
}

/// The patch the forge sent for one file, with the git headers `DiffFile::parse` wants.
pub fn file_patch(f: &ReviewFileChange) -> String {
    if f.patch.starts_with("diff --git") {
        return f.patch.clone();
    }
    let old = f.old_path.clone().unwrap_or_else(|| f.path.clone());
    let new = &f.path;
    let mut s = format!("diff --git a/{old} b/{new}\n");
    match f.status.as_str() {
        "added" => s.push_str(&format!("new file mode 100644\n--- /dev/null\n+++ b/{new}\n")),
        "deleted" => s.push_str(&format!("deleted file mode 100644\n--- a/{old}\n+++ /dev/null\n")),
        "renamed" => s.push_str(&format!("rename from {old}\nrename to {new}\n--- a/{old}\n+++ b/{new}\n")),
        _ => s.push_str(&format!("--- a/{old}\n+++ b/{new}\n")),
    }
    if f.binary {
        s.push_str(&format!("Binary files a/{old} and b/{new} differ\n"));
    } else if !f.patch.is_empty() {
        s.push_str(&f.patch);
        if !f.patch.ends_with('\n') {
            s.push('\n');
        }
    }
    s
}

fn line_draft_key(key: &LineKey) -> String {
    format!("{}\u{0}{}\u{0}{}", key.0, key.1, key.2)
}

fn action_title(name: &str) -> String {
    match name {
        "comment" => "Could not send the comment".into(),
        "reply" => "Could not send the reply".into(),
        "approve" | "request_changes" => "Could not send the review".into(),
        "merge" => "Could not merge".into(),
        "people" => "Could not change the people".into(),
        "labels" => "Could not change the labels".into(),
        "edit" => "Could not save the description".into(),
        other => format!("{} failed", other.replace('_', " ")),
    }
}

/// A 28px ghost icon button with a tooltip.
pub fn icon_btn(id: impl Into<ElementId>, icon: &str, tip: impl Into<SharedString>) -> Button {
    Button::new(id).ghost().small().icon(ico(icon)).tooltip(tip).w(u(28.)).h(u(28.))
}

/// Static grey rows while a list loads.
pub fn skeleton_rows(n: usize, cx: &App) -> Div {
    let c = ui(cx);
    v_flex().max_w(u(900.)).mx_auto().w_full().p(u(20.)).gap(u(14.)).children((0..n).map(|i| {
        h_flex()
            .gap(u(12.))
            .child(div().size(u(28.)).rounded_full().bg(c.elevated))
            .child(v_flex().gap(u(6.)).child(skeleton_bar(320. - (i as f32 * 37.) % 120., cx)).child(skeleton_bar(160., cx)))
    }))
}

impl Focusable for ReviewView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Dev fixture: `GITNOOB_REVIEW_DIALOG=merge|finish|people|labels|create` opens one once.
        if self.fixture && !self.dialog_shown {
            self.dialog_shown = true;
            if let Ok(which) = std::env::var("GITNOOB_REVIEW_DIALOG") {
                let me = cx.entity();
                let project = self.project.clone();
                window.defer(cx, move |window, cx| match which.as_str() {
                    "merge" => crate::review_dialogs::open_merge(me, window, cx),
                    "finish" => crate::review_dialogs::open_finish(me, window, cx),
                    "people" => crate::review_dialogs::open_people(me, crate::review_dialogs::People::Reviewers, window, cx),
                    "labels" => crate::review_dialogs::open_labels(me, window, cx),
                    "create" => crate::review_dialogs::open_create(project, None, window, cx),
                    _ => {}
                });
            }
        }
        if let Some(talk) = self.pending_talk.take() {
            self.talk_input.update(cx, |i, cx| i.set_value(talk, window, cx));
        }
        let c = ui(cx);
        let root = v_flex()
            .id("review-view")
            .key_context("ReviewView")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &crate::actions::SwitchFileMode, window, cx| {
                if !this.tab_switch(window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ReviewPrevFile, _, cx| this.step_file(-1, cx)))
            .on_action(cx.listener(|this, _: &ReviewNextFile, _, cx| this.step_file(1, cx)))
            .relative()
            .size_full()
            .bg(c.bg)
            .text_color(c.text)
            .child(crate::shell_widgets::width_probe(cx.entity().downgrade(), |this: &mut Self| &mut this.width));
        if self.no_review {
            return root.child(self.render_no_review(cx));
        }
        let header = self.render_header(cx);
        let errors: Vec<String> = self.errors.clone();
        let body = match self.tab {
            Tab::Conversation => self.render_conversation(window, cx),
            Tab::Files => self.render_files(window, cx),
            Tab::Commits => self.render_commits(cx),
            Tab::Checks => self.render_checks(cx),
        };
        root.child(header)
            .when(!errors.is_empty(), |el| {
                el.child(v_flex().px(u(20.)).pt(u(10.)).gap(u(6.)).children(errors.into_iter().map(|e| notice_bar(e, Tone::Bad, cx))))
            })
            .child(div().flex_1().min_h_0().child(body))
    }
}

impl ReviewView {
    pub(crate) fn summary(&self) -> (Tone, String, String) {
        merge_summary(self.status.as_ref(), &self.state_name(), self.is_draft())
    }

    pub(crate) fn step_file(&mut self, by: i32, cx: &mut Context<Self>) {
        let list = self.visible_files();
        if list.is_empty() {
            return;
        }
        let at = self.selected_path.as_ref().and_then(|p| list.iter().position(|f| f == p));
        let next = match at {
            Some(i) => (i as i32 + by).clamp(0, list.len() as i32 - 1) as usize,
            None if by < 0 => list.len() - 1,
            None => 0,
        };
        if at == Some(next) {
            return;
        }
        self.show_file(list[next].clone(), cx);
    }

    /// Shows a file from anywhere (a thread's location, the next unread): unfolds its folders and
    /// drops a filter that hides it.
    pub(crate) fn reveal_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.tab = Tab::Files;
        self.rail_collapsed.retain(|folder| !path.starts_with(&format!("{folder}/")));
        if !self.visible_files().contains(&path) {
            self.filter = FileFilter::All;
        }
        self.show_file(path, cx);
    }

    /// Puts `path` in the diff (alone) and scrolls the list to it.
    pub(crate) fn show_file(&mut self, path: String, cx: &mut Context<Self>) {
        if self.shown_path.as_ref() != Some(&path) {
            let file: Vec<DiffFile> = self.parsed.get(&path).cloned().into_iter().collect();
            self.diff.update(cx, |d, cx| d.set_files(file, cx));
            self.shown_path = Some(path.clone());
        }
        let (_, rows) = self.rail_rows();
        let entries = self.rail_entries();
        if let Some(row) = rows.iter().position(|r| matches!(r, Row::File { entry, .. } if entries[*entry].path == path)) {
            self.rail_scroll.scroll_to_item(row);
        }
        self.selected_path = Some(path);
        cx.notify();
    }

    /// The files the list shows under the filter, as entries for `changes_list`.
    pub(crate) fn rail_entries(&self) -> Vec<Entry> {
        self.files
            .iter()
            .filter(|f| match self.filter {
                FileFilter::All => true,
                FileFilter::Unread => !self.viewed.contains(&f.path),
                FileFilter::Open => self.folded.open_for(&f.path) > 0,
            })
            .map(entry_of)
            .collect()
    }

    pub(crate) fn rail_rows(&self) -> (Vec<Entry>, Vec<Row>) {
        let entries = self.rail_entries();
        let rows = changes_list::rows(&entries, changes_list::tree_mode(), &self.rail_collapsed);
        (entries, rows)
    }

    /// The files the list shows, in the order it shows them (folded folders left out).
    pub(crate) fn visible_files(&self) -> Vec<String> {
        let (entries, rows) = self.rail_rows();
        rows.iter()
            .filter_map(|r| match r {
                Row::File { entry, .. } => Some(entries[*entry].path.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn toggle_viewed(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.viewed.remove(path) {
            self.viewed.insert(path.to_string());
        }
        cx.notify();
    }

    /// Marks the selected file read and goes to the first unread one after it.
    pub(crate) fn viewed_next(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        // Every file in list order, whatever the filter and the folded folders.
        let all: Vec<Entry> = self.files.iter().map(entry_of).collect();
        let order: Vec<String> = changes_list::rows(&all, changes_list::tree_mode(), &HashSet::new())
            .into_iter()
            .filter_map(|r| match r {
                Row::File { entry, .. } => Some(all[entry].path.clone()),
                _ => None,
            })
            .collect();
        let Some(path) = self.selected_path.clone().or_else(|| order.first().cloned()) else { return };
        if !self.viewed.contains(&path) {
            self.toggle_viewed(&path, cx);
        }
        let at = order.iter().position(|p| *p == path).unwrap_or(0);
        let next = order.iter().skip(at + 1).chain(order.iter().take(at)).find(|p| !self.viewed.contains(*p)).cloned();
        if let Some(next) = next {
            self.reveal_file(next, cx);
        }
    }

    /// Why a file has no File view, if it has none.
    pub(crate) fn file_block(&self, path: &str) -> Option<&'static str> {
        let f = self.files.iter().find(|f| f.path == path)?;
        if f.status == "deleted" {
            Some("Deleted in this review: there is no file at its head")
        } else if f.binary || crate::editor_lang::is_image(path) {
            Some("Not a text file: there is only the diff")
        } else if self.shas().1.is_empty() {
            Some("The forge did not say which commit this review is on")
        } else {
            None
        }
    }

    /// The selected file shows its text (File) rather than its diff.
    pub(crate) fn showing_file(&self) -> bool {
        self.as_file && self.selected_path.as_deref().is_some_and(|p| self.file_block(p).is_none())
    }

    /// Tab: the selected file between Diff and File. False outside the Files tab.
    pub(crate) fn tab_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tab != Tab::Files {
            return false;
        }
        let Some(path) = self.selected_path.clone() else { return true };
        let file = self.showing_file();
        if file || self.file_block(&path).is_none() {
            self.choose_mode(!file, window, cx);
        }
        true
    }

    /// Diff or File, picked by the user: the next files open the same way. The keys stay on the
    /// page, so ↑ ↓ keep walking files and Tab switches back.
    pub(crate) fn choose_mode(&mut self, file: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.as_file = file;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The read-only text of `path` at the review's head, made once per file.
    pub(crate) fn file_editor(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<FileEditor> {
        if let Some((p, e, _)) = &self.file_editor {
            if p == path {
                return e.clone();
            }
        }
        let number = if self.fixture { 0 } else { self.number };
        let source = Source::Review { number, oid: self.shas().1, path: path.to_string() };
        let project = self.project.clone();
        let editor = cx.new(|cx| FileEditor::new(project, source, None, window, cx));
        // The bars show what the review changed, from its patch (the head's parent may not be
        // the base).
        if let Some(f) = self.files.iter().find(|f| f.path == path) {
            let changes = crate::editor::changes_of_patch(&f.patch);
            editor.update(cx, |e, cx| e.set_given_changes(changes, cx));
        }
        let sub = cx.subscribe(&editor, |this, _, ev: &EditorEvent, cx| match ev {
            EditorEvent::Open(item) => {
                let item = item.clone();
                this.project.update(cx, |p, cx| p.open(item, cx));
            }
            EditorEvent::Changed => cx.notify(),
            EditorEvent::Edited => {}
        });
        self.file_editor = Some((path.to_string(), editor.clone(), sub));
        editor
    }

    pub(crate) fn set_split(&mut self, split: bool, cx: &mut Context<Self>) {
        self.split = split;
        self.diff.update(cx, |d, cx| d.set_mode(if split { DiffMode::Split } else { DiffMode::Unified }, cx));
        cx.notify();
    }

    pub(crate) fn after_merge(&mut self, note: String, delete_branch: bool, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        let project = self.project.clone();
        project.update(cx, |p, cx| p.notify(Notice::success(if note.is_empty() { "Merged".to_string() } else { note }), cx));
        if let Some(d) = self.detail.as_mut() {
            d.state = "merged".into();
        }
        self.refresh_conversation(cx);
        crate::review_dialogs::offer_cleanup(self, delete_branch, cx);
        cx.emit(ViewEvent::TitleChanged);
    }
}
