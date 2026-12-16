//! Search window (port of SearchModal / useSearch / speedSearch): Text (inside files, streamed
//! a file at a time, with case / word / regex / changed-only / ignored / dependencies toggles,
//! file masks and a folder scope), Files (fuzzy on the whole path, `:42` opens at a line,
//! folders reveal in the Files tree) and Symbols. A preview of the selected hit on the right.
//! OWNER: shell agent.
use crate::actions::{SearchFiles, SearchSymbols, SearchText};
use crate::assets::Lucide;
use crate::project::Project;
use crate::shell_fuzzy;
use crate::shell_store;
use crate::shell_widgets::{keycap, segmented};
use crate::state;
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gitnoob_core::commands as cmd;
use gitnoob_core::search::{Event, FileHits, SearchDone, SearchOptions};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static REQUEST: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchMode {
    Text,
    Files,
    Symbols,
}

pub enum SearchEvent {
    Dismiss,
}

/// Opens the search window in Text mode scoped to `folder`.
pub fn open_in_folder(folder: String, window: &mut Window, cx: &mut App) {
    window.dispatch_action(Box::new(SearchText), cx);
    window.defer(cx, move |window, cx| {
        if let Some(s) = crate::app::shell(cx)
            && let Some((view, _)) = s.read(cx).search.as_ref()
        {
            let view = view.clone();
            view.update(cx, |v, cx| {
                v.scope = folder.clone();
                v.run(window, cx);
            });
        }
    });
}

#[derive(Clone)]
enum Row {
    File { path: String, count: usize },
    Hit { path: String, line: u64, text: SharedString, ranges: Vec<(u32, u32)> },
    Path { path: String, dir: bool, positions: Vec<usize>, ignored: bool },
    Symbol { name: String, kind: &'static str, path: String, line: u32, positions: Vec<usize> },
}

impl Row {
    fn target(&self) -> Option<(String, Option<u32>, bool)> {
        match self {
            Row::File { path, .. } => Some((path.clone(), None, false)),
            Row::Hit { path, line, .. } => Some((path.clone(), Some(*line as u32), false)),
            Row::Path { path, dir, .. } => Some((path.clone(), None, *dir)),
            Row::Symbol { path, line, .. } => Some((path.clone(), Some(*line), false)),
        }
    }
}

pub struct SearchView {
    project: Entity<Project>,
    mode: SearchMode,
    input: Entity<InputState>,
    mask: Entity<InputState>,
    pub scope: String,
    rows: Vec<Row>,
    selected: usize,
    done: Option<SearchDone>,
    searching: bool,
    request: u64,
    /// The selected hit's file around its line: (path, line, [(number, text, syntax colours)]).
    preview: Option<(String, u64, Vec<PreviewLine>)>,
    preview_task: Option<Task<()>>,
    debounce: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SearchEvent> for SearchView {}

impl SearchView {
    pub fn new(project: Entity<Project>, mode: SearchMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let mask = cx.new(|cx| InputState::new(window, cx).placeholder("*.rs, src/**"));
        let subs = vec![
            cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => this.schedule(window, cx),
                InputEvent::PressEnter { secondary, .. } => this.open_selected(*secondary, window, cx),
                _ => {}
            }),
            cx.subscribe_in(&mask, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::Change = ev {
                    this.schedule(window, cx)
                }
            }),
        ];
        input.update(cx, |i, cx| i.focus(window, cx));
        let mut this = SearchView {
            project,
            mode,
            input,
            mask,
            scope: String::new(),
            rows: Vec::new(),
            selected: 0,
            done: None,
            searching: false,
            request: 0,
            preview: None,
            preview_task: None,
            debounce: None,
            scroll: UniformListScrollHandle::new(),
            _subs: subs,
        };
        this.set_placeholder(window, cx);
        // Warm up the walks a later search may want.
        let st = shell_store::get(cx);
        let (ig, deps) = (st.search_ignored, st.search_deps);
        this.project.read(cx).call(cx, move |s| cmd::search_prepare(s, Some(ig), Some(deps))).detach();
        this.run(window, cx);
        this
    }

    pub fn set_mode(&mut self, mode: SearchMode, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = mode;
        self.rows.clear();
        self.preview = None;
        self.set_placeholder(window, cx);
        self.input.update(cx, |i, cx| i.focus(window, cx));
        self.run(window, cx);
    }

    #[cfg(debug_assertions)]
    pub fn set_query(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        let q = q.to_string();
        self.input.update(cx, |i, cx| i.set_value(q, window, cx));
        self.run(window, cx);
    }

    fn set_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let p = match self.mode {
            SearchMode::Text => "Search inside files…",
            SearchMode::Files => "Find a file by name (add :42 for a line)…",
            SearchMode::Symbols => "Find a class, function or method…",
        };
        self.input.update(cx, |i, cx| i.set_placeholder(p, window, cx));
    }

    fn schedule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let delay = if self.mode == SearchMode::Text { 160 } else { 60 };
        self.debounce = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(delay)).await;
            this.update_in(cx, |this, window, cx| this.run(window, cx)).ok();
        }));
    }

    fn options(&self, cx: &App) -> SearchOptions {
        let st = shell_store::get(cx);
        SearchOptions {
            case: st.search_case,
            word: st.search_word,
            regex: st.search_regex,
            changed_only: st.search_changed,
            glob: self.mask.read(cx).value().to_string(),
            scope: self.scope.clone(),
            ignored: st.search_ignored,
            dependencies: st.search_deps,
        }
    }

    pub fn run(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let q = self.input.read(cx).value().to_string();
        let request = REQUEST.fetch_add(1, Ordering::SeqCst);
        self.request = request;
        self.selected = 0;
        self.done = None;
        let project = self.project.clone();
        match self.mode {
            SearchMode::Text => {
                if q.trim().is_empty() {
                    self.rows.clear();
                    self.searching = false;
                    self.preview = None;
                    cx.notify();
                    return;
                }
                self.searching = true;
                let options = self.options(cx);
                let (tx, rx) = async_channel::unbounded::<Event>();
                let task = project.read(cx).call(cx, move |s| {
                    cmd::search_text(s, q, options, request, move |ev| {
                        let _ = tx.try_send(ev);
                    })
                });
                cx.spawn(async move |this, cx| {
                    if let Err(e) = task.await {
                        this.update(cx, |this, cx| {
                            this.searching = false;
                            this.done = Some(SearchDone { error: Some(e), ..Default::default() });
                            cx.notify();
                        })
                        .ok();
                        return;
                    }
                    let mut first = true;
                    while let Ok(ev) = rx.recv().await {
                        let mut batch = vec![ev];
                        while let Ok(more) = rx.try_recv() {
                            batch.push(more);
                        }
                        let alive = this
                            .update(cx, |this, cx| {
                                if this.request != request {
                                    return false;
                                }
                                if first {
                                    this.rows.clear();
                                    first = false;
                                }
                                for ev in batch {
                                    match ev {
                                        Event::Hits(h) => this.add_hits(h),
                                        Event::Done(d) => {
                                            this.searching = false;
                                            this.done = Some(d);
                                        }
                                    }
                                }
                                if this.preview.is_none() {
                                    this.load_preview(cx);
                                }
                                cx.notify();
                                this.searching
                            })
                            .unwrap_or(false);
                        if !alive {
                            break;
                        }
                    }
                })
                .detach();
            }
            SearchMode::Files => {
                let (query, _line) = split_line(&q);
                let st = shell_store::get(cx);
                let (deps, ignored) = (st.search_deps, st.search_ignored);
                let root = project.read(cx).root.to_string_lossy().into_owned();
                let mut also: Vec<String> = st.recent_files.get(&root).cloned().unwrap_or_default();
                if let Some(s) = &project.read(cx).status {
                    also.extend(s.unstaged.iter().chain(s.staged.iter()).map(|e| e.path.clone()));
                }
                let task = project.read(cx).call(cx, move |s| cmd::find_files(s, query, Some(200), Some(request), Some(also), Some(deps), Some(ignored), Some(true)));
                self.searching = true;
                cx.spawn(async move |this, cx| {
                    let res = task.await;
                    this.update(cx, |this, cx| {
                        if this.request != request {
                            return;
                        }
                        this.searching = false;
                        this.rows = res
                            .unwrap_or_default()
                            .into_iter()
                            .map(|f| Row::Path { positions: f.indices.iter().map(|i| *i as usize).collect(), path: f.path, dir: f.dir, ignored: f.ignored })
                            .collect();
                        this.load_preview(cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            SearchMode::Symbols => {
                if q.trim().is_empty() {
                    self.rows.clear();
                    self.preview = None;
                    cx.notify();
                    return;
                }
                self.searching = true;
                let task = project.read(cx).call(cx, move |s| cmd::find_symbols(s, q, Some(80)));
                cx.spawn(async move |this, cx| {
                    let res = task.await;
                    this.update(cx, |this, cx| {
                        if this.request != request {
                            return;
                        }
                        this.searching = false;
                        this.rows = res
                            .unwrap_or_default()
                            .into_iter()
                            .map(|s| Row::Symbol { positions: s.indices.iter().map(|i| *i as usize).collect(), name: s.name, kind: s.kind, path: s.path, line: s.line })
                            .collect();
                        this.load_preview(cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn add_hits(&mut self, h: FileHits) {
        self.rows.push(Row::File { path: h.path.clone(), count: h.hits.len() });
        for hit in h.hits {
            self.rows.push(Row::Hit { path: h.path.clone(), line: hit.line, text: hit.text.into(), ranges: hit.ranges });
        }
        if self.selected == 0 && matches!(self.rows.first(), Some(Row::File { .. })) && self.rows.len() > 1 {
            self.selected = 1;
        }
    }

    fn load_preview(&mut self, cx: &mut Context<Self>) {
        let Some((path, line, dir)) = self.rows.get(self.selected).and_then(|r| r.target()) else {
            self.preview = None;
            return;
        };
        if dir {
            self.preview = None;
            return;
        }
        let line = line.unwrap_or(1) as u64;
        let root = self.project.read(cx).root.clone();
        let p = path.clone();
        let task = cx.background_spawn(async move {
            let bytes = std::fs::read(root.join(&p)).ok()?;
            if bytes.iter().take(8000).any(|b| *b == 0) {
                return Some((String::new(), vec![(0u64, 0..0, "Binary file".to_string())]));
            }
            let text = String::from_utf8_lossy(&bytes);
            let from = line.saturating_sub(12).max(1) as usize;
            // The text the colours are worked out on: from the top of the file, so a string or
            // comment opened above still counts, unless that is far up (then from the first line
            // shown).
            let start_line = if from > 3000 { from - 1 } else { 0 };
            let mut source = String::new();
            let mut shown = Vec::new();
            for (i, l) in text.lines().enumerate().skip(start_line).take(from - 1 - start_line + 80) {
                let at = source.len();
                source.push_str(l);
                source.push('\n');
                if i + 1 >= from {
                    let cut = l.char_indices().nth(300).map(|(b, _)| b).unwrap_or(l.len());
                    shown.push((i as u64 + 1, at..at + cut, l[..cut].to_string()));
                }
            }
            Some((source, shown))
        });
        let language = crate::editor_lang::for_path(&path);
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let (source, shown) = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                let theme = cx.theme().highlight_theme.clone();
                let lines = colour_lines(&source, shown, language, &theme);
                this.preview = Some((path, line, lines));
                cx.notify();
            })
            .ok();
        }));
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let len = self.rows.len() as isize;
        let mut ix = (self.selected as isize + delta).clamp(0, len - 1) as usize;
        // Skip file headers in Text mode.
        if matches!(self.rows.get(ix), Some(Row::File { .. })) {
            let next = (ix as isize + delta.signum()).clamp(0, len - 1) as usize;
            if next != ix {
                ix = next;
            }
        }
        self.selected = ix;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        self.load_preview(cx);
        cx.notify();
    }

    fn open_selected(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        let q = self.input.read(cx).value().to_string();
        let Some((path, line, dir)) = self.rows.get(self.selected).and_then(|r| r.target()) else { return };
        let line = line.or_else(|| if self.mode == SearchMode::Files { split_line(&q).1 } else { None });
        let root = self.project.read(cx).root.to_string_lossy().into_owned();
        cx.emit(SearchEvent::Dismiss);
        if dir {
            self.project.update(cx, |_, cx| cx.emit(crate::project::ProjectEvent::RevealInFiles(path.clone())));
            let _ = window;
            return;
        }
        shell_store::touch_recent_file(cx, &root, &path);
        self.project.update(cx, |p, cx| p.open(CenterItem::WorkFile { path, diff: false, staged: false, line, keep: true }, cx));
    }

    fn toggle(&mut self, f: fn(&mut shell_store::UiState), window: &mut Window, cx: &mut Context<Self>) {
        shell_store::update(cx, f);
        self.run(window, cx);
    }

    fn render_row(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let selected = ix == self.selected;
        let mono = cx.theme().mono_font_family.clone();
        let base = h_flex()
            .id(("sr", ix))
            .h(u(28.))
            .w_full()
            .px(u(12.))
            .gap(u(8.))
            .text_size(u(13.))
            .when(selected, |el| el.bg(c.selected))
            .when(!selected, |el| el.hover(|s| s.bg(c.hover)))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.selected = ix;
                // Keys stay with the search: Enter opens the hit, arrows move on.
                this.input.update(cx, |i, cx| i.focus(window, cx));
                this.load_preview(cx);
                if ev.click_count() >= 2 {
                    this.open_selected(false, window, cx);
                }
                cx.notify();
            }));
        match row {
            Row::File { path, count } => {
                let name = path.rsplit('/').next().unwrap_or(path).to_string();
                let dir = path.strip_suffix(&name).unwrap_or("").trim_end_matches('/').to_string();
                base.mt(u(4.))
                    .child(crate::file_icons::element(&name, 14., true, c.muted))
                    .child(div().text_color(c.text).font_weight(FontWeight::MEDIUM).child(name))
                    .child(div().flex_1().min_w_0().truncate().text_color(c.placeholder).child(dir))
                    .child(div().text_size(u(11.5)).text_color(c.placeholder).child(count.to_string()))
                    .into_any_element()
            }
            Row::Hit { line, text, ranges, .. } => {
                let trimmed = text.trim_start();
                let cut = text.len() - trimmed.len();
                let hl: Vec<(std::ops::Range<usize>, HighlightStyle)> = ranges
                    .iter()
                    .filter_map(|(a, b)| {
                        let (a, b) = ((*a as usize).saturating_sub(cut), (*b as usize).saturating_sub(cut));
                        (a < b && b <= trimmed.len() && trimmed.is_char_boundary(a) && trimmed.is_char_boundary(b))
                            .then(|| (a..b, HighlightStyle { background_color: Some(c.accent_soft), color: Some(c.text), ..Default::default() }))
                    })
                    .collect();
                base.pl(u(34.))
                    .child(div().w(u(40.)).flex_none().text_size(u(12.)).text_color(c.placeholder).child(line.to_string()))
                    .child(div().flex_1().min_w_0().truncate().font_family(mono).text_size(u(12.5)).text_color(c.muted).child(StyledText::new(SharedString::from(trimmed.to_string())).with_highlights(hl)))
                    .into_any_element()
            }
            Row::Path { path, dir, positions, ignored } => {
                let name = path.rsplit('/').next().unwrap_or(path).to_string();
                base.child(if *dir { Icon::new(Lucide("folder")).size(u(14.)).text_color(c.muted).into_any_element() } else { crate::file_icons::element(&name, 14., !ignored, c.placeholder) })
                    .child(div().flex_1().min_w_0().truncate().text_color(if *ignored { c.placeholder } else { c.text }).child(shell_fuzzy::highlighted(path.clone(), positions, c.match_fg)))
                    .when(*dir, |el| el.child(div().text_size(u(11.5)).text_color(c.placeholder).child("show in Files")))
                    .into_any_element()
            }
            Row::Symbol { name, kind, path, line, positions } => base
                .child(Icon::new(Lucide(match *kind {
                    "class" | "interface" | "trait" | "struct" | "enum" => "box",
                    "function" | "method" | "fn" => "square-function",
                    _ => "braces",
                }))
                .size(u(14.))
                .text_color(c.muted))
                .child(div().flex_none().max_w(u(260.)).truncate().text_color(c.text).child(shell_fuzzy::highlighted(name.clone(), positions, c.match_fg)))
                .child(div().text_size(u(11.5)).text_color(c.placeholder).child(kind.to_string()))
                .child(div().flex_1().min_w_0().truncate().text_size(u(12.)).text_color(c.placeholder).child(format!("{path}:{line}")))
                .into_any_element(),
        }
    }
}

/// `src/app.rs:42` -> ("src/app.rs", Some(42)).
fn split_line(q: &str) -> (String, Option<u32>) {
    if let Some((a, b)) = q.rsplit_once(':')
        && let Ok(n) = b.trim().parse::<u32>()
    {
        return (a.to_string(), Some(n));
    }
    (q.to_string(), None)
}

impl Focusable for SearchView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for SearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let st = shell_store::get(cx);
        let (search_case, search_word, search_regex, search_changed, search_ignored, search_deps) = (st.search_case, st.search_word, st.search_regex, st.search_changed, st.search_ignored, st.search_deps);
        let mode_ix = match self.mode {
            SearchMode::Text => 0,
            SearchMode::Files => 1,
            SearchMode::Symbols => 2,
        };
        let weak = cx.entity().downgrade();
        let toggle = |id: &'static str, label: &'static str, tip: &'static str, on: bool, f: fn(&mut shell_store::UiState), cx: &mut Context<Self>| {
            div()
                .id(id)
                .h(u(26.))
                .px(u(8.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .text_size(u(12.5))
                .cursor_pointer()
                .when(on, |el| el.bg(c.accent_soft).text_color(c.match_fg))
                .when(!on, |el| el.text_color(c.muted).hover(|s| s.bg(c.hover)))
                .child(label)
                .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(tip).build(w, cx))
                .on_click(cx.listener(move |this, _, window, cx| this.toggle(f, window, cx)))
        };
        let mut toggles = h_flex().gap(u(2.));
        if self.mode == SearchMode::Text {
            toggles = toggles
                .child(toggle("st-case", "Aa", "Match case", search_case, |s| s.search_case = !s.search_case, cx))
                .child(toggle("st-word", "W", "Whole words", search_word, |s| s.search_word = !s.search_word, cx))
                .child(toggle("st-regex", ".*", "Regular expression", search_regex, |s| s.search_regex = !s.search_regex, cx))
                .child(toggle("st-changed", "Changed", "Only changed files", search_changed, |s| s.search_changed = !s.search_changed, cx));
        }
        if self.mode != SearchMode::Symbols {
            toggles = toggles
                .child(toggle("st-ignored", "Ignored", "Files git ignores too (⌥G)", search_ignored, |s| s.search_ignored = !s.search_ignored, cx))
                .child(toggle("st-deps", "Deps", "vendor/ and node_modules/ too (⌥D)", search_deps, |s| s.search_deps = !s.search_deps, cx));
        }

        let count = self.rows.len();
        let list = uniform_list(
            "search-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                // Only the rows on screen are copied, not the whole list every frame.
                let rows: Vec<(usize, Row)> = range.filter_map(|ix| this.rows.get(ix).map(|r| (ix, r.clone()))).collect();
                rows.into_iter().map(|(ix, r)| this.render_row(ix, &r, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();

        let status: SharedString = match (&self.done, self.searching) {
            (_, true) => "Searching…".into(),
            (Some(d), _) if d.error.is_some() => d.error.clone().unwrap_or_default().into(),
            (Some(d), _) => format!("{} match{} in {} file{}{}", d.matches, if d.matches == 1 { "" } else { "es" }, d.files, if d.files == 1 { "" } else { "s" }, if d.capped || d.more > 0 { " (more not shown)" } else { "" }).into(),
            (None, _) if count == 0 && !self.input.read(cx).value().is_empty() => "No matches".into(),
            (None, _) => format!("{count} result{}", if count == 1 { "" } else { "s" }).into(),
        };

        let mono = cx.theme().mono_font_family.clone();
        let code = state::config(cx).global.editor_font_size as f32;
        let preview = self.preview.clone().map(|(path, line, lines)| {
            v_flex()
                .size_full()
                .child(h_flex().h(u(32.)).flex_none().px(u(12.)).border_b_1().border_color(c.border).text_size(u(12.5)).text_color(c.muted).child(div().truncate().child(path)))
                .child(
                    div().id("search-preview").flex_1().min_h_0().overflow_y_scroll().py(u(6.)).font_family(mono.clone()).text_size(px(code)).children(lines.into_iter().map(|(n, l, hl)| {
                        h_flex()
                            .px(u(8.))
                            .when(n == line, |el| el.bg(c.accent_soft))
                            .child(div().w(u(36.)).mr(u(14.)).flex_none().flex().justify_end().text_color(if n == line { c.muted } else { c.placeholder }).child(n.to_string()))
                            .child(div().flex_1().min_w_0().whitespace_nowrap().text_color(c.text).child(StyledText::new(SharedString::from(l)).with_highlights(hl)))
                    })),
                )
        });

        // Fit the window: at most 1400 × 880, never wider than the window or taller than the
        // room under the toolbar (the shell places it 96px from the top).
        let vp = window.viewport_size();
        let rem = f32::from(window.rem_size()) / crate::theme::BASE_FONT;
        let width = (f32::from(vp.width) - 64.).min(1400. * rem).max(320.);
        let height = (f32::from(vp.height) - 96. * rem - 32.).min(880. * rem).max(240.);
        v_flex()
            // Clicks stop here: the editor under it would take the focus, and Enter with it.
            .occlude()
            .w(px(width))
            .h(px(height))
            .bg(c.popover)
            .border_1()
            .border_color(c.border)
            .rounded(px(8.))
            .shadow_lg()
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_selection(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.move_selection(1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|_, _: &Escape, _, cx| cx.emit(SearchEvent::Dismiss)))
            .on_action(cx.listener(|this, _: &SearchText, window, cx| this.set_mode(SearchMode::Text, window, cx)))
            .on_action(cx.listener(|this, _: &SearchFiles, window, cx| this.set_mode(SearchMode::Files, window, cx)))
            .on_action(cx.listener(|this, _: &SearchSymbols, window, cx| this.set_mode(SearchMode::Symbols, window, cx)))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                if k.modifiers.alt && !k.modifiers.platform {
                    match k.key.as_str() {
                        "g" => this.toggle(|s| s.search_ignored = !s.search_ignored, window, cx),
                        "d" => this.toggle(|s| s.search_deps = !s.search_deps, window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(SearchEvent::Dismiss)))
            .child(
                h_flex()
                    .flex_none()
                    .h(u(48.))
                    .px(u(12.))
                    .gap(u(10.))
                    .border_b_1()
                    .border_color(c.border)
                    .child(
                        segmented(
                            "search-mode",
                            &["Text", "Files", "Symbols"],
                            mode_ix,
                            move |ix, window, cx| {
                                let m = [SearchMode::Text, SearchMode::Files, SearchMode::Symbols][ix];
                                weak.update(cx, |this, cx| this.set_mode(m, window, cx)).ok();
                            },
                            cx,
                        )
                        .w(u(250.)),
                    )
                    .child(Icon::new(IconName::Search).size(u(15.)).text_color(c.placeholder))
                    .child(div().flex_1().child(Input::new(&self.input).large().appearance(false)))
                    .child(toggles),
            )
            .when(self.mode == SearchMode::Text, |el| {
                el.child(
                    h_flex()
                        .flex_none()
                        .h(u(38.))
                        .px(u(12.))
                        .gap(u(8.))
                        .border_b_1()
                        .border_color(c.border)
                        .text_size(u(12.5))
                        .text_color(c.muted)
                        .child("Files")
                        .child(div().w(u(220.)).child(Input::new(&self.mask).small()))
                        .when(!self.scope.is_empty(), |el| {
                            el.child(
                                h_flex()
                                    .id("search-scope")
                                    .h(u(24.))
                                    .px(u(8.))
                                    .gap(u(6.))
                                    .rounded(px(4.))
                                    .bg(c.elevated)
                                    .cursor_pointer()
                                    .child(Icon::new(Lucide("folder")).size(u(12.)))
                                    .child(format!("in {}", self.scope))
                                    .child(Icon::new(Lucide("x")).size(u(11.)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.scope.clear();
                                        this.run(window, cx);
                                    })),
                            )
                        }),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().id("search-list").w(px((width * 0.5).min(520.))).flex_none().h_full().relative().border_r_1().border_color(c.border).child(list).vertical_scrollbar(&self.scroll))
                    .child(div().flex_1().min_w_0().h_full().bg(c.bg).children(preview)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h(u(32.))
                    .px(u(12.))
                    .gap(u(14.))
                    .border_t_1()
                    .border_color(c.border)
                    .text_size(u(12.5))
                    .text_color(c.placeholder)
                    .child(div().text_color(c.muted).child(status))
                    .child(div().flex_1())
                    .child(h_flex().gap(u(4.)).child(keycap("↵", cx)).child("open"))
                    .child(h_flex().gap(u(4.)).child(keycap("↑↓", cx)).child("move"))
                    .child(h_flex().gap(u(4.)).child(keycap("esc", cx)).child("close")),
            )
    }
}

/// A preview line: its number, its text and its syntax colours.
type PreviewLine = (u64, String, Vec<(std::ops::Range<usize>, HighlightStyle)>);

/// Colours the shown lines (`(number, byte range in source, text)`) from a parse of `source`.
fn colour_lines(source: &str, shown: Vec<(u64, std::ops::Range<usize>, String)>, language: &str, theme: &gpui_component::highlighter::HighlightTheme) -> Vec<PreviewLine> {
    if source.is_empty() || language.is_empty() || language == "text" {
        return shown.into_iter().map(|(n, _, l)| (n, l, Vec::new())).collect();
    }
    // A PHP slice without `<?php` reads as HTML text: nothing would be coloured.
    let (text, lead) = if language == "php" && !source.contains("<?") { (format!("<?php\n{source}"), 6) } else { (source.to_string(), 0) };
    let first = shown.first().map(|s| s.1.start + lead).unwrap_or(0);
    let styles = crate::editor_lang::highlight(language, &text, first..text.len(), theme);
    shown
        .into_iter()
        .map(|(n, span, l)| {
            let span = span.start + lead..span.end + lead;
            let v = styles
                .iter()
                .filter(|(r, s)| r.end > span.start && r.start < span.end && *s != HighlightStyle::default())
                .map(|(r, s)| (r.start.max(span.start) - span.start..r.end.min(span.end) - span.start, *s))
                .filter(|(r, _)| r.start < r.end && l.is_char_boundary(r.start) && l.is_char_boundary(r.end))
                .collect();
            (n, l, v)
        })
        .collect()
}
