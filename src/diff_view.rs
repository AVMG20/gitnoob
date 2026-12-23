//! The diff viewer: unified or side by side, syntax highlighted, word-level changes, hunk and
//! line staging / unstaging / discarding, a pinned hunk header, find (⌘F), ⌥↓/⌥↑ between
//! hunks, read-only text selection (drag, double-click a word, triple-click a line, ⇧-click to
//! extend, ⌘C copies). Virtualized (uniform rows). OWNER: work agent.
//!
//! Reusable: `DiffView::given(diff, path, window, cx)` shows any `gitnoob_core::diff::FileDiff`
//! read-only (no staging buttons), e.g. a pull request's file.
use crate::diff_find::{FindBar, FindEvent, FindOptions};
use crate::diff_model::{Doc, Kind, Row, merge};
use crate::diff_style::{code_font, code_row, code_size, work};
use crate::project::{Project, ProjectEvent};
use crate::theme::{u, ui};
use gitnoob_core::diff::Side;
use gitnoob_core::work::{HunkAction, Lines};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::{ScrollableElement as _, ScrollbarAxis};
use gpui_component::{ActiveTheme as _, h_flex};
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

/// Side by side or unified, remembered for the session (new diffs open the way the last was left).
static SPLIT: AtomicBool = AtomicBool::new(false);

/// Debug hook (screenshots): new diffs open side by side.
pub fn set_split_default(split: bool) {
    SPLIT.store(split, Ordering::Relaxed);
}

actions!(diff_view, [NextHunk, PreviousHunk, FindInDiff, ToggleSplit, CloseFind]);

fn bind_keys(cx: &mut App) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cx.bind_keys([
            KeyBinding::new("alt-down", NextHunk, Some("DiffView")),
            KeyBinding::new("alt-up", PreviousHunk, Some("DiffView")),
            KeyBinding::new("cmd-f", FindInDiff, Some("DiffView")),
            KeyBinding::new("escape", CloseFind, Some("DiffView")),
            KeyBinding::new("cmd-c", gpui_component::input::Copy, Some("DiffView")),
        ]);
    });
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiffSource {
    Work { path: String, staged: bool },
    Commit { oid: String, path: String },
}

impl DiffSource {
    pub fn path(&self) -> &str {
        match self {
            DiffSource::Work { path, .. } | DiffSource::Commit { path, .. } => path,
        }
    }
}

/// A spot in the text: row in `rows`, side (0 unified or left, 1 right), byte in that line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Caret {
    row: usize,
    side: u8,
    ix: usize,
}

pub enum DiffViewEvent {
    /// A load finished: +/− counts and whether there is anything to show.
    Loaded { empty: bool },
}

pub struct DiffView {
    project: Option<Entity<Project>>,
    pub source: DiffSource,
    focus: FocusHandle,
    doc: Option<Doc>,
    rows: Vec<Row>,
    split: bool,
    loading: bool,
    error: Option<SharedString>,
    scroll: UniformListScrollHandle,
    /// Picked lines (hunk, line).
    picks: BTreeSet<(usize, usize)>,
    /// Whether the unified gutter shows the old / the new line numbers.
    columns: (bool, bool),
    anchor: Option<(usize, usize)>,
    /// A press-and-drag over the gutter: (hunk, picking or unpicking).
    dragging: Option<(usize, bool)>,
    /// Selected text: (anchor, head). Kept to one side in side by side.
    sel: Option<(Caret, Caret)>,
    selecting: bool,
    find: Option<Entity<FindBar>>,
    query: String,
    find_opts: FindOptions,
    debug_find_done: bool,
    hits: Vec<usize>,
    hit: usize,
    top_row: usize,
    /// The diff shown, as a hash of what the core gave and what it was asked for: a refresh that
    /// brings the same one leaves the view (and the text selected in it) alone.
    shown: Option<(DiffSource, u64)>,
    dark: bool,
    /// Scroll to this new-side line once loaded.
    pending_line: Option<u32>,
    load_seq: u64,
    _subs: Vec<Subscription>,
}

impl EventEmitter<DiffViewEvent> for DiffView {}

impl DiffView {
    pub fn new(project: Entity<Project>, source: DiffSource, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let subs = vec![cx.subscribe_in(&project, window, |this, _, ev: &ProjectEvent, _, cx| {
            if let ProjectEvent::Refreshed(r) = ev {
                if r.status && matches!(this.source, DiffSource::Work { .. }) {
                    this.load(cx);
                }
            }
        })];
        let mut this = Self::empty(Some(project), source, cx);
        this._subs = subs;
        this.load(cx);
        let _ = window;
        this
    }

    fn empty(project: Option<Entity<Project>>, source: DiffSource, cx: &mut Context<Self>) -> Self {
        Self {
            project,
            source,
            focus: cx.focus_handle(),
            doc: None,
            rows: Vec::new(),
            split: SPLIT.load(Ordering::Relaxed),
            loading: true,
            error: None,
            scroll: UniformListScrollHandle::new(),
            picks: BTreeSet::new(),
            columns: (true, true),
            anchor: None,
            dragging: None,
            sel: None,
            selecting: false,
            find: None,
            find_opts: FindOptions::default(),
            debug_find_done: false,
            query: String::new(),
            hits: Vec::new(),
            hit: 0,
            top_row: 0,
            shown: None,
            dark: cx.theme().is_dark(),
            pending_line: None,
            load_seq: 0,
            _subs: Vec::new(),
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn is_split(&self) -> bool {
        self.split
    }

    /// A new or deleted file has one side only: side by side would leave half the view empty,
    /// so it shows unified (and the layout toggle hides).
    pub fn can_split(&self) -> bool {
        let Some(d) = &self.doc else { return true };
        let lines = || d.hunks.iter().flat_map(|h| h.lines.iter());
        lines().any(|l| l.old.is_some()) && lines().any(|l| l.new.is_some())
    }

    pub fn set_split(&mut self, split: bool, cx: &mut Context<Self>) {
        self.split = split;
        SPLIT.store(split, Ordering::Relaxed);
        crate::shell_store::update(cx, |s| s.diff_split = split);
        self.rebuild_rows();
        cx.notify();
    }

    pub fn counts(&self) -> Option<(usize, usize)> {
        self.doc.as_ref().map(|d| (d.additions, d.deletions))
    }

    /// Retargets to another side / file (keeps the view, reloads).
    pub fn set_source(&mut self, source: DiffSource, cx: &mut Context<Self>) {
        if self.source != source {
            self.source = source;
            self.picks.clear();
            self.loading = true;
            self.load(cx);
        }
    }

    /// Scrolls to the hunk covering new-side line `line` (once loaded).
    pub fn reveal_line(&mut self, line: u32, cx: &mut Context<Self>) {
        self.pending_line = Some(line);
        self.apply_pending_line(cx);
    }

    fn apply_pending_line(&mut self, cx: &mut Context<Self>) {
        let (Some(line), Some(doc)) = (self.pending_line, self.doc.as_ref()) else { return };
        let target = self.rows.iter().position(|r| match *r {
            Row::Line { hunk, line: li } => doc.hunks[hunk].lines[li].new.is_some_and(|n| n >= line),
            Row::Pair { hunk, right: Some(li), .. } => doc.hunks[hunk].lines[li].new.is_some_and(|n| n >= line),
            _ => false,
        });
        if let Some(t) = target {
            // The first hunk has no header row (it is in the strip): its start is row 0.
            let at = self.rows[..=t].iter().rposition(|r| matches!(r, Row::Hunk(_))).unwrap_or(0);
            self.scroll.scroll_to_item(at, ScrollStrategy::Top);
            self.pending_line = None;
            cx.notify();
        }
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        self.load_seq += 1;
        let seq = self.load_seq;
        let source = self.source.clone();
        let shown = self.shown.as_ref().filter(|(s, _)| *s == source).map(|(_, h)| *h);
        let task = project.read(cx).call(cx, move |s| {
            use std::hash::{Hash, Hasher};
            let diff = match &source {
                DiffSource::Work { path, staged } => gitnoob_core::diff::working_file_diff(s, path, if *staged { Side::Staged } else { Side::Unstaged }),
                DiffSource::Commit { oid, path } => gitnoob_core::diff::commit_file_diff(s, oid, path),
            }?;
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            diff.hash(&mut hasher);
            let hash = hasher.finish();
            // Pairing up the changed words of a few thousand lines is not for the UI thread.
            let doc = (shown != Some(hash)).then(|| Doc::new(&diff, source.path()));
            Ok((source, hash, doc))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.load_seq != seq {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((_, _, None)) => {
                        this.error = None;
                        let empty = this.doc.as_ref().is_none_or(|d| d.is_empty() && !d.binary);
                        cx.emit(DiffViewEvent::Loaded { empty });
                        cx.notify();
                    }
                    Ok((source, hash, Some(doc))) => {
                        this.error = None;
                        this.shown = Some((source, hash));
                        this.set_doc(doc, cx);
                    }
                    Err(e) => {
                        this.error = Some(e.into());
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_doc(&mut self, doc: Doc, cx: &mut Context<Self>) {
        let empty = doc.is_empty() && !doc.binary;
        // Picks only survive a reload that kept the same hunks.
        let same = self.doc.as_ref().is_some_and(|old| old.hunks.len() == doc.hunks.len() && old.hunks.iter().zip(&doc.hunks).all(|(x, y)| x.header == y.header));
        if !same {
            self.picks.clear();
        }
        self.doc = Some(doc);
        self.loading = false;
        self.rebuild_rows();
        if !self.query.is_empty() {
            self.recompute_hits(false, cx);
        }
        self.apply_pending_line(cx);
        cx.emit(DiffViewEvent::Loaded { empty });
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        self.sel = None;
        self.rows = match &self.doc {
            Some(d) if self.split && self.can_split() => d.split_rows(),
            Some(d) => d.unified_rows(),
            None => Vec::new(),
        };
        // The first hunk's header lives in the strip above the rows (see `strip_hunk`), so the
        // list starts with its first line instead of showing the header twice.
        if matches!(self.rows.first(), Some(Row::Hunk(0))) {
            self.rows.remove(0);
        }
    }

    /// The hunk whose header the strip above the rows shows: the hunk of the top visible row;
    /// while the next hunk's own header row is at the top, still the one before it.
    fn strip_hunk(&self, top: usize) -> Option<usize> {
        match self.rows.get(top)? {
            Row::Hunk(h) => Some(h.saturating_sub(1)),
            r => Some(r.hunk()),
        }
    }

    fn side(&self) -> Option<bool> {
        match &self.source {
            DiffSource::Work { staged, .. } => Some(*staged),
            _ => None,
        }
    }

    // --- staging ----------------------------------------------------------------------------

    fn apply(&mut self, hunk: usize, action: HunkAction, cx: &mut Context<Self>) {
        let (Some(project), Some(doc)) = (self.project.clone(), self.doc.as_ref()) else { return };
        let picked: Vec<usize> = self.picks.iter().filter(|(h, _)| *h == hunk).map(|(_, l)| *l).collect();
        let lines = if picked.is_empty() {
            None
        } else {
            let mut l = Lines::default();
            for li in picked {
                let line = &doc.hunks[hunk].lines[li];
                match line.kind {
                    Kind::Added => l.added.extend(line.new),
                    Kind::Removed => l.removed.extend(line.old),
                    _ => {}
                }
            }
            Some(l)
        };
        // The hunk is named by its place in the diff on screen; its header says which one was meant
        // when the file changed since.
        let seen = doc.hunks[hunk].header.clone();
        let path = self.source.path().to_string();
        let label = match action {
            HunkAction::Stage => "Staging…",
            HunkAction::Unstage => "Unstaging…",
            HunkAction::Discard => "Discarding…",
        };
        self.picks.retain(|(h, _)| *h != hunk);
        project.update(cx, |p, cx| p.op_index(label, move |s| gitnoob_core::work::apply_hunk_seen(s, &path, hunk, &seen, action, lines), |_, _, _| {}, cx));
        cx.notify();
    }

    fn pick_press(&mut self, hunk: usize, line: usize, shift: bool, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.as_ref() else { return };
        if self.side().is_none() || !matches!(doc.hunks[hunk].lines[line].kind, Kind::Added | Kind::Removed) {
            return;
        }
        if shift {
            if let Some((ah, al)) = self.anchor.filter(|(ah, _)| *ah == hunk) {
                let _ = ah;
                let (lo, hi) = (al.min(line), al.max(line));
                for li in lo..=hi {
                    if matches!(doc.hunks[hunk].lines[li].kind, Kind::Added | Kind::Removed) {
                        self.picks.insert((hunk, li));
                    }
                }
                cx.notify();
                return;
            }
        }
        let on = !self.picks.contains(&(hunk, line));
        if on {
            self.picks.insert((hunk, line));
        } else {
            self.picks.remove(&(hunk, line));
        }
        self.anchor = Some((hunk, line));
        self.dragging = Some((hunk, on));
        cx.notify();
    }

    fn pick_drag(&mut self, hunk: usize, line: usize, cx: &mut Context<Self>) {
        let Some((h, on)) = self.dragging else { return };
        if h != hunk {
            return;
        }
        let Some(doc) = self.doc.as_ref() else { return };
        if !matches!(doc.hunks[hunk].lines[line].kind, Kind::Added | Kind::Removed) {
            return;
        }
        let changed = if on { self.picks.insert((hunk, line)) } else { self.picks.remove(&(hunk, line)) };
        if changed {
            cx.notify();
        }
    }

    // --- text selection --------------------------------------------------------------------

    /// The line shown at (row, side), if any.
    fn line_at(&self, row: usize, side: u8) -> Option<&crate::diff_model::Line> {
        let doc = self.doc.as_ref()?;
        let li = match *self.rows.get(row)? {
            Row::Hunk(_) => return None,
            Row::Line { line, .. } => Some(line),
            Row::Pair { left, right, .. } => if side == 0 { left } else { right },
        }?;
        doc.hunks[self.rows[row].hunk()].lines.get(li)
    }

    /// The selection sorted (start, end), or `None` when nothing is selected.
    fn sel_range(&self) -> Option<(Caret, Caret)> {
        let (a, h) = self.sel?;
        let (s, e) = if (a.row, a.ix) <= (h.row, h.ix) { (a, h) } else { (h, a) };
        (s != e).then_some((s, e))
    }

    /// The selected bytes of the line at (row, side), for painting.
    fn sel_in(&self, row: usize, side: u8, len: usize) -> Option<Range<usize>> {
        let (s, e) = self.sel_range()?;
        if s.side != side || row < s.row || row > e.row {
            return None;
        }
        let from = if row == s.row { s.ix.min(len) } else { 0 };
        // A fully selected empty line still shows a sliver (its text is painted as " ").
        let to = if row == e.row { e.ix.min(len) } else { len.max(1) };
        (from < to).then_some(from..to)
    }

    fn selected_text(&self) -> Option<String> {
        let (s, e) = self.sel_range()?;
        let mut out: Vec<&str> = Vec::new();
        for row in s.row..=e.row {
            let Some(l) = self.line_at(row, s.side) else { continue };
            let t = l.text.as_str();
            let from = if row == s.row { s.ix.min(t.len()) } else { 0 };
            let to = if row == e.row { e.ix.min(t.len()) } else { t.len() };
            out.push(t.get(from..to.max(from)).unwrap_or(""));
        }
        Some(out.join("\n"))
    }

    fn caret_at(&self, row: usize, side: u8, layout: &TextLayout, pos: Point<Pixels>) -> Caret {
        let len = self.line_at(row, side).map_or(0, |l| l.text.len());
        let ix = layout.index_for_position(pos).unwrap_or_else(|i| i).min(len);
        Caret { row, side, ix }
    }

    fn sel_press(&mut self, row: usize, side: u8, layout: &TextLayout, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let at = self.caret_at(row, side, layout, ev.position);
        let text = self.line_at(row, side).map(|l| l.text.clone()).unwrap_or_default();
        self.sel = match ev.click_count {
            2 => {
                let (s, e) = word_around(&text, at.ix);
                Some((Caret { ix: s, ..at }, Caret { ix: e, ..at }))
            }
            n if n >= 3 => Some((Caret { ix: 0, ..at }, Caret { ix: text.len(), ..at })),
            _ => match self.sel {
                Some((anchor, _)) if ev.modifiers.shift && anchor.side == side => Some((anchor, at)),
                _ => Some((at, at)),
            },
        };
        self.selecting = ev.click_count < 2;
        cx.notify();
    }

    fn sel_drag(&mut self, row: usize, side: u8, layout: &TextLayout, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((anchor, head)) = self.sel else { return };
        if !self.selecting || anchor.side != side {
            return;
        }
        let at = self.caret_at(row, side, layout, pos);
        if at != head {
            self.sel = Some((anchor, at));
            cx.notify();
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
        } else {
            cx.propagate();
        }
    }

    /// Mouse handlers that select text in the line at (row, side); `layout` is its painted text.
    fn selectable(&self, el: Div, row: usize, side: u8, layout: TextLayout, cx: &mut Context<Self>) -> Div {
        let l2 = layout.clone();
        el.cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, window, cx| this.sel_press(row, side, &layout, ev, window, cx)))
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    this.sel_drag(row, side, &l2, ev.position, cx);
                }
            }))
    }

    // --- navigation & find -----------------------------------------------------------------

    fn step_hunk(&mut self, by: isize, cx: &mut Context<Self>) {
        let heads: Vec<usize> = self.rows.iter().enumerate().filter(|(i, r)| *i == 0 || matches!(r, Row::Hunk(_))).map(|(i, _)| i).collect();
        if heads.is_empty() {
            return;
        }
        let cur = self.top_row;
        let target = if by > 0 { heads.iter().find(|&&h| h > cur).or(heads.last()) } else { heads.iter().rev().find(|&&h| h < cur).or(heads.first()) };
        if let Some(&t) = target {
            self.scroll.scroll_to_item(t, ScrollStrategy::Top);
            self.top_row = t;
            cx.notify();
        }
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let bar = cx.new(|cx| FindBar::new("Find in diff", window, cx).with_toggles());
            let sub = cx.subscribe_in(&bar, window, |this, bar, ev: &FindEvent, window, cx| match ev {
                FindEvent::Query(q) => {
                    this.query = q.clone();
                    this.find_opts = bar.read(cx).options();
                    this.recompute_hits(true, cx);
                }
                FindEvent::Next => this.step_hit(1, cx),
                FindEvent::Previous => this.step_hit(-1, cx),
                FindEvent::Close => this.close_find(window, cx),
            });
            self._subs.push(sub);
            self.find = Some(bar);
        }
        if let Some(bar) = self.find.clone() {
            FindBar::focus_query(&bar, window, cx);
        }
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.query.clear();
            self.hits.clear();
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn row_texts(&self, row: &Row) -> Vec<&str> {
        let Some(doc) = self.doc.as_ref() else { return Vec::new() };
        match *row {
            Row::Hunk(_) => Vec::new(),
            Row::Line { hunk, line } => vec![doc.hunks[hunk].lines[line].text.as_str()],
            Row::Pair { hunk, left, right } => left.into_iter().chain(right.filter(|r| Some(*r) != left)).map(|l| doc.hunks[hunk].lines[l].text.as_str()).collect(),
        }
    }

    fn recompute_hits(&mut self, jump: bool, cx: &mut Context<Self>) {
        let (q, opts) = (self.query.clone(), self.find_opts);
        self.hits = if q.is_empty() { Vec::new() } else { (0..self.rows.len()).filter(|&i| self.row_texts(&self.rows[i]).iter().any(|t| !crate::diff_find::matches(t, &q, opts).is_empty())).collect() };
        if self.hit >= self.hits.len() {
            self.hit = 0;
        }
        if jump {
            if let Some(&r) = self.hits.first() {
                self.hit = 0;
                self.scroll.scroll_to_item(r, ScrollStrategy::Center);
            }
        }
        let count = (!q.is_empty()).then_some((self.hit, self.hits.len()));
        if let Some(bar) = &self.find {
            bar.update(cx, |b, cx| b.set_count(count, cx));
        }
        cx.notify();
    }

    fn step_hit(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.hits.is_empty() {
            return;
        }
        self.hit = (self.hit as isize + by).rem_euclid(self.hits.len() as isize) as usize;
        self.scroll.scroll_to_item(self.hits[self.hit], ScrollStrategy::Center);
        let count = Some((self.hit, self.hits.len()));
        if let Some(bar) = &self.find {
            bar.update(cx, |b, cx| b.set_count(count, cx));
        }
        cx.notify();
    }

    // --- rendering --------------------------------------------------------------------------

    /// Digits of the largest line number shown, and whether any line has an old / a new number
    /// (a new file has no old numbers, a deleted one no new ones: that column goes).
    fn digits(&self) -> (usize, bool, bool) {
        let lines = || self.doc.iter().flat_map(|d| d.hunks.iter()).flat_map(|h| h.lines.iter());
        let max = lines().map(|l| l.old.unwrap_or(0).max(l.new.unwrap_or(0))).max().unwrap_or(0);
        (max.to_string().len().max(2), lines().any(|l| l.old.is_some()), lines().any(|l| l.new.is_some()))
    }

    fn text_el(&mut self, hunk: usize, line: usize, row_ix: usize, side: u8, cx: &mut Context<Self>) -> StyledText {
        let theme = cx.theme().highlight_theme.clone();
        let w = work(cx);
        let (q, opts) = (self.query.clone(), self.find_opts);
        let current = self.hits.get(self.hit) == Some(&row_ix);
        let sel_bg = cx.theme().selection;
        let len = self.doc.as_ref().unwrap().hunks[hunk].lines[line].text.len();
        let sel: Vec<(Range<usize>, HighlightStyle)> = self.sel_in(row_ix, side, len).map(|r| (r, HighlightStyle { background_color: Some(sel_bg), ..Default::default() })).into_iter().collect();
        let doc = self.doc.as_mut().unwrap();
        let syntax = doc.styles(hunk, line, &theme);
        let l = &doc.hunks[hunk].lines[line];
        let text = if l.text.is_empty() { " ".to_string() } else { l.text.clone() };
        let word_bg = match l.kind {
            Kind::Added => Some(w.added_word),
            Kind::Removed => Some(w.removed_word),
            _ => None,
        };
        let words: Vec<(Range<usize>, HighlightStyle)> = match word_bg {
            Some(bg) => l.words.iter().filter(|r| r.end <= text.len()).map(|r| (r.clone(), HighlightStyle { background_color: Some(bg), ..Default::default() })).collect(),
            None => Vec::new(),
        };
        // Find matches go on top of the word highlights, so a match inside a changed word shows.
        let finds: Vec<(Range<usize>, HighlightStyle)> = if q.is_empty() {
            Vec::new()
        } else {
            let bg = if current { w.find_current } else { w.find_bg };
            crate::diff_find::matches(&text, &q, opts).into_iter().map(|r| (r, HighlightStyle { background_color: Some(bg), ..Default::default() })).collect()
        };
        // gpui combines overlapping backgrounds in no fixed order: cut the matches out of the word
        // highlights so the match colour always shows.
        let words = if finds.is_empty() { words } else { cut_out(words, &finds) };
        // The selection goes over both, the same way.
        let (words, finds) = if sel.is_empty() { (words, finds) } else { (cut_out(words, &sel), cut_out(finds, &sel)) };
        let styles = if l.kind == Kind::Remark {
            merge(vec![(0..text.len(), HighlightStyle { color: Some(ui(cx).muted), font_style: Some(FontStyle::Italic), ..Default::default() })], sel)
        } else {
            merge(merge(merge(syntax, words), finds), sel)
        };
        StyledText::new(text).with_highlights(styles)
    }

    fn gutter_num(&self, n: Option<u32>, width: Pixels, cx: &App) -> Div {
        let w = work(cx);
        div().w(width).flex_none().text_right().pr(px(6.)).text_color(w.gutter_text).child(n.map(|n| n.to_string()).unwrap_or_default())
    }

    fn render_rows(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.doc.is_none() {
            return Vec::new();
        }
        if range.start != self.top_row {
            let old_hunk = self.strip_hunk(self.top_row);
            self.top_row = range.start;
            if self.strip_hunk(range.start) != old_hunk {
                cx.defer_in(window, |_, _, cx| cx.notify());
            }
        }
        let row_h = code_row(cx);
        let (digits, has_old, has_new) = self.digits();
        let char_w = f32::from(code_size(cx)) * 0.62;
        let num_w = px(char_w * digits as f32 + 12.);
        self.columns = (has_old, has_new);
        let mut out = Vec::with_capacity(range.len());
        for ix in range {
            let row = self.rows[ix];
            let el = match row {
                Row::Hunk(h) => self.render_hunk_header(h, false, cx).into_any_element(),
                Row::Line { hunk, line } => self.render_line(ix, hunk, line, num_w, row_h, cx).into_any_element(),
                Row::Pair { hunk, left, right } => self.render_pair(ix, hunk, left, right, num_w, row_h, cx).into_any_element(),
            };
            out.push(el);
        }
        out
    }

    fn line_bg(kind: Kind, picked: bool, cx: &App) -> Hsla {
        let w = work(cx);
        if picked {
            return w.picked_bg;
        }
        match kind {
            Kind::Added => w.added_bg,
            Kind::Removed => w.removed_bg,
            _ => transparent_black(),
        }
    }

    fn gutter(&self, ix: usize, side: &'static str, hunk: usize, line: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let pickable = self.side().is_some();
        div()
            .id(ElementId::NamedInteger(SharedString::from(side), ix as u64))
            .h_full()
            .flex()
            .flex_none()
            .when(pickable, |d| d.cursor_pointer())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.pick_press(hunk, line, ev.modifiers.shift, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    this.pick_drag(hunk, line, cx);
                }
            }))
    }

    fn render_line(&mut self, ix: usize, hunk: usize, line: usize, num_w: Pixels, row_h: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let w = work(cx);
        let c = ui(cx);
        let l = &self.doc.as_ref().unwrap().hunks[hunk].lines[line];
        let (kind, old, new) = (l.kind, l.old, l.new);
        let picked = self.picks.contains(&(hunk, line));
        let sign = match kind {
            Kind::Added => "+",
            Kind::Removed => "−",
            _ => " ",
        };
        let sign_color = match kind {
            Kind::Added => w.added,
            Kind::Removed => w.removed,
            _ => c.muted,
        };
        let text = self.text_el(hunk, line, ix, 0, cx);
        let layout = text.layout().clone();
        let (has_old, has_new) = self.columns;
        let gutter = self
            .gutter(ix, "g", hunk, line, cx)
            .when(picked, |d| d.bg(w.picked_bg))
            .border_r_1()
            .border_color(c.border.opacity(0.6))
            .when(has_old, |d| d.child(self.gutter_num(old, num_w, cx)))
            .when(has_new, |d| d.child(self.gutter_num(new, num_w, cx)))
            .child(div().w(px(12.)).flex_none().text_color(sign_color).child(sign));
        h_flex()
            .h(row_h)
            .w_full()
            .bg(Self::line_bg(kind, false, cx))
            .child(gutter)
            .child(self.selectable(div().flex_1().h_full().flex().items_center().pl(px(8.)).pr(px(24.)).whitespace_nowrap().bg(if picked { w.picked_bg } else { transparent_black() }), ix, 0, layout, cx).child(text))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pair(&mut self, ix: usize, hunk: usize, left: Option<usize>, right: Option<usize>, num_w: Pixels, row_h: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let half = |li: Option<usize>, side: &'static str, this: &mut Self, cx: &mut Context<Self>| -> AnyElement {
            let Some(li) = li else {
                return div().flex_1().min_w_0().h_full().bg(c.title_bar.opacity(0.4)).into_any_element();
            };
            let l = &this.doc.as_ref().unwrap().hunks[hunk].lines[li];
            let (kind, num) = (l.kind, if side == "l" { l.old } else { l.new });
            let picked = this.picks.contains(&(hunk, li));
            let s = if side == "l" { 0 } else { 1 };
            let text = this.text_el(hunk, li, ix, s, cx);
            let layout = text.layout().clone();
            let gutter = this.gutter(ix, side, hunk, li, cx).when(picked, |d| d.bg(w.picked_bg)).border_r_1().border_color(c.border.opacity(0.6)).child(this.gutter_num(num, num_w, cx));
            h_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .bg(Self::line_bg(kind, picked, cx))
                .child(gutter)
                .child(this.selectable(div().flex_1().min_w_0().h_full().flex().items_center().pl(px(8.)).whitespace_nowrap(), ix, s, layout, cx).child(text))
                .into_any_element()
        };
        let l = half(left, "l", self, cx);
        let r = half(right, "r", self, cx);
        h_flex().h(row_h).w_full().child(l).child(div().w(px(1.)).h_full().bg(c.border)).child(r)
    }

    fn render_hunk_header(&self, h: usize, pinned: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        let Some(doc) = self.doc.as_ref() else { return div().into_any_element() };
        let header = doc.hunks[h].header.clone();
        let picked = self.picks.iter().filter(|(hh, _)| *hh == h).count();
        let side = self.side();
        let lines_label = |verb: &str| if picked == 0 { format!("{verb} hunk") } else { format!("{verb} {picked} line{}", if picked == 1 { "" } else { "s" }) };
        let id = if pinned { ElementId::NamedInteger("pin".into(), h as u64) } else { ElementId::NamedInteger("hunk".into(), h as u64) };
        // Same height as a code row: the list is uniform.
        let row_h = code_row(cx);
        let link = |id: (&'static str, usize), label: String, color: Hsla, hover_bg: Hsla| {
            div()
                .id(id)
                .h(row_h - px(2.))
                .px(u(7.))
                .flex()
                .items_center()
                .rounded(px(3.))
                .font_family(cx.theme().font_family.clone())
                .text_size(u(12.))
                .text_color(color)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .child(label)
        };
        h_flex()
            .id(id)
            .group("hunk")
            .relative()
            .h(row_h)
            .w_full()
            .px(u(10.))
            .gap(u(4.))
            .bg(c.title_bar)
            .border_y_1()
            .border_color(c.border)
            .child(div().flex_1().min_w_0().truncate().text_color(c.muted).child(header))
            .when_some(side, |d, staged| {
                let show = picked > 0;
                // Over the header's right end (not beside it), so the header keeps the full width
                // while the actions are hidden.
                d.child(
                    h_flex()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(u(10.))
                        .pl(u(8.))
                        .bg(c.title_bar)
                        .gap(u(2.))
                        .when(!show, |d| d.invisible().group_hover("hunk", |s| s.visible()))
                        .when(picked > 0, |d| {
                            d.child(link(("clear", h), "Clear".into(), c.muted, c.hover).on_click(cx.listener(move |this, _, _, cx| {
                                this.picks.retain(|(hh, _)| *hh != h);
                                cx.notify();
                            })))
                        })
                        .when(!staged, |d| d.child(link(("discard", h), lines_label("Discard"), w.removed, c.hover).on_click(cx.listener(move |this, _, window, cx| this.confirm_discard(h, window, cx)))))
                        .child(
                            link(("stage", h), lines_label(if staged { "Unstage" } else { "Stage" }), c.accent, c.hover)
                                .on_click(cx.listener(move |this, _, _, cx| this.apply(h, if staged { HunkAction::Unstage } else { HunkAction::Stage }, cx))),
                        ),
                )
            })
            .into_any_element()
    }

    fn confirm_discard(&mut self, h: usize, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.picks.iter().filter(|(hh, _)| *hh == h).count();
        let what = if picked == 0 { "this hunk".to_string() } else { format!("{picked} line{}", if picked == 1 { "" } else { "s" }) };
        let answer = window.prompt(PromptLevel::Warning, &format!("Discard {what}?"), Some("The change goes back to what is staged or committed. Undo can bring it back."), &["Discard", "Cancel"], cx);
        cx.spawn(async move |this, cx| {
            if answer.await.ok() == Some(0) {
                this.update(cx, |this, cx| this.apply(h, HunkAction::Discard, cx)).ok();
            }
        })
        .detach();
    }

    fn render_empty(&self, cx: &App) -> AnyElement {
        let c = ui(cx);
        let msg: SharedString = if let Some(e) = &self.error {
            e.clone()
        } else if let Some(doc) = &self.doc {
            if doc.binary {
                "Binary file — no text diff to show.".into()
            } else if let Some(from) = &doc.from {
                format!("Moved from {from} — the contents are unchanged.").into()
            } else {
                "No changes in this file.".into()
            }
        } else {
            "".into()
        };
        div().p(u(24.)).text_size(u(13.5)).text_color(if self.error.is_some() { c.danger } else { c.muted }).child(msg).into_any_element()
    }
}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The word (letters, digits, `_`) around byte `ix`, or the single character there.
fn word_around(text: &str, ix: usize) -> (usize, usize) {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let ix = ix.min(text.len());
    let ix = (0..=ix).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
    let Some(c) = text[ix..].chars().next() else { return (ix, ix) };
    if !is_word(c) {
        return (ix, ix + c.len_utf8());
    }
    let start = text[..ix].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(ix, |(i, _)| i);
    let end = text[ix..].char_indices().find(|(_, c)| !is_word(*c)).map_or(text.len(), |(i, _)| ix + i);
    (start, end)
}

/// `spans` minus the byte ranges in `holes` (both sorted).
fn cut_out(spans: Vec<(Range<usize>, HighlightStyle)>, holes: &[(Range<usize>, HighlightStyle)]) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::new();
    for (r, st) in spans {
        let mut start = r.start;
        for (h, _) in holes.iter().filter(|(h, _)| h.start < r.end && h.end > r.start) {
            if h.start > start {
                out.push((start..h.start, st));
            }
            start = start.max(h.end);
        }
        if start < r.end {
            out.push((start..r.end, st));
        }
    }
    out
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let w = work(cx);
        // `GITNOOB_FIND=<query>` (debug): open the find bar with it once the diff is in.
        if cfg!(debug_assertions) && self.doc.is_some() && !self.debug_find_done {
            self.debug_find_done = true;
            if let Ok(q) = std::env::var("GITNOOB_FIND") {
                cx.defer_in(window, move |this, window, cx| {
                    this.open_find(window, cx);
                    if let Some(bar) = this.find.clone() {
                        bar.update(cx, |b, cx| b.set_query(&q, window, cx));
                    }
                });
            }
        }
        if cx.theme().is_dark() != self.dark {
            self.dark = cx.theme().is_dark();
            if let Some(d) = self.doc.as_mut() {
                d.clear_styles();
            }
        }
        let has_rows = !self.rows.is_empty();
        let longest = self.doc.as_ref().and_then(|d| d.longest(&self.rows));
        let truncated = self.doc.as_ref().map(|d| d.truncated).unwrap_or(0);
        let pinned = self.strip_hunk(self.top_row).or_else(|| (!self.rows.is_empty()).then_some(0));
        let body: AnyElement = if has_rows {
            let list = uniform_list("diff-rows", self.rows.len(), cx.processor(|this, range, window, cx| this.render_rows(range, window, cx)))
                .track_scroll(&self.scroll)
                .size_full()
                .when(!self.split, |l| l.with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained).with_width_from_item(longest));
            // The current hunk's header sits in a strip above the rows rather than over them, so
            // it never hides a line; the rows scroll both ways under it.
            div()
                .size_full()
                .flex()
                .flex_col()
                .when_some(pinned, |d, h| d.child(div().flex_none().child(self.render_hunk_header(h, true, cx))))
                .child(
                    div()
                        .id("diff-rows-wrap")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(list)
                        .scrollbar(&self.scroll, if self.split { ScrollbarAxis::Vertical } else { ScrollbarAxis::Both }),
                )
                .into_any_element()
        } else if self.loading && self.doc.is_none() {
            div().into_any_element()
        } else {
            self.render_empty(cx)
        };
        div()
            .id("diff-view")
            .key_context("DiffView")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(c.bg)
            .font_family(code_font(cx))
            .text_size(code_size(cx))
            .text_color(c.text)
            .when(self.loading && self.doc.is_some(), |d| d.opacity(0.7))
            .on_action(cx.listener(|this, _: &NextHunk, _, cx| this.step_hunk(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousHunk, _, cx| this.step_hunk(-1, cx)))
            .on_action(cx.listener(|this, _: &FindInDiff, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &CloseFind, window, cx| {
                if this.find.is_some() {
                    this.close_find(window, cx)
                } else if this.sel_range().is_some() {
                    this.sel = None;
                    cx.notify();
                } else {
                    cx.propagate()
                }
            }))
            .on_action(cx.listener(|this, _: &gpui_component::input::Copy, _, cx| this.copy(cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| {
                this.dragging = None;
                this.selecting = false;
            }))
            .children(self.find.clone().map(|f| div().font_family(cx.theme().font_family.clone()).child(f)))
            .child(div().flex_1().min_h_0().child(body))
            .when(truncated > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px(u(12.))
                        .py(u(8.))
                        .border_t_1()
                        .border_color(c.border)
                        .bg(w.recessed)
                        .font_family(cx.theme().font_family.clone())
                        .text_size(u(12.5))
                        .text_color(c.muted)
                        .child(format!("{truncated} more changed lines are not shown. A file this large is generated rather than written; open it in an editor if you need the rest.")),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::word_around;

    #[test]
    fn double_click_word() {
        let t = "    $this->warn(sprintf('Skipped %s', $code_x));";
        let at = |w: &str| t.find(w).unwrap();
        assert_eq!(word_around(t, at("warn") + 2), (at("warn"), at("warn") + 4));
        assert_eq!(word_around(t, at("code_x")), (at("code_x"), at("code_x") + 6));
        // Punctuation selects itself; the end of the line selects nothing.
        assert_eq!(word_around(t, at("->")), (at("->"), at("->") + 1));
        assert_eq!(word_around(t, t.len()), (t.len(), t.len()));
        assert_eq!(word_around("héllo wörld", 8), (7, 13));
    }
}
