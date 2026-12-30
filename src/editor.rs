//! The code editor of a file tab (gpui-component `EditorState`, tree-sitter highlighting):
//! conflict-safe autosave through `edit.rs` hashes, "Changed on disk" handling, change bars from
//! `head_file_diff` with a change card, blame column, go to line, ⌘-click / hover / completion
//! through `code_nav`. A commit's copy opens read-only. OWNER: work agent.
use crate::blame::{BlameColumn, BlameEvent};
use crate::code_nav;
use crate::diff_find::{FindBar, FindEvent};
use crate::diff_style::{code_font, code_size, icon, work};
use crate::editor_keys::{self, Change as KeyChange, Sel};
use crate::project::{Project, ProjectEvent};
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gitnoob_core::diff::FileDiff;
use gitnoob_core::edit::FileRead;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{
    Editor, EditorState, GutterDecoration, GutterDecorationCollection, InputEvent, InputHitArea, OverviewRulerDecoration, OverviewRulerDecorationCollection, OverviewRulerLane, Position,
    TabSize,
};
use gpui_component::input::{Rope, RopeExt as _};
use gpui_component::{Sizable as _, h_flex};
use std::time::Duration;

actions!(file_editor, [SaveNow, NextChange, PreviousChange, GoToLine, CloseCard]);
// Bound in `shortcuts.rs`, so they can be moved in Settings.
actions!(file_editor, [DuplicateLine, DeleteLine, MoveLineUp, MoveLineDown, ToggleComment, SelectNextOccurrence, UnselectOccurrence, SelectAllOccurrences]);

fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([
            KeyBinding::new("cmd-s", SaveNow, Some("FileEditor")),
            KeyBinding::new("alt-down", NextChange, Some("FileEditor")),
            KeyBinding::new("alt-up", PreviousChange, Some("FileEditor")),
            KeyBinding::new("cmd-g", GoToLine, Some("FileEditor")),
            KeyBinding::new("escape", CloseCard, Some("FileEditor")),
            KeyBinding::new("cmd-j", gpui_component::input::GoToDefinition, Some("FileEditor")),
        ]);
    });
}

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Work { path: String },
    /// A scratch file (`scratch.rs`): edited and saved like a work file, with no git behind it.
    Scratch { path: String },
    Commit { oid: String, path: String },
    /// A pull / merge request's file at its head: the local commit when it is here, else the
    /// forge's copy (`number` 0 never asks the forge). Its bars come from the review's patch.
    Review { number: i64, oid: String, path: String },
}

impl Source {
    pub fn path(&self) -> &str {
        match self {
            Source::Work { path } | Source::Scratch { path } | Source::Commit { path, .. } | Source::Review { path, .. } => path,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveState {
    Saved,
    Unsaved,
    Saving,
    /// The disk moved on while there were edits.
    Conflict,
    Failed,
    ReadOnly,
}

pub enum EditorEvent {
    /// The user changed the text (takes a tab out of preview).
    Edited,
    /// Save state, caret or facts changed: re-render the header.
    Changed,
    /// Open something (⌘-click target, blame "Show this file's change").
    Open(CenterItem),
}

/// One change against HEAD: new-side lines `start..start+len` (0-based), and the old lines.
#[derive(Clone, Debug)]
pub struct Change {
    pub start: usize,
    pub len: usize,
    pub old: Vec<String>,
    pub kind: ChangeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

pub struct FileEditor {
    project: Entity<Project>,
    pub source: Source,
    pub state: Entity<EditorState>,
    focus: FocusHandle,
    pub loaded: bool,
    pub read: Option<FileRead>,
    /// Hash of what is on disk as far as this editor knows (what the next save names).
    base_hash: Option<String>,
    /// The text last saved or read (to tell edits from loads). A rope shares its chunks with the
    /// editor's own text, so this costs next to nothing until the text is edited.
    base: Rope,
    /// Bumped by every save and every read of the disk: a read that comes back after a newer one
    /// (or after a save) describes a file that is gone, and is dropped.
    disk_seq: u64,
    changes_seq: u64,
    pub save_state: SaveState,
    pub save_error: Option<String>,
    pub readonly_reason: Option<String>,
    pub missing: bool,
    save_task: Option<Task<()>>,
    saving: bool,
    suppress_change: bool,
    pub changes: Vec<Change>,
    /// Bars handed in by the owner (a review's patch) instead of read from git.
    given_changes: Option<Vec<Change>>,
    bars: Option<GutterDecorationCollection>,
    ruler: Option<OverviewRulerDecorationCollection>,
    /// The open change card (index into `changes`).
    card: Option<usize>,
    /// The card's old lines with their syntax styles, kept while the same lines are shown.
    card_hl: std::cell::RefCell<Option<(Vec<String>, CardStyles)>>,
    pub blame: Option<Entity<BlameColumn>>,
    goto: Option<Entity<gpui_component::input::InputState>>,
    pending_line: Option<u32>,
    pub caret: (u32, u32),
    /// What is on disk now, while in conflict.
    disk: Option<FileRead>,
    usages: Option<Entity<code_nav::UsagesPopup>>,
    /// Where the usages popup opens: the ⌘-clicked point, or the caret (⌘J) when `None`.
    usages_at: Option<Point<Pixels>>,
    /// The last ⌘-press in the text (position, when), so a ⌘-click's popup opens at the symbol
    /// clicked rather than at the caret.
    cmd_press: Option<(Point<Pixels>, std::time::Instant)>,
    /// The subscriptions of the find bar, the usages popup, the go-to-line box and the blame
    /// column: dropped with them, so opening them again and again does not pile up.
    find_sub: Option<Subscription>,
    usages_sub: Option<Subscription>,
    goto_sub: Option<Subscription>,
    blame_sub: Option<Subscription>,
    /// The indentation in use, and the user's pick for this file from the header's ⋯ menu.
    pub indent: TabSize,
    pub indent_override: Option<TabSize>,
    /// What `.editorconfig` asks for this file (read once per load).
    editorconfig: gitnoob_core::editorconfig::Indent,
    /// The ⌘F bar over the text (drives the editor's own search session).
    find: Option<Entity<FindBar>>,
    /// Gray for unused private code, a dotted underline for unused public code.
    unused: Option<gpui_component::input::TextDecorationCollection>,
    unused_seq: u64,
    /// The word "select next occurrence" picked at the caret: only whole words match it from then
    /// on. A selection made by hand matches inside words too.
    picked_word: Option<std::ops::Range<usize>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for FileEditor {}

impl FileEditor {
    pub fn new(project: Entity<Project>, source: Source, line: Option<u32>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        crate::editor_lang::init();
        let lang = crate::editor_lang::for_path(source.path());
        let readonly = !matches!(source, Source::Work { .. } | Source::Scratch { .. });
        let state = cx.new(|cx| {
            let mut st = EditorState::new(window, cx)
                .language(lang)
                .line_number(true)
                .folding(true)
                .indent_guides(true)
                // ⌘F opens our find bar (`open_find`), not the editor's built-in panel.
                .searchable(false)
                .soft_wrap(false)
                .scroll_beyond_last_line(Some(3))
                .gutter_decorations_width(px(3.));
            st.set_readonly(readonly, cx);
            st
        });
        let mut subs = vec![cx.subscribe_in(&state, window, Self::on_editor_event), cx.subscribe_in(&state, window, Self::on_edits)];
        subs.push(cx.subscribe_in(&project, window, |this, _, ev: &ProjectEvent, window, cx| {
            if let ProjectEvent::Refreshed(r) = ev {
                if r.status && matches!(this.source, Source::Work { .. }) {
                    this.check_disk(window, cx);
                    this.load_changes(cx);
                    if let Some(b) = &this.blame {
                        b.update(cx, |b, cx| b.reload(cx));
                    }
                }
                if r.status && matches!(this.source, Source::Scratch { .. }) {
                    this.check_disk(window, cx);
                }
            }
        }));
        if let Source::Scratch { path } = &source {
            // Saved from another project's tab: the same file.
            let name = path.clone();
            subs.push(cx.subscribe_in(&crate::scratch::entity(cx), window, move |this, _, ev: &crate::scratch::Saved, window, cx| {
                if ev.name == name {
                    this.check_disk(window, cx);
                }
            }));
        }
        let focus = state.read(cx).focus_handle(cx);
        subs.push(cx.on_blur(&focus, window, |this, _, cx| this.save_soon(Duration::ZERO, cx)));
        let mut this = Self {
            project,
            source,
            state,
            focus,
            loaded: false,
            read: None,
            base_hash: None,
            base: Rope::new(),
            disk_seq: 0,
            changes_seq: 0,
            save_state: if readonly { SaveState::ReadOnly } else { SaveState::Saved },
            save_error: None,
            readonly_reason: None,
            missing: false,
            save_task: None,
            saving: false,
            suppress_change: false,
            changes: Vec::new(),
            given_changes: None,
            bars: None,
            ruler: None,
            card: None,
            card_hl: Default::default(),
            blame: None,
            goto: None,
            pending_line: line,
            caret: (1, 1),
            disk: None,
            usages: None,
            usages_at: None,
            cmd_press: None,
            find_sub: None,
            usages_sub: None,
            goto_sub: None,
            blame_sub: None,
            find: None,
            indent: TabSize { tab_size: 4, hard_tabs: false },
            indent_override: None,
            editorconfig: Default::default(),
            unused: None,
            unused_seq: 0,
            picked_word: None,
            _subs: subs,
        };
        // A scratch is in no project, so its names lead nowhere.
        if !matches!(this.source, Source::Scratch { .. }) {
            code_nav::install(&this.state, this.project.clone(), this.source.path().to_string(), readonly, cx.entity().downgrade(), cx);
        }
        this.load(window, cx);
        this
    }

    pub fn path(&self) -> &str {
        self.source.path()
    }

    pub fn is_dirty(&self) -> bool {
        matches!(self.save_state, SaveState::Unsaved | SaveState::Saving | SaveState::Conflict | SaveState::Failed)
    }

    /// A write is on its way to disk.
    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn unsafe_to_close(&self) -> bool {
        matches!(self.save_state, SaveState::Conflict | SaveState::Failed)
    }

    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).text().to_string()
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.source.clone();
        let task = self.project.read(cx).call(cx, move |s| {
            let ec = match &source {
                Source::Scratch { .. } => Default::default(),
                _ => gitnoob_core::commands::indent_config(s, source.path().to_string()).unwrap_or_default(),
            };
            let read = match &source {
                Source::Work { path } => gitnoob_core::edit::read_file(s, path),
                Source::Scratch { path } => gitnoob_core::scratch::read(s, path),
                Source::Commit { oid, path } => gitnoob_core::diff::file_text(s, path, Some(oid), false).map(|text| FileRead { text, readonly: Some("commit".into()), eol: "lf".into(), ..Default::default() }),
                Source::Review { number, oid, path } => review_text(s, *number, oid, path).map(|text| FileRead { text, readonly: Some("commit".into()), eol: "lf".into(), ..Default::default() }),
            };
            Ok::<_, String>((read, ec))
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok((result, ec)) = task.await else { return };
            this.update_in(cx, |this, window, cx| {
                this.editorconfig = ec;
                match result {
                    Ok(read) => this.apply_read(read, window, cx),
                    Err(e) => {
                        this.loaded = true;
                        this.readonly_reason = Some(e);
                        this.save_state = SaveState::ReadOnly;
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_read(&mut self, mut read: FileRead, window: &mut Window, cx: &mut Context<Self>) {
        self.loaded = true;
        self.missing = read.missing;
        self.readonly_reason = read.readonly.clone().filter(|r| r != "commit");
        let readonly = read.readonly.is_some() || read.missing;
        self.base_hash = (!read.hash.is_empty()).then(|| read.hash.clone());
        // The text moves into the editor; `read` keeps only the facts (endings, BOM, why
        // read-only), so a tab holds one copy of its file, not three.
        let text = std::mem::take(&mut read.text);
        self.suppress_change = true;
        let indent = self.resolve_indent(&text, cx);
        self.indent = indent;
        // Past 2 MB the file is read-only and only looked at: no syntax tree for it.
        let plain = read.readonly.as_deref() == Some("large");
        self.state.update(cx, |s, cx| {
            if plain {
                s.set_highlighter("text", cx);
            }
            s.set_value(text, window, cx);
            s.set_readonly(readonly, cx);
            s.set_tab_size(indent, cx);
        });
        self.base = self.state.read(cx).text().clone();
        self.suppress_change = false;
        if readonly {
            self.save_state = SaveState::ReadOnly;
        }
        self.read = Some(read);
        if let Some(line) = self.pending_line.take() {
            self.go_to_line(line, window, cx);
        }
        self.load_changes(cx);
        self.load_unused(cx);
        if cfg!(debug_assertions) && self.find.is_none() {
            if let Ok(q) = std::env::var("GITNOOB_FIND") {
                self.open_find(window, cx);
                if let Some(bar) = self.find.clone() {
                    bar.update(cx, |b, cx| b.set_query(&q, window, cx));
                }
            }
        }
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    /// What to gray out (`symbols::unused_in`), for the text as saved.
    fn load_unused(&mut self, cx: &mut Context<Self>) {
        let Source::Work { path } = self.source.clone() else { return };
        if self.readonly_reason.is_some() || gitnoob_core::symbols::lang_of(&path).is_none() {
            return;
        }
        let rope = self.state.read(cx).text().clone();
        self.unused_seq += 1;
        let seq = self.unused_seq;
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::symbols::unused_in(s, &path, Some(&rope.to_string()), None).map(|m| (m, rope)));
        cx.spawn(async move |this, cx| {
            let Ok((marks, rope)) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.unused_seq != seq || *this.state.read(cx).text() != rope {
                    return;
                }
                let muted = ui(cx).placeholder;
                let decos: Vec<gpui_component::input::TextDecoration> = marks
                    .iter()
                    .map(|m| {
                        let dim = m.level == "dim";
                        let (a, b) = if dim { (m.block_from, m.block_to) } else { (m.from, m.to) };
                        let range = rope.offset_utf16_to_offset(a as usize)..rope.offset_utf16_to_offset(b as usize);
                        let style = if dim {
                            HighlightStyle { color: Some(muted), ..Default::default() }
                        } else {
                            HighlightStyle { underline: Some(UnderlineStyle { thickness: px(1.), color: Some(muted), wavy: false }), ..Default::default() }
                        };
                        gpui_component::input::TextDecoration::new(range, style)
                    })
                    .collect();
                match &this.unused {
                    Some(c) => c.set(decos, cx),
                    None => this.unused = Some(this.state.update(cx, |s, cx| s.create_decorations_collection(decos, cx))),
                }
            })
            .ok();
        })
        .detach();
    }

    fn on_editor_event(&mut self, state: &Entity<EditorState>, ev: &InputEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            InputEvent::Change => {
                if self.find.is_some() {
                    self.sync_find_count(cx);
                }
                if self.suppress_change || self.save_state == SaveState::ReadOnly {
                    return;
                }
                if *state.read(cx).text() == self.base && self.save_state != SaveState::Conflict {
                    self.save_state = SaveState::Saved;
                    cx.emit(EditorEvent::Changed);
                    return;
                }
                if self.save_state != SaveState::Conflict {
                    self.save_state = SaveState::Unsaved;
                }
                cx.emit(EditorEvent::Edited);
                cx.emit(EditorEvent::Changed);
                self.save_soon(Duration::from_millis(800), cx);
            }
            _ => {}
        }
        self.update_caret(cx);
    }

    // --- indentation -----------------------------------------------------------------------

    /// The file's indentation: the user's pick for this file, then `.editorconfig`, then the
    /// file's own leading whitespace, then Settings → Editor (Spaces / Tabs), then the language.
    fn resolve_indent(&self, text: &str, cx: &App) -> TabSize {
        if let Some(t) = self.indent_override {
            return t;
        }
        let g = &crate::state::config(cx).global;
        let ec = &self.editorconfig;
        let lang = crate::editor_lang::for_path(self.path());
        let lang_tabs = matches!(lang, "go") || self.path().rsplit('/').next().is_some_and(|n| n == "Makefile" || n.ends_with(".mk"));
        let lang_size = if matches!(lang, "javascript" | "typescript" | "tsx" | "json" | "yaml" | "html" | "css" | "vue" | "ruby" | "markdown") { 2 } else { 4 };
        let detected = detect_indent(text);
        let tabs = match ec.style.as_deref() {
            Some("tab") => true,
            Some("space") => false,
            _ => match detected {
                Some(d) => d.hard_tabs,
                None => match g.indent_style.as_str() {
                    "tabs" => true,
                    "spaces" => false,
                    _ => lang_tabs,
                },
            },
        };
        let size = if tabs {
            ec.tab_width.or(ec.size).map(|n| n as usize).unwrap_or(g.tab_width.max(1) as usize)
        } else {
            ec.size.map(|n| n as usize).or(detected.filter(|d| !d.hard_tabs).map(|d| d.tab_size)).unwrap_or(if g.indent_style == "spaces" { g.indent_size.max(1) as usize } else { lang_size })
        };
        TabSize { tab_size: size.clamp(1, 16), hard_tabs: tabs }
    }

    /// The header's ⋯ menu: indent this file with `pick` (None = back to automatic).
    pub fn set_indent_override(&mut self, pick: Option<TabSize>, cx: &mut Context<Self>) {
        self.indent_override = pick;
        let text = self.text(cx);
        let indent = self.resolve_indent(&text, cx);
        self.indent = indent;
        self.state.update(cx, |s, cx| s.set_tab_size(indent, cx));
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    // --- find (⌘F) ------------------------------------------------------------------------------

    /// Open (or re-focus) the find bar; a selection on one line becomes the query.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = {
            let st = self.state.read(cx);
            let r = st.selected_range();
            let t = st.text().slice(r).to_string();
            (!t.is_empty() && !t.contains('\n')).then_some(t)
        };
        if self.find.is_none() {
            let bar = cx.new(|cx| FindBar::new("Find in file", window, cx).with_toggles());
            let sub = cx.subscribe_in(&bar, window, |this, bar, ev: &FindEvent, window, cx| match ev {
                FindEvent::Query(q) => {
                    let opts = bar.read(cx).options();
                    let q = q.clone();
                    this.state.update(cx, |s, cx| {
                        s.set_search_whole_word(opts.word, cx);
                        s.set_search_query(q, !opts.case, cx);
                        // Reveal the first match from the top of the view without moving past it.
                        if s.previous_search_match(cx).is_some() {
                            s.next_search_match(cx);
                        }
                    });
                    this.sync_find_count(cx);
                }
                FindEvent::Next | FindEvent::Previous => {
                    let next = matches!(ev, FindEvent::Next);
                    this.state.update(cx, |s, cx| if next { s.next_search_match(cx) } else { s.previous_search_match(cx) });
                    this.sync_find_count(cx);
                }
                FindEvent::Close => this.close_find(true, window, cx),
            });
            self.find_sub = Some(sub);
            self.find = Some(bar);
        }
        if let Some(bar) = self.find.clone() {
            if let Some(q) = selected {
                bar.update(cx, |b, cx| b.set_query(&q, window, cx));
            } else {
                // Highlight the kept query again.
                let (q, opts) = { let b = bar.read(cx); (b.query(cx), b.options()) };
                if !q.is_empty() {
                    self.state.update(cx, |s, cx| s.set_search_query(q, !opts.case, cx));
                    self.sync_find_count(cx);
                }
            }
            FindBar::focus_query(&bar, window, cx);
        }
        cx.notify();
    }

    /// Close the bar; `select` leaves the current match selected (Esc), like Zed.
    fn close_find(&mut self, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_none() {
            return;
        }
        self.find_sub = None;
        self.state.update(cx, |s, cx| {
            let m = &s.search_session().matcher;
            let current = if select { m.current().and_then(|i| m.matched_ranges().get(i).cloned()) } else { None };
            s.close_search(cx);
            if let Some(r) = current {
                s.set_selected_range(r, cx);
            }
        });
        let f = self.state.read(cx).focus_handle(cx);
        window.focus(&f, cx);
        cx.notify();
    }

    fn sync_find_count(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = self.find.clone() else { return };
        let (has_query, count) = {
            let session = self.state.read(cx).search_session();
            let m = &session.matcher;
            (!session.query.is_empty(), (m.current().unwrap_or(0), m.len()))
        };
        bar.update(cx, |b, cx| b.set_count(has_query.then_some(count), cx));
    }

    /// A completion accepted a project class (PHP) or item (Rust): add the `use` line it needs,
    /// as the Vue app's `addImport` does.
    fn on_edits(&mut self, state: &Entity<EditorState>, ev: &gpui_component::input::InputEditsEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.suppress_change || self.save_state == SaveState::ReadOnly {
            return;
        }
        let [(edit, rope)] = ev.edits() else { return };
        if edit.new_end_byte <= edit.start_byte + 1 || edit.new_end_byte > rope.len() {
            return;
        }
        let inserted = rope.slice(edit.start_byte..edit.new_end_byte).to_string();
        let Some(class_path) = code_nav::offered(self.path(), &inserted) else { return };
        let path = self.path().to_string();
        let text = rope.to_string();
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::commands::complete_import(s, path, text, class_path, inserted));
        let state = state.clone();
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Some(insert)) = task.await else { return };
            state
                .update_in(cx, |st, window, cx| {
                    let rope = st.text().clone();
                    let at = rope.offset_utf16_to_offset(insert.offset as usize);
                    if at > rope.len() {
                        return;
                    }
                    // Insert at `at` and put the selection back where it was (shifted).
                    let sel = st.selected_range();
                    let n = insert.text.len();
                    let shift = |o: usize| if o >= at { o + n } else { o };
                    st.set_selected_range(at..at, cx);
                    st.insert(insert.text.clone(), window, cx);
                    st.set_selected_range(shift(sel.start)..shift(sel.end), cx);
                })
                .ok();
        })
        .detach();
    }

    fn update_caret(&mut self, cx: &mut Context<Self>) {
        let p = self.state.read(cx).cursor_position();
        let caret = (p.line + 1, p.character + 1);
        if caret != self.caret {
            self.caret = caret;
            cx.emit(EditorEvent::Changed);
        }
    }

    /// Saves after `delay` (replacing a pending save).
    pub fn save_soon(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if self.save_state != SaveState::Unsaved {
            return;
        }
        self.save_task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            this.update(cx, |this, cx| this.save(cx)).ok();
        }));
    }

    /// Writes now if there is anything to write (closing the tab, leaving it).
    pub fn flush(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.save_state != SaveState::Unsaved {
            return;
        }
        let (Source::Work { path } | Source::Scratch { path }) = self.source.clone() else { return };
        let scratch = matches!(self.source, Source::Scratch { .. }).then(|| path.clone());
        let in_scratches = scratch.is_some();
        let rope = self.state.read(cx).text().clone();
        let expected = self.base_hash.clone();
        let shape = if self.missing { self.read.as_ref().map(|r| (r.eol == "crlf", r.bom)) } else { None };
        self.saving = true;
        self.disk_seq += 1;
        self.save_state = SaveState::Saving;
        cx.emit(EditorEvent::Changed);
        let task = self.project.read(cx).call(cx, move |s| {
            let write = if in_scratches { gitnoob_core::scratch::write } else { gitnoob_core::edit::write_file };
            write(s, &path, &rope.to_string(), expected.as_deref(), shape).map(|h| (h, rope))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                this.disk_seq += 1;
                match result {
                    Ok((hash, rope)) => {
                        this.base_hash = Some(hash);
                        this.missing = false;
                        this.base = rope;
                        this.save_error = None;
                        if let Some(name) = scratch {
                            crate::scratch::saved(name, cx);
                        }
                        if *this.state.read(cx).text() == this.base {
                            this.save_state = SaveState::Saved;
                            this.load_unused(cx);
                        } else {
                            this.save_state = SaveState::Unsaved;
                            this.save_soon(Duration::from_millis(800), cx);
                        }
                    }
                    Err(e) if e.trim_start_matches("Error: ").starts_with("Conflict") => {
                        this.save_state = SaveState::Conflict;
                    }
                    Err(e) => {
                        this.save_state = SaveState::Failed;
                        this.save_error = Some(e);
                    }
                }
                cx.emit(EditorEvent::Changed);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Edits that could not be saved are dropped (the tab closes anyway).
    pub fn forget_edits(&mut self) {
        self.save_state = SaveState::Saved;
        self.save_task = None;
    }

    /// The watcher saw the work tree change: read the file again and compare hashes.
    fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || !self.loaded {
            return;
        }
        let (Source::Work { path } | Source::Scratch { path }) = self.source.clone() else { return };
        let read = if matches!(self.source, Source::Scratch { .. }) { gitnoob_core::scratch::read } else { gitnoob_core::edit::read_file };
        self.disk_seq += 1;
        let seq = self.disk_seq;
        let task = self.project.read(cx).call(cx, move |s| read(s, &path));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(read) = task.await else { return };
            this.update_in(cx, |this, window, cx| {
                // A save or a newer read since: this read may show the file before that save.
                if this.saving || this.disk_seq != seq {
                    return;
                }
                let same = (read.missing && this.missing) || (!read.hash.is_empty() && this.base_hash.as_deref() == Some(read.hash.as_str()));
                if same {
                    if this.save_state == SaveState::Conflict {
                        this.save_state = SaveState::Unsaved;
                        this.save_soon(Duration::from_millis(100), cx);
                        cx.emit(EditorEvent::Changed);
                    }
                    return;
                }
                let dirty = matches!(this.save_state, SaveState::Unsaved | SaveState::Conflict | SaveState::Failed);
                if dirty {
                    this.save_state = SaveState::Conflict;
                    this.save_task = None;
                    this.disk = Some(read);
                    cx.emit(EditorEvent::Changed);
                    cx.notify();
                } else {
                    // Nothing typed: take theirs quietly, caret kept.
                    let caret = this.state.read(cx).cursor_position();
                    this.apply_read(read, window, cx);
                    this.state.update(cx, |s, cx| s.set_cursor_position(caret, window, cx));
                }
            })
            .ok();
        })
        .detach();
    }

    fn keep_mine(&mut self, cx: &mut Context<Self>) {
        if let Some(disk) = self.disk.take() {
            self.base_hash = (!disk.hash.is_empty()).then_some(disk.hash);
            self.missing = disk.missing;
        }
        self.save_state = SaveState::Unsaved;
        self.save(cx);
    }

    /// "Changed on disk" → Compare: pick, difference by difference, then save the result over
    /// the disk's version.
    fn compare_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(disk), Source::Work { path } | Source::Scratch { path }) = (self.disk.clone(), self.source.clone()) else { return };
        let mine = self.text(cx);
        let weak = cx.entity().downgrade();
        crate::conflict_dialogs::open_compare(
            &path,
            mine,
            disk.text,
            move |merged, window, cx| {
                weak.update(cx, |this, cx| this.accept_merged(merged, window, cx)).ok();
            },
            window,
            cx,
        );
    }

    fn accept_merged(&mut self, merged: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(disk) = self.disk.take() {
            self.base_hash = (!disk.hash.is_empty()).then_some(disk.hash);
            self.missing = disk.missing;
        }
        self.suppress_change = true;
        self.state.update(cx, |s, cx| s.set_value(merged, window, cx));
        self.suppress_change = false;
        self.save_state = SaveState::Unsaved;
        self.save(cx);
    }

    fn take_theirs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(disk) = self.disk.take() {
            self.save_state = SaveState::Saved;
            self.apply_read(disk, window, cx);
        }
    }

    // --- change bars ------------------------------------------------------------------------

    /// The bars in the gutter and the scrollbar: changes since HEAD, or what a commit changed in it.
    pub fn load_changes(&mut self, cx: &mut Context<Self>) {
        if self.readonly_reason.is_some() {
            return;
        }
        if let Some(changes) = self.given_changes.clone() {
            if self.loaded {
                self.set_changes(changes, cx);
            }
            return;
        }
        let source = self.source.clone();
        self.changes_seq += 1;
        let seq = self.changes_seq;
        let task = self.project.read(cx).call(cx, move |s| {
            let diff = match &source {
                Source::Work { path } => gitnoob_core::diff::head_file_diff(s, path),
                Source::Commit { oid, path } => gitnoob_core::diff::commit_file_diff(s, oid, path),
                Source::Scratch { .. } | Source::Review { .. } => return Ok(Vec::new()),
            };
            diff.map(|d| changes_of(&d))
        });
        cx.spawn(async move |this, cx| {
            let Ok(changes) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.changes_seq == seq {
                    this.set_changes(changes, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Bars from the owner rather than from git (a review's file, against its patch).
    pub fn set_given_changes(&mut self, changes: Vec<Change>, cx: &mut Context<Self>) {
        self.given_changes = Some(changes);
        self.load_changes(cx);
    }

    fn set_changes(&mut self, changes: Vec<Change>, cx: &mut Context<Self>) {
        let w = work(cx);
        let accent = ui(cx).accent;
        let rope = self.state.read(cx).text().clone();
        let lines = rope.lines_len().max(1);
        let line_range = |start: usize, len: usize| {
            let s = start.min(lines - 1);
            let e = (start + len.max(1) - 1).min(lines - 1);
            let a = rope.line_start_offset(s);
            let b = rope.line_end_offset(e);
            a..b.max(a)
        };
        let mut bars = Vec::new();
        let mut marks = Vec::new();
        for ch in &changes {
            let (color, range) = match ch.kind {
                ChangeKind::Added => (w.added, line_range(ch.start, ch.len)),
                ChangeKind::Modified => (accent, line_range(ch.start, ch.len)),
                ChangeKind::Deleted => {
                    let at = rope.line_start_offset(ch.start.min(lines - 1));
                    (w.removed, at..at)
                }
            };
            bars.push(GutterDecoration::new(range.clone()).with_color(color));
            marks.push(OverviewRulerDecoration::new(range).with_lane(OverviewRulerLane::Left).with_color(color));
        }
        match &self.bars {
            Some(c) => c.set(bars, cx),
            None => self.bars = Some(self.state.update(cx, |s, cx| s.create_gutter_decorations_collection(bars, cx))),
        }
        match &self.ruler {
            Some(c) => c.set(marks, cx),
            None => self.ruler = Some(self.state.update(cx, |s, cx| s.create_overview_ruler_decorations_collection(marks, cx))),
        }
        // A card whose change went away closes.
        if let Some(i) = self.card {
            let old = self.changes.get(i).map(|c| (c.start, c.len));
            self.card = changes.iter().position(|c| Some((c.start, c.len)) == old);
        }
        self.changes = changes;
        cx.notify();
    }

    fn current_line(&self, cx: &App) -> usize {
        self.state.read(cx).cursor_position().line as usize
    }

    fn step_change(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.changes.is_empty() {
            return;
        }
        let line = self.card.map(|i| self.changes[i].start).unwrap_or_else(|| self.current_line(cx));
        let n = self.changes.len();
        let next = if by > 0 {
            self.changes.iter().position(|c| c.start > line).unwrap_or(0)
        } else {
            self.changes.iter().rposition(|c| c.start < line).unwrap_or(n - 1)
        };
        let start = self.changes[next].start as u32;
        self.go_to_line(start + 1, window, cx);
        if self.card.is_some() {
            self.card = Some(next);
        }
        cx.notify();
    }

    // --- line and multi-caret keys (`editor_keys.rs`) ----------------------------------------

    /// Runs one of the editing keys. They also match while the find bar or the go-to-line box has
    /// the focus, and in a file that is read-only: the key is passed on there.
    fn edit_key(&mut self, f: impl FnOnce(&str, &[Sel]) -> Option<KeyChange>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded || !self.focus.is_focused(window) || self.save_state == SaveState::ReadOnly {
            cx.propagate();
            return;
        }
        self.state.update(cx, |s, cx| {
            let sels = s.selections();
            let rope = s.text().clone();
            let Some(change) = f(&rope.to_string(), &sels) else { return };
            // Setting the selection ends the run of typing, so this is an undo step of its own.
            s.set_selections(sels, cx);
            let range = lsp_types::Range { start: rope.offset_to_position(change.range.start), end: rope.offset_to_position(change.range.end) };
            s.apply_lsp_edits(&vec![lsp_types::TextEdit { range, new_text: change.text }], window, cx);
            s.set_selections(change.sels, cx);
        });
        self.update_caret(cx);
    }

    fn toggle_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path().to_string();
        self.edit_key(|text, sels| editor_keys::toggle_comment(text, sels, |at| crate::editor_lang::comment_marks(&path, &text[..at])), window, cx);
    }

    /// The word at each caret first when nothing is selected, then one more occurrence each time,
    /// or all of them at once.
    fn select_occurrence(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            cx.propagate();
            return;
        }
        let picked = &mut self.picked_word;
        self.state.update(cx, |s, cx| {
            let text = s.text().to_string();
            let mut sels = s.selections();
            if sels[0].0.is_empty() {
                let Some(word) = editor_keys::word_at(&text, sels[0].0.start) else { return };
                *picked = Some(word);
                for (r, _) in &mut sels {
                    if r.start == r.end {
                        *r = editor_keys::word_at(&text, r.start).unwrap_or(r.clone());
                    }
                }
                s.set_selections(sels.clone(), cx);
                if !all {
                    return;
                }
            }
            let whole = picked.as_ref() == Some(&sels[0].0);
            if all {
                s.set_selections(editor_keys::all_occurrences(&text, sels[0].clone(), whole), cx);
            } else if let Some(next) = editor_keys::next_occurrence(&text, &sels, whole) {
                s.add_selection(next, cx);
            }
        });
        self.update_caret(cx);
        cx.notify();
    }

    fn unselect_occurrence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            cx.propagate();
            return;
        }
        self.state.update(cx, |s, cx| {
            let mut sels = s.selections();
            let Some(last) = editor_keys::last_added(&sels) else { return };
            sels.remove(last);
            // Put in last, the one before it is what the view scrolls to.
            let before = editor_keys::last_added(&sels).map(|i| sels.remove(i).0);
            s.set_selections(sels, cx);
            if let Some(r) = before {
                s.add_selection(r, cx);
            }
            cx.notify();
        });
    }

    /// Opens the change card for the change covering `row` (0-based).
    fn open_card_at(&mut self, row: usize, cx: &mut Context<Self>) {
        self.card = self.changes.iter().position(|c| row >= c.start && row < c.start + c.len.max(1));
        cx.notify();
    }

    fn revert_change(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ch) = self.changes.get(i).cloned() else { return };
        if self.is_dirty() {
            self.save_state = SaveState::Unsaved;
            self.save(cx);
            self.project.update(cx, |p, cx| p.notify(crate::views::Notice::info("Saved your edits first. Open the change again"), cx));
            self.card = None;
            return;
        }
        self.state.update(cx, |s, cx| {
            let rope = s.text().clone();
            let lines = rope.lines_len();
            let total = rope.len();
            // The lines this change covers now, newline included (except at the very end).
            let start = if ch.start >= lines { total } else { rope.line_start_offset(ch.start) };
            let end = if ch.kind == ChangeKind::Deleted { start } else if ch.start + ch.len >= lines { total } else { rope.line_start_offset(ch.start + ch.len) };
            let mut text = ch.old.join("\n");
            if !ch.old.is_empty() && (end < total || ch.kind == ChangeKind::Deleted) {
                text.push('\n');
            }
            s.set_selected_range(start..end, cx);
            s.replace(text, window, cx);
        });
        self.card = None;
        cx.notify();
    }

    fn stage_change(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(ch) = self.changes.get(i).cloned() else { return };
        let Source::Work { path } = self.source.clone() else { return };
        self.save(cx);
        let (lo, hi) = (ch.start as u32 + 1, (ch.start + ch.len) as u32);
        self.card = None;
        self.project.update(cx, |p, cx| {
            p.op(
                "Staging…",
                move |s| {
                    let diff = gitnoob_core::diff::working_file_diff(s, &path, gitnoob_core::diff::Side::Unstaged)?;
                    // The unstaged blocks that touch these new-side lines, picked line by line.
                    for (hunk, h) in diff.hunks.iter().enumerate() {
                        let mut lines = gitnoob_core::work::Lines::default();
                        let mut i = 0;
                        while i < h.lines.len() {
                            if !matches!(h.lines[i].origin, '+' | '-') {
                                i += 1;
                                continue;
                            }
                            let (mut added, mut removed) = (Vec::new(), Vec::new());
                            while i < h.lines.len() && matches!(h.lines[i].origin, '+' | '-') {
                                let l = &h.lines[i];
                                if l.origin == '+' {
                                    added.extend(l.new_lineno);
                                } else {
                                    removed.extend(l.old_lineno);
                                }
                                i += 1;
                            }
                            let at = h.lines.get(i).and_then(|l| l.new_lineno).unwrap_or(u32::MAX);
                            let hit = added.iter().any(|&n| n >= lo && n <= hi.max(lo)) || (added.is_empty() && (at == lo || at == hi + 1));
                            if hit {
                                lines.added.extend(added);
                                lines.removed.extend(removed);
                            }
                        }
                        if !lines.added.is_empty() || !lines.removed.is_empty() {
                            return gitnoob_core::work::apply_hunk(s, &path, hunk, gitnoob_core::work::HunkAction::Stage, Some(lines));
                        }
                    }
                    Err("That change is staged already".into())
                },
                |_, _, _| {},
                cx,
            )
        });
    }

    // --- navigation -------------------------------------------------------------------------

    /// Acts on what a ⌘-click (or ⌘J) resolved to.
    pub fn navigate(&mut self, nav: code_nav::Nav, window: &mut Window, cx: &mut Context<Self>) {
        match nav {
            code_nav::Nav::One(t, note) => {
                if let Some(n) = note {
                    self.project.update(cx, |p, cx| p.notify(crate::views::Notice::info(n), cx));
                }
                cx.emit(EditorEvent::Open(CenterItem::Jump { path: t.path, line: Some(t.line) }));
            }
            code_nav::Nav::Note(n) => self.project.update(cx, |p, cx| p.notify(crate::views::Notice::info(n), cx)),
            code_nav::Nav::Many { title, targets, possible, note } => {
                if let Some(n) = note {
                    self.project.update(cx, |p, cx| p.notify(crate::views::Notice::info(n), cx));
                }
                let path = self.path().to_string();
                let popup = cx.new(|cx| code_nav::UsagesPopup::new(title, targets, possible, &path, cx));
                // At the ⌘-clicked symbol, or at the caret for ⌘J. (The editor is mid-update
                // here, so where that is gets worked out when drawing.)
                self.usages_at = self.cmd_press.take().filter(|(_, at)| at.elapsed() < Duration::from_secs(3)).map(|(p, _)| p);
                let sub = cx.subscribe_in(&popup, window, |this, _, ev: &code_nav::UsagesEvent, window, cx| {
                    match ev {
                        code_nav::UsagesEvent::Open(t) => cx.emit(EditorEvent::Open(CenterItem::Jump { path: t.path.clone(), line: Some(t.line) })),
                        code_nav::UsagesEvent::Dismiss => this.focus_editor(window, cx),
                    }
                    this.usages = None;
                    this.usages_sub = None;
                    cx.notify();
                });
                self.usages_sub = Some(sub);
                let f = popup.read(cx).focus.clone();
                window.focus(&f, cx);
                self.usages = Some(popup);
                cx.notify();
            }
        }
    }

    // --- go to line --------------------------------------------------------------------------

    pub fn go_to_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded {
            self.pending_line = Some(line);
            return;
        }
        let line = line.saturating_sub(1);
        self.state.update(cx, |s, cx| s.set_cursor_position(Position::new(line, 0), window, cx));
        self.update_caret(cx);
        self.reveal_row(line as usize, 0, window, cx);
    }

    /// Scrolls `row` (0-based) to the middle of the view unless it is in the middle half already. A
    /// file that just opened has not been laid out yet, and the editor's own scroll-to-caret does
    /// nothing then (a jump into another file stayed at the top): wait a frame or two for it.
    fn reveal_row(&mut self, row: usize, tries: u8, window: &mut Window, cx: &mut Context<Self>) {
        let st = self.state.read(cx);
        let (Some(lh), Some(visible)) = (st.line_height(), st.visible_row_range()) else {
            if tries < 10 {
                cx.on_next_frame(window, move |this, window, cx| this.reveal_row(row, tries + 1, window, cx));
            }
            return;
        };
        let view_h = f64::from(f32::from(st.input_bounds().size.height));
        if view_h <= 0.0 {
            if tries < 10 {
                cx.on_next_frame(window, move |this, window, cx| this.reveal_row(row, tries + 1, window, cx));
            }
            return;
        }
        // Already in the middle half of the view: leave the scroll alone.
        let margin = visible.len() / 4;
        if row >= visible.start + margin && row + margin < visible.end {
            return;
        }
        let offset = st.text().line_start_offset(row.min(st.text().lines_len().saturating_sub(1)));
        let display_row = st.display_map().offset_to_display_row(offset, false);
        let lh = f64::from(f32::from(lh));
        let y = -(display_row as f64 * lh - (view_h - lh) / 2.0).max(0.0);
        self.state.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
    }

    pub fn open_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| gpui_component::input::InputState::new(window, cx).placeholder("Line number"));
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let v: String = input.read(cx).value().trim().to_string();
                let line = v.split(':').next().and_then(|l| l.parse::<u32>().ok());
                this.goto = None;
                this.goto_sub = None;
                if let Some(l) = line {
                    this.go_to_line(l, window, cx);
                }
                cx.notify();
            }
            InputEvent::Blur => {
                this.goto = None;
                this.goto_sub = None;
                cx.notify();
            }
            _ => {}
        });
        self.goto_sub = Some(sub);
        self.goto = Some(input.clone());
        cx.on_next_frame(window, move |_, window, cx| input.update(cx, |s, cx| s.focus(window, cx)));
        cx.notify();
    }

    pub fn focus_editor(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    // --- blame --------------------------------------------------------------------------------

    pub fn set_blame(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on == self.blame.is_some() {
            return;
        }
        if on {
            let at = match &self.source {
                Source::Commit { oid, .. } | Source::Review { oid, .. } => Some(oid.clone()),
                Source::Work { .. } | Source::Scratch { .. } => None,
            };
            let col = cx.new(|cx| BlameColumn::new(self.project.clone(), self.path().to_string(), at, self.state.clone(), window, cx));
            let sub = cx.subscribe_in(&col, window, |this, _, ev: &BlameEvent, window, cx| match ev {
                BlameEvent::Open(item) => cx.emit(EditorEvent::Open(item.clone())),
                BlameEvent::Close => {
                    this.blame = None;
                    this.blame_sub = None;
                    this.state.update(cx, |s, cx| s.set_folding(true, window, cx));
                    cx.emit(EditorEvent::Changed);
                    cx.notify();
                }
            });
            self.blame_sub = Some(sub);
            // Folding hides rows and the column reads rows as lines.
            self.state.update(cx, |s, cx| s.set_folding(false, window, cx));
            self.blame = Some(col);
        } else {
            self.blame = None;
            self.blame_sub = None;
            self.state.update(cx, |s, cx| s.set_folding(true, window, cx));
        }
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    fn on_gutter_click(&mut self, ev: &MouseDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let hit = self.state.read(cx).hit_test(ev.position);
        if let Some(hit) = hit {
            if let (InputHitArea::Gutter { column: Some(col), .. }, Some(row)) = (hit.area, hit.row) {
                if matches!(col, gpui_component::input::GutterColumn::Decorations) {
                    self.open_card_at(row, cx);
                }
            }
        }
    }

    fn render_card(&self, i: usize, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let ch = &self.changes[i];
        let editable = matches!(self.source, Source::Work { .. }) && self.save_state != SaveState::ReadOnly;
        let n = self.changes.len();
        let old_text = ch.old.join("\n");
        let (kind, tint) = match ch.kind {
            ChangeKind::Added => ("Added lines", w.added),
            ChangeKind::Modified => ("Changed lines", c.accent),
            ChangeKind::Deleted => ("Deleted lines", w.removed),
        };
        let styles = self.card_styles(&ch.old, cx);
        div()
            .id("change-card")
            .occlude()
            // A click anywhere else closes it; one on another change marker opens that one.
            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                let on_marker = this.state.read(cx).hit_test(ev.position).is_some_and(|hit| {
                    matches!(hit.area, InputHitArea::Gutter { column: Some(gpui_component::input::GutterColumn::Decorations), .. })
                });
                if !on_marker {
                    this.card = None;
                    cx.notify();
                }
            }))
            .w(width)
            .rounded(px(6.))
            .border_1()
            .border_color(c.border)
            .bg(c.popover)
            .shadow_lg()
            .text_size(u(13.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .h(u(36.))
                    .px(u(10.))
                    .gap(u(6.))
                    .border_b_1()
                    .border_color(c.border)
                    .child(div().size(u(8.)).rounded_full().bg(tint))
                    .child(div().text_color(c.muted).child(format!("Change {} of {n} · {kind}", i + 1)))
                    .child(div().flex_1())
                    .child(Button::new("card-prev").icon(icon("chevron-up")).ghost().xsmall().tooltip("Previous change (⌥↑)").on_click(cx.listener(|this, _, window, cx| this.step_change(-1, window, cx))))
                    .child(Button::new("card-next").icon(icon("chevron-down")).ghost().xsmall().tooltip("Next change (⌥↓)").on_click(cx.listener(|this, _, window, cx| this.step_change(1, window, cx))))
                    .child(Button::new("card-close").icon(gpui_component::IconName::Close).ghost().xsmall().on_click(cx.listener(|this, _, _, cx| {
                        this.card = None;
                        cx.notify();
                    }))),
            )
            .when(!ch.old.is_empty(), |d| {
                d.child(
                    div()
                        .id("card-old")
                        .max_h(u(260.))
                        .overflow_scroll()
                        // What was there before: red when it is gone, the change colour when it
                        // was rewritten.
                        .bg(Hsla { a: 0.10, ..tint })
                        .border_l_2()
                        .border_color(tint)
                        .text_color(c.text)
                        .px(u(10.))
                        .py(u(6.))
                        .font_family(code_font(cx))
                        .text_size(code_size(cx))
                        .children(styles.into_iter().map(|(text, hl)| div().whitespace_nowrap().child(StyledText::new(text).with_highlights(hl)))),
                )
            })
            .when(ch.old.is_empty(), |d| d.child(div().px(u(10.)).py(u(8.)).text_color(c.muted).child("New lines: nothing was here at the last commit.")))
            .child(
                h_flex()
                    .p(u(8.))
                    .gap(u(6.))
                    .border_t_1()
                    .border_color(c.border)
                    .when(editable, |d| {
                        d.child(Button::new("card-revert").label("Revert").icon(icon("undo-2")).small().on_click(cx.listener(move |this, _, window, cx| this.revert_change(i, window, cx))))
                            .child(Button::new("card-stage").label("Stage this change").icon(icon("plus")).small().on_click(cx.listener(move |this, _, _, cx| this.stage_change(i, cx))))
                    })
                    .child(div().flex_1())
                    .when(!old_text.is_empty(), |d| {
                        d.child(Button::new("card-copy").label("Copy").icon(icon("copy")).ghost().small().tooltip("Copy the old lines").on_click(move |_, _, cx| crate::graph_util::copy(old_text.clone(), cx)))
                    }),
            )
    }
}

/// Each old line of a change card, tabs expanded, with its syntax styles.
type CardStyles = Vec<(String, Vec<(std::ops::Range<usize>, HighlightStyle)>)>;

impl FileEditor {
    fn card_styles(&self, old: &[String], cx: &App) -> CardStyles {
        if let Some((key, styles)) = self.card_hl.borrow().as_ref() {
            if key.as_slice() == old {
                return styles.clone();
            }
        }
        let lines: Vec<String> = old.iter().map(|l| if l.is_empty() { " ".to_string() } else { crate::diff_model::expand_tabs(l) }).collect();
        let theme = gpui_component::ActiveTheme::theme(cx).highlight_theme.clone();
        let hl = crate::editor_lang::highlight_lines(crate::editor_lang::for_path(self.path()), &lines, &theme);
        let styles: CardStyles = lines.into_iter().zip(hl).collect();
        *self.card_hl.borrow_mut() = Some((old.to_vec(), styles.clone()));
        styles
    }
}

/// Indentation from the file's own leading whitespace (the commonest step); `None` when the
/// file has no indented lines to go by.
fn detect_indent(text: &str) -> Option<TabSize> {
    let mut tabs = 0;
    let mut counts = [0usize; 9];
    let mut prev = 0usize;
    for line in text.lines().take(2000) {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let n = line.len() - line.trim_start_matches(' ').len();
        let step = n.abs_diff(prev);
        if (1..=8).contains(&step) {
            counts[step] += 1;
        }
        prev = n;
    }
    let spaces: usize = counts.iter().sum();
    if tabs == 0 && spaces == 0 {
        return None;
    }
    if tabs > spaces {
        return Some(TabSize { tab_size: 4, hard_tabs: true });
    }
    let best = (2..=8).max_by_key(|&s| counts[s]).filter(|&s| counts[s] > 0)?;
    Some(TabSize { tab_size: best, hard_tabs: false })
}

/// The changes against HEAD as runs of new-side lines.
pub fn changes_of(diff: &FileDiff) -> Vec<Change> {
    let hunks: Vec<Vec<(char, &str, Option<u32>)>> = diff.hunks.iter().map(|h| h.lines.iter().map(|l| (l.origin, l.content.as_str(), l.new_lineno)).collect()).collect();
    changes_of_lines(&hunks)
}

/// The same from a unified patch as a forge sends it (`@@` hunks, no git headers needed).
pub fn changes_of_patch(patch: &str) -> Vec<Change> {
    let mut hunks: Vec<Vec<(char, &str, Option<u32>)>> = Vec::new();
    let mut new = 0u32;
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("@@") {
            // "@@ -a,b +c,d @@": the new side starts at c.
            new = rest.split_whitespace().find_map(|t| t.strip_prefix('+')).and_then(|t| t.split(',').next()).and_then(|n| n.parse().ok()).unwrap_or(1);
            hunks.push(Vec::new());
            continue;
        }
        let Some(hunk) = hunks.last_mut() else { continue };
        match line.chars().next() {
            Some('+') => {
                hunk.push(('+', &line[1..], Some(new)));
                new += 1;
            }
            Some('-') => hunk.push(('-', &line[1..], None)),
            Some('\\') => {}
            Some(' ') | None => {
                hunk.push((' ', line.get(1..).unwrap_or(""), Some(new)));
                new += 1;
            }
            // A git header of a next file ends the hunks of this one.
            Some(_) => break,
        }
    }
    changes_of_lines(&hunks)
}

/// Runs of '+' / '-' lines (origin, text, new-side number) per hunk, as changes.
fn changes_of_lines(hunks: &[Vec<(char, &str, Option<u32>)>]) -> Vec<Change> {
    let mut out = Vec::new();
    for lines in hunks {
        let mut i = 0;
        while i < lines.len() {
            if !matches!(lines[i].0, '+' | '-') {
                i += 1;
                continue;
            }
            let mut old = Vec::new();
            let mut added = Vec::new();
            // The new-side line this block starts at: the next line with a new number.
            let mut start_new: Option<u32> = None;
            while i < lines.len() && matches!(lines[i].0, '+' | '-') {
                match lines[i].0 {
                    '-' => old.push(lines[i].1.trim_end_matches(['\n', '\r']).to_string()),
                    _ => {
                        added.push(lines[i].2.unwrap_or(0));
                        start_new = start_new.or(lines[i].2);
                    }
                }
                i += 1;
            }
            let start = match start_new {
                Some(n) => n as usize - 1,
                None => lines.get(i).and_then(|l| l.2).map(|n| n as usize - 1).unwrap_or_else(|| lines.iter().filter_map(|l| l.2).max().unwrap_or(0) as usize),
            };
            let kind = if added.is_empty() {
                ChangeKind::Deleted
            } else if old.is_empty() {
                ChangeKind::Added
            } else {
                ChangeKind::Modified
            };
            out.push(Change { start, len: added.len(), old, kind });
        }
    }
    out
}

/// A review's file at its head: from the local commit, else from the forge.
fn review_text(s: &gitnoob_core::state::AppState, number: i64, oid: &str, path: &str) -> Result<String, String> {
    let local = if oid.is_empty() { Err(String::new()) } else { gitnoob_core::diff::file_text(s, path, Some(oid), false) };
    match local {
        Ok(text) => Ok(text),
        Err(_) if number > 0 => gitnoob_core::commands::forge_review_file_text(s, number, path.to_string())
            .map_err(|e| format!("The review's head commit is not in this repository, and the forge did not send the file: {e}")),
        Err(_) => Err("The review's head commit is not in this repository. Fetch its branch to read the whole file.".into()),
    }
}

#[cfg(test)]
mod patch_tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn bars_from_a_forge_patch() {
        let patch = "@@ -1,5 +1,6 @@\n a\n-b\n+B\n+C\n c\n-d\n e\n@@ -20,2 +21,3 @@\n x\n+y\n z\n";
        let ch = changes_of_patch(patch);
        assert_eq!(ch.len(), 3);
        assert_eq!((ch[0].start, ch[0].len, ch[0].kind), (1, 2, ChangeKind::Modified));
        assert_eq!(ch[0].old, vec!["b".to_string()]);
        assert_eq!((ch[1].start, ch[1].len, ch[1].kind), (4, 0, ChangeKind::Deleted));
        assert_eq!((ch[2].start, ch[2].len, ch[2].kind), (21, 1, ChangeKind::Added));
    }
}

impl Focusable for FileEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FileEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let conflict = self.save_state == SaveState::Conflict;
        let deleted = self.disk.as_ref().is_some_and(|d| d.missing);
        let blame_w = self.blame.as_ref().map(|_| crate::blame::WIDTH).unwrap_or(0.);
        let note: Option<SharedString> = self.readonly_reason.as_deref().map(|r| {
            match r {
                "binary" => "A binary file: shown read-only.",
                "lfs" => "A Git LFS pointer: shown read-only.",
                "encoding" => "Not UTF-8: shown read-only.",
                "large" => "Over 2 MB: shown read-only.",
                "endings" => "This file mixes CRLF and LF line endings: shown read-only, so saving cannot change lines nobody touched.",
                "dependency" => "A dependency: read-only.",
                other => other,
            }
            .into()
        });
        let note = note.or_else(|| self.missing.then(|| SharedString::from("Deleted on disk. What is shown is what it held.")));
        div()
            .id("file-editor")
            .key_context({
                let mut kc = KeyContext::default();
                kc.add("FileEditor");
                if self.save_state == SaveState::ReadOnly {
                    kc.add("read_only");
                }
                kc
            })
            .size_full()
            .flex()
            .flex_col()
            .bg(c.bg)
            .on_action(cx.listener(|this, _: &SaveNow, _, cx| {
                if this.save_state == SaveState::Unsaved {
                    this.save(cx)
                } else {
                    cx.propagate()
                }
            }))
            .on_action(cx.listener(|this, _: &NextChange, window, cx| this.step_change(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, window, cx| this.step_change(-1, window, cx)))
            .on_action(cx.listener(|this, _: &GoToLine, window, cx| this.open_goto(window, cx)))
            .on_action(cx.listener(|this, _: &DuplicateLine, window, cx| this.edit_key(editor_keys::duplicate, window, cx)))
            .on_action(cx.listener(|this, _: &DeleteLine, window, cx| this.edit_key(editor_keys::delete_lines, window, cx)))
            .on_action(cx.listener(|this, _: &MoveLineUp, window, cx| this.edit_key(|t, s| editor_keys::move_lines(t, s, true), window, cx)))
            .on_action(cx.listener(|this, _: &MoveLineDown, window, cx| this.edit_key(|t, s| editor_keys::move_lines(t, s, false), window, cx)))
            .on_action(cx.listener(|this, _: &ToggleComment, window, cx| this.toggle_comment(window, cx)))
            .on_action(cx.listener(|this, _: &SelectNextOccurrence, window, cx| this.select_occurrence(false, window, cx)))
            .on_action(cx.listener(|this, _: &SelectAllOccurrences, window, cx| this.select_occurrence(true, window, cx)))
            .on_action(cx.listener(|this, _: &UnselectOccurrence, window, cx| this.unselect_occurrence(window, cx)))
            .on_action(cx.listener(|this, _: &gpui_component::input::Search, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &CloseCard, window, cx| {
                if this.find.is_some() {
                    this.close_find(false, window, cx);
                } else if this.card.take().is_some() || this.goto.take().is_some() {
                    this.goto_sub = None;
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .when(conflict, |d| {
                d.child(
                    h_flex()
                        .flex_none()
                        .h(u(40.))
                        .px(u(12.))
                        .gap(u(8.))
                        .bg(crate::graph_util::with_alpha(w.warning, 0.12))
                        .border_b_1()
                        .border_color(c.border)
                        .text_size(u(13.))
                        .child(icon("triangle-alert").size(u(14.)).text_color(w.warning))
                        .child(div().flex_1().child(if deleted { "Deleted on disk while you were editing it." } else { "Changed on disk while you were editing it." }))
                        .when(!deleted, |d| d.child(Button::new("compare-disk").label("Compare…").small().on_click(cx.listener(|this, _, window, cx| this.compare_disk(window, cx)))))
                        .child(Button::new("keep-mine").label("Keep mine").small().on_click(cx.listener(|this, _, _, cx| this.keep_mine(cx))))
                        .child(Button::new("take-theirs").label("Take theirs").small().on_click(cx.listener(|this, _, window, cx| this.take_theirs(window, cx)))),
                )
            })
            .children(self.find.clone().map(|f| div().font_family({ let app: &App = cx; gpui_component::ActiveTheme::theme(app).font_family.clone() }).child(f)))
            .when_some(note, |d, n| d.child(div().flex_none().px(u(12.)).py(u(6.)).border_b_1().border_color(c.border).bg(w.recessed).text_size(u(12.5)).text_color(c.muted).child(n)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .left(px(blame_w))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_gutter_click))
                            .capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, _, _| {
                                if ev.modifiers.platform || ev.modifiers.control {
                                    this.cmd_press = Some((ev.position, std::time::Instant::now()));
                                }
                            }))
                            .child(Editor::new(&self.state).readonly(self.save_state == SaveState::ReadOnly).appearance(false).font_family(code_font(cx)).text_size(code_size(cx)).size_full()),
                    )
                    .children(self.blame.clone().map(|b| div().absolute().top_0().bottom_0().left_0().w(px(blame_w)).child(b)))
                    .when_some(self.card.filter(|&i| i < self.changes.len()), |d, i| {
                        let ch = &self.changes[i];
                        let st = self.state.read(cx);
                        let lines = st.text().lines_len().max(1);
                        // As wide as the text area allows, so old lines rarely need scrolling.
                        let room = st.input_bounds().size.width - st.line_number_width() - px(36.);
                        let width = room.min(px(1200.)).max(px(360.));
                        let (first, last, between) = match ch.kind {
                            ChangeKind::Deleted if ch.start >= lines => (lines - 1, lines - 1, false),
                            ChangeKind::Deleted => (ch.start, ch.start, true),
                            _ => (ch.start.min(lines - 1), (ch.start + ch.len.max(1) - 1).min(lines - 1), false),
                        };
                        let card = self.render_card(i, width, cx);
                        d.child(crate::row_pinned::row_pinned(self.state.clone(), first, last, between, card))
                    })
                    .when_some(self.usages.clone(), |d, popup| {
                        let st = self.state.read(cx);
                        let pressed = self.usages_at.and_then(|p| st.hit_test(p)).and_then(|h| match h.area {
                            InputHitArea::Text { offset, .. } => Some(offset),
                            _ => None,
                        });
                        let at = pressed.unwrap_or_else(|| st.cursor()).min(st.text().len());
                        let row = st.text().offset_to_position(at).line as usize;
                        d.child(crate::row_pinned::row_pinned(self.state.clone(), row, row, false, popup).at(at))
                    })
                    .when_some(self.goto.clone(), |d, input| {
                        d.child(
                            div().absolute().top(u(10.)).right(u(24.)).w(u(220.)).p(u(6.)).rounded(px(6.)).bg(c.popover).border_1().border_color(c.border).shadow_lg().child(
                                h_flex().gap(u(6.)).text_size(u(13.)).child(div().text_color(c.muted).child("Line")).child(gpui_component::input::Input::new(&input).small()),
                            ),
                        )
                    }),
            )
    }
}
