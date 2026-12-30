//! One file tab: the header bar (path breadcrumb, status, counts, Diff | File, git actions,
//! blame, history, ⋯) over the diff viewer, the editor or the image views. The Diff | File
//! switch belongs to the tab. OWNER: work agent.
use crate::diff_style::{icon, work};
use crate::diff_view::{DiffSource, DiffView, DiffViewEvent};
use crate::editor::{EditorEvent, FileEditor, SaveState, Source};
use crate::image_view::{ImageDiff, ImageView};
use crate::project::{Project, ProjectEvent};
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::TabSize;
use gpui_component::menu::{DropdownMenu as _, PopupMenu};
use gpui_component::{IconName, Selectable as _, Sizable as _, h_flex, tooltip::Tooltip};

use crate::actions::{NextChangedFile, PrevChangedFile};

actions!(file_tab, [ToggleMode, TabMode, StageThisFile, ToggleBlame]);

pub(crate) fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([
            // ⌘D is the editor's: it duplicates the line (`shortcuts.rs`).
            KeyBinding::new(if cfg!(target_os = "macos") { "cmd-shift-d" } else { "ctrl-shift-d" }, ToggleMode, Some("FileTab")),
            // Tab switches too, except while typing in the editor (its own Tab indents).
            KeyBinding::new("tab", TabMode, Some("FileTab")),
            // In a read-only editor (a commit's file) Tab switches back to Diff instead of indenting.
            KeyBinding::new("tab", TabMode, Some("read_only > Input")),
            KeyBinding::new("cmd-s", StageThisFile, Some("FileTab")),
        ]);
    });
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileSpec {
    Work { path: String },
    /// A scratch file by name (`scratch.rs`): the editor alone, no Diff, no git.
    Scratch { path: String },
    Commit { oid: String, path: String },
}

impl FileSpec {
    pub fn key(&self) -> String {
        match self {
            FileSpec::Work { path } => format!("work:{path}"),
            FileSpec::Scratch { path } => format!("scratch:{path}"),
            FileSpec::Commit { oid, path } => format!("{oid}:{path}"),
        }
    }
    pub fn path(&self) -> &str {
        match self {
            FileSpec::Work { path } | FileSpec::Scratch { path } | FileSpec::Commit { path, .. } => path,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct OpenOpts {
    pub diff: bool,
    pub staged: bool,
    pub line: Option<u32>,
    pub keep: bool,
    pub jump: bool,
}

pub enum FileTabEvent {
    /// The user changed the file: the tab stops being a preview.
    Edited,
    /// Title, dirty state or status changed.
    Changed,
    /// Nothing left to show in Diff mode: close quietly.
    Close,
    Open(CenterItem),
    /// The whole file was staged from its unstaged diff, and `next` is the next unstaged file. A
    /// preview tab moves on to it, so staging walks through the changes; a kept tab answers with
    /// `follow_staged` and stays on this file.
    StagedAway { next: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Diff,
    File,
}

/// What the status says about this path.
#[derive(Clone, Debug, Default)]
struct FileStatus {
    staged: Option<String>,
    unstaged: Option<String>,
    conflicted: bool,
    additions: usize,
    deletions: usize,
}

pub struct FileTab {
    project: Entity<Project>,
    spec: FileSpec,
    focus: FocusHandle,
    mode: Mode,
    /// A change opened in File mode keeps the keys on the tab, so Tab switches to Diff instead of
    /// indenting, until a click puts the caret in the editor.
    keys_on_tab: bool,
    staged: bool,
    diff: Option<Entity<DiffView>>,
    editor: Option<Entity<FileEditor>>,
    image: Option<Entity<ImageView>>,
    image_diff: Option<Entity<ImageDiff>>,
    /// The diff had something to show at least once (an emptied diff closes the tab).
    had_changes: bool,
    blame: bool,
    history: Option<Vec<gitnoob_core::blame::FileCommit>>,
    pending_line: Option<u32>,
    svg_source: bool,
    /// The header's width last frame (narrow headers fold labels into icons).
    header_w: f32,
    /// Measured widths of the path group (folders + name) and of the free space after it: the
    /// room the path may take, so whole leading folders give way instead of clipping mid-word.
    path_w: (f32, f32),
    /// The subscriptions to the diff and the editor, dropped with them (the SVG switch makes new
    /// ones).
    view_subs: Vec<Subscription>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<FileTabEvent> for FileTab {}

/// Working-tree files open in File mode when the user last picked File.
fn prefers_file(spec: &FileSpec, cx: &App) -> bool {
    matches!(spec, FileSpec::Work { .. }) && crate::shell_store::get(cx).open_changes_as_file
}

impl FileTab {
    pub fn new(project: Entity<Project>, spec: FileSpec, opts: OpenOpts, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let subs = vec![cx.subscribe_in(&project, window, |this, _, ev: &ProjectEvent, window, cx| {
            if let ProjectEvent::Refreshed(r) = ev {
                // A commit, checkout or pull may have added to the file's history.
                if r.refs {
                    this.history = None;
                }
                if r.status {
                    this.on_status(window, cx);
                }
            }
        })];
        let as_file = prefers_file(&spec, cx);
        let mut this = Self {
            project,
            spec,
            focus: cx.focus_handle(),
            mode: if opts.diff && !as_file { Mode::Diff } else { Mode::File },
            keys_on_tab: opts.diff && as_file,
            staged: opts.staged,
            diff: None,
            editor: None,
            image: None,
            image_diff: None,
            had_changes: false,
            blame: false,
            history: None,
            pending_line: opts.line,
            svg_source: false,
            header_w: 2000.,
            path_w: (0., 0.),
            view_subs: Vec::new(),
            _subs: subs,
        };
        // A file with no changes has no Diff to show.
        if this.mode == Mode::Diff && matches!(this.spec, FileSpec::Work { .. }) && this.project.read(cx).status.is_some() && !this.status(cx).changed() {
            this.mode = Mode::File;
        }
        this.blame = this.wants_blame(cx);
        this.ensure_view(window, cx);
        this
    }

    pub fn spec(&self) -> &FileSpec {
        &self.spec
    }

    pub fn path(&self) -> &str {
        self.spec.path()
    }

    pub fn title(&self) -> SharedString {
        self.path().rsplit('/').next().unwrap_or(self.path()).to_string().into()
    }

    pub fn commit_short(&self) -> Option<SharedString> {
        match &self.spec {
            FileSpec::Commit { oid, .. } => Some(oid[..7.min(oid.len())].to_string().into()),
            _ => None,
        }
    }

    pub fn is_scratch(&self) -> bool {
        matches!(self.spec, FileSpec::Scratch { .. })
    }

    pub fn is_dependency(&self) -> bool {
        !self.is_scratch() && (self.path().starts_with('~') || self.path().starts_with("vendor/") || self.path().contains("/node_modules/") || self.path().starts_with("node_modules/"))
    }

    pub fn icon_name(&self) -> &'static str {
        if self.is_scratch() {
            "file-pen"
        } else if crate::editor_lang::is_image(self.path()) {
            "image"
        } else {
            match crate::editor_lang::for_path(self.path()) {
                "text" | "markdown" => "file-text",
                "json" | "toml" | "yaml" => "braces",
                _ => "file-code",
            }
        }
    }

    /// The editor holds edits that are not on disk (the tab strip's dot).
    pub fn has_unsaved(&self, cx: &App) -> bool {
        self.editor.as_ref().is_some_and(|e| e.read(cx).is_dirty())
    }

    pub fn is_saving(&self, cx: &App) -> bool {
        self.editor.as_ref().is_some_and(|e| e.read(cx).is_saving())
    }

    pub fn unsafe_to_close_cx(&self, cx: &App) -> bool {
        self.editor.as_ref().is_some_and(|e| e.read(cx).unsafe_to_close())
    }

    pub fn forget_edits_cx(&mut self, cx: &mut App) {
        if let Some(e) = &self.editor {
            e.update(cx, |e, _| e.forget_edits());
        }
    }

    pub fn flush(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = &self.editor {
            e.update(cx, |e, cx| e.flush(cx));
        }
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            Mode::File => {
                if self.keys_on_tab {
                    return self.focus.clone();
                }
                if let Some(e) = &self.editor {
                    return e.read(cx).focus_handle(cx);
                }
                if let Some(i) = &self.image {
                    return i.focus_handle(cx);
                }
            }
            Mode::Diff => {
                if let Some(d) = &self.diff {
                    return d.read(cx).focus_handle();
                }
            }
        }
        self.focus.clone()
    }

    pub fn status_letter(&self, cx: &App) -> Option<(&'static str, Hsla)> {
        if !matches!(self.spec, FileSpec::Work { .. }) {
            return None;
        }
        let st = self.status(cx);
        let w = work(cx);
        if st.conflicted {
            return Some(("!", w.warning));
        }
        let kind = st.unstaged.or(st.staged)?;
        Some(match kind.as_str() {
            "untracked" | "added" => ("A", w.added),
            "deleted" => ("D", w.removed),
            "renamed" => ("R", w.renamed),
            _ => ("M", w.modified),
        })
    }

    fn status(&self, cx: &App) -> FileStatus {
        let mut st = FileStatus::default();
        // A scratch may be called what a file of the repository is.
        if self.is_scratch() {
            return st;
        }
        let Some(s) = self.project.read(cx).status.clone() else { return st };
        let path = self.path();
        if let Some(e) = s.staged.iter().find(|e| e.path == path) {
            st.staged = Some(e.kind.clone());
            if self.staged {
                st.additions = e.additions;
                st.deletions = e.deletions;
            }
        }
        if let Some(e) = s.unstaged.iter().find(|e| e.path == path) {
            st.unstaged = Some(e.kind.clone());
            if !self.staged {
                st.additions = e.additions;
                st.deletions = e.deletions;
            }
        }
        st.conflicted = s.conflicted.iter().any(|p| p == path);
        st
    }

    fn on_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.spec, FileSpec::Work { .. }) {
            return;
        }
        let st = self.status(cx);
        // The side on screen emptied: follow the file to its other side.
        if self.mode == Mode::Diff {
            if self.staged && st.staged.is_none() && st.unstaged.is_some() {
                self.staged = false;
                self.sync_diff_source(cx);
            } else if !self.staged && st.unstaged.is_none() && st.staged.is_some() && !st.conflicted {
                if let Some(next) = self.next_unstaged(cx) {
                    cx.emit(FileTabEvent::StagedAway { next });
                    return;
                }
                self.staged = true;
                self.sync_diff_source(cx);
            } else if !st.changed() {
                if self.had_changes {
                    cx.emit(FileTabEvent::Close);
                    return;
                }
                self.set_mode(Mode::File, window, cx);
            }
        }
        cx.emit(FileTabEvent::Changed);
        cx.notify();
    }

    /// The unstaged file after this one (by path, wrapping round), conflicts left out.
    fn next_unstaged(&self, cx: &App) -> Option<String> {
        let s = self.project.read(cx).status.clone()?;
        let here = self.path();
        let mut paths: Vec<&String> = s.unstaged.iter().map(|e| &e.path).filter(|p| *p != here && !s.conflicted.contains(p)).collect();
        paths.sort();
        paths.iter().find(|p| p.as_str() > here).or(paths.first()).map(|p| p.to_string())
    }

    /// A kept tab whose file was staged: show its staged side.
    pub fn follow_staged(&mut self, cx: &mut Context<Self>) {
        self.staged = true;
        self.sync_diff_source(cx);
        cx.emit(FileTabEvent::Changed);
        cx.notify();
    }

    fn sync_diff_source(&mut self, cx: &mut Context<Self>) {
        if let (Some(d), FileSpec::Work { path }) = (&self.diff, &self.spec) {
            let src = DiffSource::Work { path: path.clone(), staged: self.staged };
            d.update(cx, |d, cx| d.set_source(src, cx));
        }
        self.image_diff = None;
    }

    /// The center asks for this tab again (another click on the file, a jump).
    pub fn retarget(&mut self, opts: &OpenOpts, window: &mut Window, cx: &mut Context<Self>) {
        let diff = opts.diff && !prefers_file(&self.spec, cx);
        self.keys_on_tab = opts.diff && !diff && self.status(cx).changed();
        let mode = if diff && (matches!(self.spec, FileSpec::Commit { .. }) || self.status(cx).changed()) { Mode::Diff } else { Mode::File };
        if opts.diff && self.staged != opts.staged {
            self.staged = opts.staged;
            self.sync_diff_source(cx);
        }
        self.set_mode(mode, window, cx);
        if let Some(line) = opts.line {
            match mode {
                Mode::File => {
                    if let Some(e) = &self.editor {
                        e.update(cx, |e, cx| e.go_to_line(line, window, cx));
                    }
                }
                Mode::Diff => {
                    if let Some(d) = &self.diff {
                        d.update(cx, |d, cx| d.reveal_line(line, cx));
                    }
                }
            }
        }
    }

    pub fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == mode && self.has_view() {
            return;
        }
        self.mode = mode;
        self.ensure_view(window, cx);
        let f = self.focus_handle(cx);
        window.focus(&f, cx);
        cx.emit(FileTabEvent::Changed);
        cx.notify();
    }

    fn has_view(&self) -> bool {
        match self.mode {
            Mode::Diff => self.diff.is_some() || self.image_diff.is_some(),
            Mode::File => self.editor.is_some() || self.image.is_some(),
        }
    }

    fn image_mode(&self) -> bool {
        crate::editor_lang::is_image(self.path()) && !self.svg_source && !self.is_scratch()
    }

    fn ensure_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path().to_string();
        let commit = match &self.spec {
            FileSpec::Commit { oid, .. } => Some(oid.clone()),
            _ => None,
        };
        match self.mode {
            Mode::Diff if self.image_mode() => {
                if self.image_diff.is_none() {
                    let project = self.project.clone();
                    let staged = self.staged;
                    self.image_diff = Some(cx.new(|cx| ImageDiff::new(project, path, staged, commit, window, cx)));
                }
            }
            // Nothing to compare a scratch with.
            Mode::Diff if self.is_scratch() => {}
            Mode::Diff => {
                if self.diff.is_none() {
                    let source = match &self.spec {
                        FileSpec::Work { path } | FileSpec::Scratch { path } => DiffSource::Work { path: path.clone(), staged: self.staged },
                        FileSpec::Commit { oid, path } => DiffSource::Commit { oid: oid.clone(), path: path.clone() },
                    };
                    let project = self.project.clone();
                    let view = cx.new(|cx| DiffView::new(project, source, window, cx));
                    if let Some(line) = self.pending_line.take() {
                        view.update(cx, |d, cx| d.reveal_line(line, cx));
                    }
                    let sub = cx.subscribe_in(&view, window, |this, _, ev: &DiffViewEvent, window, cx| {
                        let DiffViewEvent::Loaded { empty, .. } = ev;
                        if !*empty {
                            this.had_changes = true;
                        } else if matches!(this.spec, FileSpec::Work { .. }) && this.mode == Mode::Diff && !this.status(cx).changed() {
                            if this.had_changes {
                                cx.emit(FileTabEvent::Close);
                            } else {
                                this.set_mode(Mode::File, window, cx);
                            }
                        }
                        cx.emit(FileTabEvent::Changed);
                        cx.notify();
                    });
                    self.view_subs.push(sub);
                    self.diff = Some(view);
                }
            }
            Mode::File if self.image_mode() => {
                if self.image.is_none() {
                    let project = self.project.clone();
                    let source = if commit.is_some() { gitnoob_core::image::Source::Commit } else { gitnoob_core::image::Source::Work };
                    self.image = Some(cx.new(|cx| ImageView::new(project, path, source, commit, window, cx)));
                }
            }
            Mode::File => {
                if self.editor.is_none() {
                    let source = match &self.spec {
                        FileSpec::Work { path } => Source::Work { path: path.clone() },
                        FileSpec::Scratch { path } => Source::Scratch { path: path.clone() },
                        FileSpec::Commit { oid, path } => Source::Commit { oid: oid.clone(), path: path.clone() },
                    };
                    let project = self.project.clone();
                    let line = self.pending_line.take();
                    let editor = cx.new(|cx| FileEditor::new(project, source, line, window, cx));
                    if self.blame {
                        editor.update(cx, |e, cx| e.set_blame(true, window, cx));
                    }
                    let sub = cx.subscribe_in(&editor, window, |this, _, ev: &EditorEvent, _, cx| match ev {
                        EditorEvent::Edited => cx.emit(FileTabEvent::Edited),
                        EditorEvent::Changed => {
                            // Closed from the column's own menu: that counts for every file too.
                            let on = this.editor.as_ref().is_some_and(|e| e.read(cx).blame.is_some());
                            if on != this.blame {
                                this.blame = on;
                                crate::shell_store::update(cx, |s| s.blame = on);
                            }
                            cx.emit(FileTabEvent::Changed);
                            cx.notify();
                        }
                        EditorEvent::Open(item) => cx.emit(FileTabEvent::Open(item.clone())),
                    });
                    self.view_subs.push(sub);
                    self.editor = Some(editor);
                }
            }
        }
    }

    /// Tab: Diff to File and back. The keys stay on the tab, not in the editor, so the next Tab
    /// switches back.
    pub fn tab_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.toggle_mode(window, cx) && self.mode == Mode::File {
            window.focus(&self.focus, cx);
        }
    }

    /// Diff to File and back. False when there is no diff to go to (an unchanged file).
    fn toggle_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_scratch() {
            return false;
        }
        let next = if self.mode == Mode::Diff { Mode::File } else { Mode::Diff };
        if next == Mode::Diff && matches!(self.spec, FileSpec::Work { .. }) && !self.status(cx).changed() {
            return false;
        }
        self.choose_mode(next, window, cx);
        true
    }

    /// The user picked Diff or File on a working-tree file: changed files open that way from now on.
    fn choose_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let file = mode == Mode::File;
        if matches!(self.spec, FileSpec::Work { .. }) {
            if crate::shell_store::get(cx).open_changes_as_file != file {
                crate::shell_store::update(cx, |s| s.open_changes_as_file = file);
            }
        } else if let FileSpec::Commit { oid, path } = &self.spec {
            // The commit's file list opens the next files the same way, and takes ↑ ↓ back in Diff.
            let ev = (!file).then(|| ProjectEvent::StepCommitFile { oid: oid.clone(), path: path.clone(), delta: 0 });
            self.project.update(cx, |p, cx| {
                p.commit_files_as_file = file;
                if let Some(ev) = ev {
                    cx.emit(ev);
                }
            });
        }
        self.set_mode(mode, window, cx);
    }

    /// The blame column is one setting for all files. A scratch has no history to show.
    fn wants_blame(&self, cx: &App) -> bool {
        let debug = cfg!(debug_assertions) && std::env::var("GITNOOB_BLAME").is_ok();
        !self.is_scratch() && (crate::shell_store::get(cx).blame || debug)
    }

    /// Follows the setting when it was changed in another tab or from a menu.
    fn sync_blame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = self.wants_blame(cx);
        if on == self.blame {
            return;
        }
        self.blame = on;
        if let Some(e) = &self.editor {
            e.update(cx, |e, cx| e.set_blame(on, window, cx));
        }
    }

    fn toggle_blame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_scratch() {
            return;
        }
        self.blame = !self.blame;
        let on = self.blame;
        crate::shell_store::update(cx, |s| s.blame = on);
        if self.blame && self.mode == Mode::Diff {
            self.set_mode(Mode::File, window, cx);
        }
        if let Some(e) = &self.editor {
            let on = self.blame;
            e.update(cx, |e, cx| e.set_blame(on, window, cx));
        }
        cx.notify();
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        let path = self.path().to_string();
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::blame::history_of(s, &path, 31, false));
        cx.spawn(async move |this, cx| {
            if let Ok(h) = task.await {
                this.update(cx, |this, cx| {
                    this.history = Some(h);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn run(&self, label: &'static str, f: impl FnOnce(&gitnoob_core::state::AppState, String) -> Result<String, String> + Send + 'static, cx: &mut App) {
        let path = self.path().to_string();
        self.project.update(cx, |p, cx| p.op_index(label, move |s| f(s, path), |_, _, _| {}, cx));
    }

    fn stage_toggle(&mut self, cx: &mut Context<Self>) {
        let st = self.status(cx);
        if st.conflicted || !st.changed() {
            return;
        }
        if st.unstaged.is_some() {
            self.run("Staging…", |s, p| gitnoob_core::work::stage(s, &[p]), cx);
        } else {
            self.run("Unstaging…", |s, p| gitnoob_core::work::unstage(s, &[p]), cx);
        }
    }

    /// ⌘⌥↓ / ⌘⌥↑: the next or previous changed file (unstaged, not conflicted, then staged).
    pub fn walk(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(s) = self.project.read(cx).status.clone() else { return };
        let order = crate::changes_list::walk_order(&s);
        if order.is_empty() {
            return;
        }
        let next = match order.iter().position(|(p, st)| p == self.path() && *st == self.staged) {
            Some(here) => (here as isize + by).rem_euclid(order.len() as isize) as usize,
            None if by > 0 => 0,
            None => order.len() - 1,
        };
        let (path, staged) = order[next].clone();
        // Through the project, so the changes panel moves its highlight along.
        let item = CenterItem::WorkFile { path, diff: true, staged, line: None, keep: false };
        self.project.update(cx, |p, cx| p.open(item, cx));
    }

    /// Plain ↑ ↓: the file before or after this one in the list beside it. The changes panel for a
    /// working-tree file, the commit's file list for a commit's. The window decides when the arrows
    /// are the tab's (`app.rs`); in File mode that is only while the caret is not in the editor.
    pub fn arrow(&mut self, by: isize, cx: &mut Context<Self>) {
        match &self.spec {
            FileSpec::Work { .. } => self.walk(by, cx),
            FileSpec::Scratch { .. } => {}
            FileSpec::Commit { oid, path } => {
                let ev = ProjectEvent::StepCommitFile { oid: oid.clone(), path: path.clone(), delta: by };
                self.project.update(cx, |_, cx| cx.emit(ev));
            }
        }
    }

    fn render_header(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let path = self.path().to_string();
        let st = self.status(cx);
        let is_work = matches!(self.spec, FileSpec::Work { .. });
        let dependency = self.is_dependency();
        let modes = !is_work || st.changed();
        let scratch = self.is_scratch();
        let image = !scratch && crate::editor_lang::is_image(&path);
        let svg = !scratch && path.to_ascii_lowercase().ends_with(".svg");
        let (folders, name) = match path.rsplit_once('/') {
            Some((f, n)) => (f.split('/').map(|s| s.to_string()).collect::<Vec<_>>(), n.to_string()),
            None => (Vec::new(), path.clone()),
        };
        let editor = self.editor.clone().filter(|_| self.mode == Mode::File);
        let (counts, save_chip) = {
            let counts = if self.mode == Mode::Diff { self.diff.as_ref().and_then(|d| d.read(cx).counts()) } else { None }.or(if is_work && st.changed() { Some((st.additions, st.deletions)) } else { None });
            let chip = editor.as_ref().and_then(|e| match e.read(cx).save_state {
                SaveState::Conflict => Some(("Changed on disk", None)),
                SaveState::Failed => Some(("Not saved", e.read(cx).save_error.clone())),
                _ => None,
            });
            (counts, chip)
        };
        let facts = editor.as_ref().map(|e| {
            let e = e.read(cx);
            let eol = e.read.as_ref().map(|r| if r.eol == "crlf" { "CRLF" } else { "LF" }).unwrap_or("LF");
            let bom = e.read.as_ref().is_some_and(|r| r.bom);
            (e.caret, eol, if bom { "UTF-8 BOM" } else { "UTF-8" }, crate::editor_lang::display_name(&path))
        });
        let image_facts = if self.mode == Mode::File { self.image.as_ref().and_then(|i| i.read(cx).picture().map(|p| p.facts())) } else { None };
        let readonly_badge = editor.as_ref().and_then(|e| e.read(cx).readonly_reason.clone());
        // Only what changes what can be done here: a dependency's kind (read-only).
        let badge: Option<&'static str> = dependency.then(|| if path.starts_with("~cargo/") { "crate" } else if path.starts_with("~go/std/") { "std" } else if path.starts_with("~go/") { "module" } else { "vendor" });
        let weak = cx.entity().downgrade();
        let project = self.project.clone();
        let mode_ix = usize::from(self.mode == Mode::File);
        let split = self.diff.as_ref().is_some_and(|d| d.read(cx).is_split());
        let can_split = self.diff.as_ref().is_none_or(|d| d.read(cx).can_split());
        let blame = self.blame;
        let narrow = self.header_w < 1150.;
        // A narrow center pane: chips, crumbs, the layout and blame toggles go (the last two
        // into the ⋯ menu) so the Diff | File switch and the actions keep their room.
        let tight = self.header_w < 640.;

        // The folders give way first, whole ones from the left behind a "…" (the nearest folder
        // stays longest), then the file name ellipsizes.
        let rem = window.rem_size();
        let family = { let app: &App = cx; gpui_component::ActiveTheme::theme(app).font_family.clone() };
        let text_w = |t: &str, size: f32, weight: FontWeight, window: &Window| -> f32 {
            let mut font = gpui::font(family.clone());
            font.weight = weight;
            let run = TextRun { len: t.len(), font, color: c.text, background_color: None, underline: None, strikethrough: None };
            f32::from(window.text_system().shape_line(t.to_string().into(), u(size).to_pixels(rem), &[run], None).width)
        };
        let room = self.path_w.0 + self.path_w.1 - text_w(&name, 13.5, FontWeight::MEDIUM, window) - 4.;
        let sep = text_w("/", 13., FontWeight::NORMAL, window) + f32::from(u(10.).to_pixels(rem));
        let crumb_w = |f: &str, window: &Window| text_w(f, 13., FontWeight::NORMAL, window) + sep;
        let ellipsis = crumb_w("…", window);
        let mut keep = 0;
        let mut used = 0.;
        for f in folders.iter().rev() {
            let w = crumb_w(f, window);
            let more = keep + 1 < folders.len();
            if used + w + if more { ellipsis } else { 0. } > room {
                break;
            }
            used += w;
            keep += 1;
        }
        let first = folders.len() - keep;
        let hidden: SharedString = folders[..first].join("/").into();
        let crumbs = h_flex()
            .flex_none()
            .gap(u(2.))
            .text_size(u(13.))
            .when(first > 0, |d| {
                d.child(
                    h_flex()
                        .gap(u(2.))
                        .flex_none()
                        .child(div().id("crumb-more").px(u(3.)).text_color(c.placeholder).child("…").tooltip(move |window, cx| Tooltip::new(hidden.clone()).build(window, cx)))
                        .child(div().text_color(c.placeholder).child("/")),
                )
            })
            .children(folders.iter().enumerate().skip(first).map(|(i, f)| {
            let upto = folders[..=i].join("/");
            let project = project.clone();
            h_flex()
                .gap(u(2.))
                .flex_none()
                .child(
                    div()
                        .id(("crumb", i))
                        .px(u(3.))
                        .rounded(px(3.))
                        .text_color(c.muted)
                        .cursor_pointer()
                        .hover(|s| s.bg(c.hover).text_color(c.text))
                        .child(f.clone())
                        .tooltip(|window, cx| Tooltip::new("Reveal in Files").build(window, cx))
                        .on_click(move |_, _, cx| project.update(cx, |_, cx| cx.emit(ProjectEvent::RevealInFiles(upto.clone())))),
                )
                .child(div().text_color(c.placeholder).child("/"))
        }));
        let path_probe = |slot: usize| {
            let weak = weak.clone();
            canvas(
                move |bounds, _, cx| {
                    let w = f32::from(bounds.size.width);
                    weak.update(cx, |this, cx| {
                        let cur = if slot == 0 { &mut this.path_w.0 } else { &mut this.path_w.1 };
                        if (*cur - w).abs() > 1. {
                            *cur = w;
                            cx.notify();
                        }
                    })
                    .ok();
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };

        let measure = {
            let weak = weak.clone();
            canvas(
                move |bounds, window, cx| {
                    let w = f32::from(bounds.size.width);
                    weak.update(cx, |this, cx| {
                        if (this.header_w - w).abs() > 4. {
                            this.header_w = w;
                            let _ = window;
                            cx.notify();
                        }
                    })
                    .ok();
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        h_flex()
            .relative()
            .overflow_hidden()
            .child(measure)
            .h(u(40.))
            .flex_none()
            .px(u(10.))
            .gap(u(8.))
            .border_b_1()
            .border_color(c.border)
            .bg(if dependency { crate::graph_util::with_alpha(w.warning, 0.05) } else { c.bg })
            .child(icon(self.icon_name()).size(u(15.)).flex_none().text_color(c.muted))
            .child(
                h_flex()
                    .relative()
                    .min_w_0()
                    .flex_shrink(1.)
                    .overflow_hidden()
                    .gap(u(2.))
                    .child(path_probe(0))
                    .when(!tight, |d| d.child(crumbs))
                    .child(div().min_w(u(60.)).flex_shrink(1.).when(!tight && !folders.is_empty(), |d| d.pl(u(3.))).truncate().text_size(u(13.5)).font_weight(FontWeight::MEDIUM).child(name)),
            )
            .when(scratch && !tight, |d| d.child(div().id("scratch-badge").flex_none().text_size(u(12.)).text_color(c.muted).child("scratch").tooltip(|window, cx| Tooltip::new("In no repository: every project shows the same scratch files").build(window, cx))))
            .when_some(badge.filter(|_| !tight), |d, text| d.child(div().flex_none().text_size(u(12.)).text_color(c.muted).child(text)))
            .when(readonly_badge.is_some() && !dependency && !tight, |d| d.child(div().flex_none().text_size(u(12.)).text_color(c.muted).child("read-only")))
            .when_some(self.commit_short(), |d, short| d.child(div().flex_none().font_family(crate::diff_style::code_font(cx)).text_size(u(12.)).text_color(c.muted).child(short)))
            .when(is_work && self.mode == Mode::Diff && st.staged.is_some() && st.unstaged.is_some(), |d| {
                d.child(crate::shell_widgets::segmented("side", &["Unstaged", "Staged"], usize::from(self.staged), {
                    let weak = weak.clone();
                    move |ix, _, cx| {
                        weak.update(cx, |this, cx| {
                            this.staged = ix == 1;
                            this.sync_diff_source(cx);
                            cx.notify();
                        })
                        .ok();
                    }
                }, cx).h(u(28.)))
            })
            .when_some(counts.filter(|_| !image && !tight), |d, (a, del)| {
                d.child(h_flex().flex_none().gap(u(6.)).text_size(u(12.5)).when(a > 0, |d| d.child(div().text_color(w.added).child(format!("+{a}")))).when(del > 0, |d| d.child(div().text_color(w.removed).child(format!("−{del}")))))
            })
            .when_some(save_chip, |d, (text, err)| {
                let tip: SharedString = err.unwrap_or_else(|| text.to_string()).into();
                d.child(
                    div()
                        .id("save-chip")
                        .flex_none()
                        .px(u(6.))
                        .h(u(20.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .bg(crate::graph_util::with_alpha(w.warning, 0.15))
                        .text_size(u(11.5))
                        .text_color(w.warning)
                        .child(text)
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                )
            })
            .when_some(image_facts, |d, f| d.child(div().flex_none().text_size(u(12.)).text_color(c.muted).child(f)))
            .child(div().relative().flex_1().h_full().child(path_probe(1)))
            .when_some(facts.filter(|_| !narrow), |d, ((line, col), eol, enc, lang)| {
                let weak = weak.clone();
                d.child(
                    h_flex()
                        .flex_none()
                        .gap(u(10.))
                        .text_size(u(12.))
                        .text_color(c.muted)
                        .child(
                            div()
                                .id("caret")
                                .cursor_pointer()
                                .hover(|s| s.text_color(c.text))
                                .child(format!("Ln {line}, Col {col}"))
                                .tooltip(|window, cx| Tooltip::new("Go to line (⌘G)").build(window, cx))
                                .on_click(move |_, window, cx| {
                                    weak.update(cx, |this, cx| {
                                        if let Some(e) = &this.editor {
                                            e.update(cx, |e, cx| e.open_goto(window, cx));
                                        }
                                    })
                                    .ok();
                                }),
                        )
                        .child(eol)
                        .child(enc)
                        .child(lang),
                )
            })
            .when(svg, |d| {
                let weak = weak.clone();
                d.child(crate::shell_widgets::segmented("svg-mode", &["Image", "Source"], usize::from(self.svg_source), move |ix, window, cx| {
                    weak.update(cx, |this, cx| {
                        // Edits to the source are written before its editor goes.
                        this.flush(cx);
                        this.svg_source = ix == 1;
                        this.view_subs.clear();
                        this.editor = None;
                        this.image = None;
                        this.diff = None;
                        this.image_diff = None;
                        this.ensure_view(window, cx);
                        cx.notify();
                    })
                    .ok();
                }, cx).h(u(28.)))
            })
            .when(self.mode == Mode::Diff && !image && !tight && can_split, |d| {
                d.child(
                    crate::shell_widgets::icon_button("diff-layout", icon("columns-2"))
                        .selected(split)
                        .tooltip(if split { "Unified diff" } else { "Side by side" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(dv) = &this.diff {
                                dv.update(cx, |dv, cx| dv.set_split(!split, cx));
                            }
                            cx.notify();
                        })),
                )
            })
            .when(!scratch, |d| {
                let weak = weak.clone();
                d.child(
                    crate::shell_widgets::segmented("mode", &["Diff", "File"], mode_ix, move |ix, window, cx| {
                        weak.update(cx, |this, cx| this.choose_mode(if ix == 0 { Mode::Diff } else { Mode::File }, window, cx)).ok();
                    }, cx)
                    .h(u(28.))
                    .when(!modes, |d| d.opacity(0.5)),
                )
            })
            .children(self.action_buttons(&st, tight, cx))
            .when(!tight && !scratch, |d| {
                d.child(
                    crate::shell_widgets::icon_button("blame", icon("users"))
                        .selected(blame)
                        .tooltip(if blame { "Close Annotations" } else { "Annotate with Git Blame" })
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_blame(window, cx))),
                )
            })
            .when(!scratch, |d| d.child(self.history_button(cx)))
            .child(self.more_menu((tight && !scratch).then_some((self.mode == Mode::Diff && !image && can_split, split, blame)), &st, cx))
    }

    fn action_buttons(&self, st: &FileStatus, tight: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.is_dependency() {
            return out;
        }
        match &self.spec {
            FileSpec::Scratch { .. } => {}
            FileSpec::Commit { path, .. } => {
                let path = path.clone();
                out.push(
                    Button::new("open-current")
                        .label("Open current version")
                        .small()
                        .ghost()
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(FileTabEvent::Open(CenterItem::WorkFile { path: path.clone(), diff: false, staged: false, line: None, keep: false }))))
                        .into_any_element(),
                );
            }
            FileSpec::Work { path } => {
                // Discard and delete live in the ⋯ menu. Stage or Unstage, for the side on
                // screen, sits by the toggle: always in Diff, in File when the bar has room.
                if st.conflicted {
                    let p = path.clone();
                    out.push(Button::new("resolve").label("Resolve…").small().on_click(cx.listener(move |_, _, _, cx| cx.emit(FileTabEvent::Open(CenterItem::Conflict { path: p.clone() })))).into_any_element());
                } else if st.changed() && (self.mode == Mode::Diff || !tight) {
                    let unstage = self.staged && st.staged.is_some();
                    out.push(
                        Button::new("stage-file")
                            .label(if unstage { "Unstage" } else { "Stage" })
                            .icon(icon(if unstage { "minus" } else { "plus" }))
                            .small()
                            .tooltip(if unstage { "Unstage this file" } else { "Stage this file (⌘S)" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if unstage {
                                    this.run("Unstaging…", |s, p| gitnoob_core::work::unstage(s, &[p]), cx);
                                } else {
                                    this.run("Staging…", |s, p| gitnoob_core::work::stage(s, &[p]), cx);
                                }
                            }))
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }

    fn history_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let history = self.history.clone();
        let path = self.path().to_string();
        crate::shell_widgets::icon_button("history", icon("history")).tooltip("History").dropdown_menu(move |menu: PopupMenu, _, cx| {
            use crate::shell_menu::item;
            let mut menu = crate::shell_menu::menu(menu).max_h(px(420.)).label("History");
            match &history {
                None => {
                    weak.update(cx, |this, cx| this.load_history(cx)).ok();
                    menu = menu.item(item("Reading the history…").disabled(true));
                }
                Some(list) if list.is_empty() => menu = menu.item(item("No commits touch this file").disabled(true)),
                Some(list) => {
                    for (i, fc) in list.iter().enumerate() {
                        if i == 30 {
                            menu = menu.item(item("…and older still").disabled(true));
                            break;
                        }
                        let (oid, p, w) = (fc.oid.clone(), path.clone(), weak.clone());
                        menu = menu.item(item(fc.summary.clone()).keys(format!("{} · {}", fc.short, crate::graph_util::relative_time(fc.time))).on_click(move |_, _, cx| {
                            w.update(cx, |_, cx| cx.emit(FileTabEvent::Open(CenterItem::CommitFile { oid: oid.clone(), path: p.clone(), diff: true, keep: false }))).ok();
                        }));
                    }
                }
            }
            menu
        })
    }

    /// The ⋯ menu. `tight` = (diff layout toggle shown, side by side, blame on) when the header is
    /// too narrow for those buttons: they move in here.
    fn more_menu(&self, tight: Option<(bool, bool, bool)>, st: &FileStatus, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.path().to_string();
        // What the file's state allows: (stage, unstage, discard, delete).
        let acts = match &self.spec {
            FileSpec::Work { .. } if !self.is_dependency() => {
                let untracked = st.unstaged.as_deref() == Some("untracked") && st.staged.is_none();
                (st.unstaged.is_some() && !st.conflicted, st.staged.is_some(), !untracked && (st.unstaged.is_some() || st.conflicted), untracked)
            }
            _ => (false, false, false, false),
        };

        let project = self.project.clone();
        let is_work = matches!(self.spec, FileSpec::Work { .. });
        let scratch = self.is_scratch();
        let weak = cx.entity().downgrade();
        // The editor's indentation, when the file can be edited here.
        let indent = self.editor.as_ref().filter(|_| self.mode == Mode::File).filter(|e| e.read(cx).loaded && e.read(cx).save_state != SaveState::ReadOnly).map(|e| {
            let r = e.read(cx);
            (e.downgrade(), r.indent, r.indent_override.is_some())
        });
        crate::shell_widgets::icon_button("more", IconName::Ellipsis).dropdown_menu(move |menu: PopupMenu, window, cx| {
            use crate::shell_menu::item;
            let root = project.clone();
            let (p1, p2, p3, p4, p5) = (path.clone(), path.clone(), path.clone(), path.clone(), path.clone());
            let (r1, r2, r3, r4) = (root.clone(), root.clone(), root.clone(), root.clone());
            let mut menu = crate::shell_menu::menu(menu);
            if let Some((layout, split, blame)) = tight {
                if layout {
                    let w = weak.clone();
                    menu = menu.item(item("Side by side").icon(icon("columns-2")).checked(split).on_click(move |_, _, cx| {
                        w.update(cx, |this, cx| {
                            if let Some(dv) = &this.diff {
                                dv.update(cx, |dv, cx| dv.set_split(!split, cx));
                            }
                            cx.notify();
                        })
                        .ok();
                    }));
                }
                let w = weak.clone();
                menu = menu
                    .item(item("Annotate with Git Blame").icon(icon("users")).checked(blame).on_click(move |_, window, cx| {
                        w.update(cx, |this, cx| this.toggle_blame(window, cx)).ok();
                    }))
                    .separator();
            }
            let (stage, unstage, discard, delete) = acts;
            if stage || unstage {
                let (w1, w2) = (weak.clone(), weak.clone());
                if stage {
                    menu = menu.item(item(if delete { "Add file" } else { "Stage file" }).icon(icon("plus")).keys("⌘S").on_click(move |_, _, cx| {
                        w1.update(cx, |this, cx| this.run("Staging…", |s, p| gitnoob_core::work::stage(s, &[p]), cx)).ok();
                    }));
                }
                if unstage {
                    menu = menu.item(item("Unstage file").icon(icon("minus")).on_click(move |_, _, cx| {
                        w2.update(cx, |this, cx| this.run("Unstaging…", |s, p| gitnoob_core::work::unstage(s, &[p]), cx)).ok();
                    }));
                }
                menu = menu.separator();
            }
            if let Some((ed, cur, picked)) = indent.clone() {
                let label = format!("Indentation: {}", indent_label(cur));
                menu = menu
                    .submenu_with_icon(Some(icon("move-right").into()), label, window, cx, move |m, _, _| {
                        let mut m = crate::shell_menu::menu(m);
                        let picks: [(&str, Option<TabSize>); 5] = [
                            ("Automatic", None),
                            ("Spaces: 2", Some(TabSize { tab_size: 2, hard_tabs: false })),
                            ("Spaces: 4", Some(TabSize { tab_size: 4, hard_tabs: false })),
                            ("Spaces: 8", Some(TabSize { tab_size: 8, hard_tabs: false })),
                            ("Tabs", Some(TabSize { tab_size: cur.tab_size, hard_tabs: true })),
                        ];
                        for (label, pick) in picks {
                            let on = match pick {
                                None => !picked,
                                Some(p) => picked && p.hard_tabs == cur.hard_tabs && (p.hard_tabs || p.tab_size == cur.tab_size),
                            };
                            let ed = ed.clone();
                            m = m.item(item(label).checked(on).on_click(move |_, _, cx| {
                                ed.update(cx, |e, cx| e.set_indent_override(pick, cx)).ok();
                            }));
                            if pick.is_none() {
                                m = m.separator();
                            }
                        }
                        m
                    })
                    .separator();
            }
            if scratch {
                return scratch_menu(menu, &path, true);
            }
            menu = menu
                .item(item("Copy path").icon(IconName::Copy).on_click(move |_, _, cx| {
                    let abs = r1.read(cx).root.join(&p1).to_string_lossy().into_owned();
                    crate::graph_util::copy(abs, cx);
                }))
                .item(item("Copy relative path").on_click(move |_, _, cx| crate::graph_util::copy(p2.clone(), cx)));
            if is_work {
                menu = menu
                    .separator()
                    .item(item("Reveal in Files").icon(icon("folder-tree")).on_click(move |_, _, cx| r2.update(cx, |_, cx| cx.emit(ProjectEvent::RevealInFiles(p3.clone())))))
                    .item(item(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Reveal in file manager" }).on_click(move |_, _, cx| {
                        let p = p4.clone();
                        let t = r3.read(cx).call(cx, move |s| gitnoob_core::work::reveal(s, &p));
                        t.detach();
                    }))
                    .item(item("Open in default app").icon(IconName::ExternalLink).on_click(move |_, _, cx| {
                        let p = p5.clone();
                        let t = r4.read(cx).call(cx, move |s| gitnoob_core::commands::open_default(s, p));
                        t.detach();
                    }));
            }
            if discard || delete {
                let (r, p) = (root.clone(), path.clone());
                menu = menu.separator().item(if delete {
                    item("Delete file…").icon(icon("trash-2")).danger().on_click(move |_, window, cx| crate::changes::confirm_delete(&r, vec![p.clone()], window, cx))
                } else {
                    item("Discard changes…").icon(icon("undo-2")).danger().on_click(move |_, window, cx| crate::changes::confirm_discard(&r, vec![p.clone()], window, cx))
                });
            }
            menu
        })
    }
}

/// What can be done to a scratch file: the ⋯ menu's and the Files tree's items. `find` adds
/// showing it in the tree.
pub fn scratch_menu(menu: PopupMenu, name: &str, find: bool) -> PopupMenu {
    use crate::shell_menu::item;
    let (n1, n2, n3, n4, n5) = (name.to_string(), name.to_string(), name.to_string(), name.to_string(), name.to_string());
    let menu = if find {
        menu.item(item("Reveal in Files").icon(icon("folder-tree")).on_click(move |_, _, cx| {
            if let Some(p) = crate::app::active_project(cx) {
                p.update(cx, |_, cx| cx.emit(ProjectEvent::RevealInFiles(crate::scratch::row_path(&n1))));
            }
        }))
    } else {
        menu
    };
    menu.item(item("Copy full path").icon(IconName::Copy).on_click(move |_, _, cx| crate::graph_util::copy(crate::scratch::full_path(&n2, cx).to_string_lossy().into_owned(), cx)))
        .item(item(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Reveal in file manager" }).icon(icon("folder-open")).on_click(move |_, _, cx| cx.reveal_path(&crate::scratch::full_path(&n3, cx))))
        .separator()
        .item(item("Rename…").icon(icon("pencil")).on_click(move |_, window, cx| crate::scratch::rename_dialog(n4.clone(), window, cx)))
        .item(item("Delete…").icon(icon("trash-2")).danger().on_click(move |_, window, cx| crate::scratch::delete_dialog(vec![n5.clone()], window, cx)))
}

/// "Spaces: 4" / "Tabs" as the ⋯ menu names an indentation.
fn indent_label(t: TabSize) -> String {
    if t.hard_tabs { "Tabs".into() } else { format!("Spaces: {}", t.tab_size) }
}

impl FileStatus {
    fn changed(&self) -> bool {
        self.staged.is_some() || self.unstaged.is_some() || self.conflicted
    }
}

impl Render for FileTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_blame(window, cx);
        let c = ui(cx);
        let body: AnyElement = match self.mode {
            Mode::Diff => {
                if let Some(v) = &self.image_diff {
                    v.clone().into_any_element()
                } else if let Some(v) = &self.diff {
                    v.clone().into_any_element()
                } else {
                    div().into_any_element()
                }
            }
            Mode::File => {
                if let Some(v) = &self.image {
                    v.clone().into_any_element()
                } else if let Some(v) = &self.editor {
                    v.clone().into_any_element()
                } else {
                    div().into_any_element()
                }
            }
        };
        div()
            .id("file-tab")
            .key_context("FileTab")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(c.bg)
            .on_action(cx.listener(|this, _: &ToggleMode, window, cx| {
                this.toggle_mode(window, cx);
            }))
            .on_action(cx.listener(|this, _: &TabMode, window, cx| this.tab_switch(window, cx)))
            .on_action(cx.listener(|this, _: &StageThisFile, _, cx| this.stage_toggle(cx)))
            .on_action(cx.listener(|this, _: &NextChangedFile, _, cx| this.walk(1, cx)))
            .on_action(cx.listener(|this, _: &PrevChangedFile, _, cx| this.walk(-1, cx)))
            .on_action(cx.listener(|this, _: &ToggleBlame, window, cx| this.toggle_blame(window, cx)))
            .child(self.render_header(window, cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}
