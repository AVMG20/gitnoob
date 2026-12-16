//! ⌘-click / go to definition, hover quick info, usages and autocomplete for the editor, through
//! gpui-component's LSP-style providers, answered by the core (`frameworks`, `rustnav`, `gonav`,
//! `deps`, `symbols`, `complete`). Follows `jumpFrom` in the Vue app's useSymbols.ts.
//! OWNER: work agent.
use crate::editor::FileEditor;
use crate::project::Project;
use crate::theme::{u, ui};
use gitnoob_core::state::AppState;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::input::{CompletionProvider, DefinitionProvider, EditorState, HoverProvider, InlayHintProvider, Rope, RopeExt as _};
use gpui_component::{h_flex, v_flex};
use lsp_types::{CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit, Hover, HoverContents, InlayHint, InlayHintLabel, LocationLink, MarkupContent, MarkupKind, TextEdit};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// One place a jump can land.
#[derive(Clone, Debug)]
pub struct Target {
    pub path: String,
    /// From 1.
    pub line: u32,
    pub text: String,
    pub dependency: bool,
    pub label: Option<String>,
}

/// What a ⌘-click resolved to.
#[derive(Clone, Debug)]
pub enum Nav {
    /// Open this (with a note to toast).
    One(Target, Option<String>),
    /// Pick one from the usages popup.
    Many { title: String, targets: Vec<Target>, possible: Vec<Target>, note: Option<String> },
    /// Nothing to open; say this.
    Note(String),
}

thread_local! {
    static RESULTS: RefCell<HashMap<u64, Nav>> = RefCell::new(HashMap::new());
    static NEXT: RefCell<u64> = const { RefCell::new(1) };
}

fn stash(nav: Nav) -> u64 {
    let id = NEXT.with(|n| {
        let mut n = n.borrow_mut();
        *n += 1;
        *n
    });
    RESULTS.with(|r| {
        let mut r = r.borrow_mut();
        if r.len() > 64 {
            r.clear();
        }
        r.insert(id, nav);
    });
    id
}

/// Languages the core can name things in.
fn named(path: &str) -> bool {
    gitnoob_core::symbols::lang_of(path).is_some()
}

fn utf16(text: &Rope, byte: usize) -> u32 {
    text.offset_to_offset_utf16(byte) as u32
}

fn target(path: String, line: u32, text: String, dependency: bool, label: Option<String>) -> Target {
    Target { path, line, text, dependency, label }
}

fn is_test(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.contains("/tests/") || p.starts_with("tests/") || p.contains("/test/") || p.contains(".test.") || p.contains("_test.") || p.contains(".spec.")
}

/// Definite first: project, then tests, then dependencies.
fn rank(targets: &mut [Target]) {
    targets.sort_by_key(|t| if t.dependency || t.path.starts_with('~') { 2 } else if is_test(&t.path) { 1 } else { 0 });
}

/// The jump from `offset` (UTF-16) in `path`, with the editor's `text` (blocking).
pub fn resolve(s: &AppState, path: &str, offset: u32, text: &str) -> Result<Option<Nav>, String> {
    let root = s.path()?;
    // 1. Framework tokens (Magento XML and templates, Laravel views, config, routes...).
    if let Ok(Some(links)) = gitnoob_core::frameworks::links_at(s, path, offset, Some(text)) {
        let mut targets: Vec<Target> = links.targets.into_iter().map(|t| target(t.path, t.line, t.text, t.dependency, t.label)).collect();
        return Ok(Some(match targets.len() {
            0 => Nav::Note(links.note.unwrap_or_else(|| format!("Nothing found for {}", links.title))),
            1 => Nav::One(targets.remove(0), links.note),
            _ => Nav::Many { title: links.title, targets, possible: Vec::new(), note: links.note },
        }));
    }
    let symbol = gitnoob_core::symbols::symbol_at(s, path, offset, Some(text)).ok().flatten();
    // 2. Rust and Go read names the way their compilers do.
    let answer = if path.ends_with(".rs") {
        gitnoob_core::rustnav::definition(&root, path, offset, Some(text))
    } else if path.ends_with(".go") {
        gitnoob_core::gonav::definition(&root, path, offset, Some(text))
    } else {
        None
    };
    if let Some(a) = answer {
        let mut targets: Vec<Target> = a.targets.into_iter().map(|j| target(j.path, j.line, j.text, j.dependency, None)).collect();
        let name = symbol.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        return Ok(Some(match targets.len() {
            0 => Nav::Note(a.note.unwrap_or_else(|| format!("No definition of {name} found"))),
            1 => Nav::One(targets.remove(0), a.note),
            n => Nav::Many { title: a.title.unwrap_or_else(|| format!("Definitions of {name} · {n}")), targets, possible: Vec::new(), note: a.note },
        }));
    }
    // 3. On a definition: its usages.
    if let Some(sym) = symbol.as_ref().filter(|s| s.definition) {
        let list = gitnoob_core::symbols::usages_in(s, &sym.name, Some(path), Some(sym.kind), Some(sym.line), Some(text))?;
        let mut definite: Vec<Target> = list.definite.into_iter().map(|l| target(l.path, l.line, l.text, false, None)).collect();
        let possible: Vec<Target> = list.possible.into_iter().map(|l| target(l.path, l.line, l.text, false, None)).collect();
        let config: Vec<Target> = list.config.into_iter().map(|l| target(l.path, l.line, l.text, false, list.config_label.clone())).collect();
        rank(&mut definite);
        if definite.is_empty() && possible.is_empty() && config.is_empty() {
            return Ok(Some(Nav::Note(if list.framework { format!("{} is called by the framework", sym.name) } else { "No usages found".into() })));
        }
        if definite.len() == 1 && possible.is_empty() && config.is_empty() {
            return Ok(Some(Nav::One(definite.remove(0), None)));
        }
        let n = definite.len() + config.len();
        let title = match &list.owner {
            Some(owner) if list.framework => format!("Uses of {owner} · {n}"),
            _ if definite.is_empty() && config.is_empty() => format!("Possible usages of {} · {}", sym.name, possible.len()),
            _ => format!("Usages of {} · {n}", sym.name),
        };
        definite.extend(config);
        return Ok(Some(Nav::Many { title, targets: definite, possible, note: None }));
    }
    // 4. PHP and scripts: into vendor/ and node_modules/.
    let ext = path.rsplit('.').next().unwrap_or("");
    if matches!(ext, "php" | "phtml" | "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts") {
        if let Ok(Some(j)) = gitnoob_core::deps::dependency_definition(&root, path, offset, Some(text)) {
            return Ok(Some(Nav::One(target(j.path, j.line, j.text, j.dependency, None), j.note)));
        }
    }
    // 5. The index by name.
    let Some(sym) = symbol else { return Ok(None) };
    let found = gitnoob_core::symbols::definitions(s, &sym.name, Some(path), Some(sym.shape))?;
    let mut targets: Vec<Target> = found.into_iter().map(|l| target(l.path, l.line, l.text, false, None)).collect();
    rank(&mut targets);
    // A function PHP has itself has no file to open: no link at all, its hover says what it is.
    let builtin = ext == "php" && sym.kind == "call" && matches!(sym.shape, gitnoob_core::symbols::Shape::Plain);
    if targets.is_empty() && builtin && gitnoob_core::symbols::php_builtin(&sym.name).is_some() {
        return Ok(None);
    }
    Ok(Some(match targets.len() {
        0 => Nav::Note(format!("No definition of {} in this repository", sym.name)),
        1 => Nav::One(targets.remove(0), None),
        n => Nav::Many { title: format!("Definitions of {} · {n}", sym.name), targets, possible: Vec::new(), note: None },
    }))
}

struct Nav_ {
    project: Entity<Project>,
    path: String,
}

impl DefinitionProvider for Nav_ {
    fn definitions(&self, text: &Rope, offset: usize, _window: &mut Window, cx: &mut App) -> Task<anyhow::Result<Vec<LocationLink>>> {
        let path = self.path.clone();
        let off = utf16(text, offset);
        let word = text.word_range(offset);
        // The rope is a cheap clone; the copy as one string is made off the UI thread.
        let rope = text.clone();
        let snapshot = text.clone();
        let task = self.project.read(cx).call(cx, move |s| resolve(s, &path, off, &snapshot.to_string()));
        cx.spawn(async move |_| {
            let Ok(Some(nav)) = task.await else { return Ok(Vec::new()) };
            let id = stash(nav);
            let uri: lsp_types::Uri = format!("gitnoob://nav/{id}").parse().map_err(|e| anyhow::anyhow!("{e:?}"))?;
            let range = word.map(|r| lsp_types::Range { start: rope.offset_to_position(r.start), end: rope.offset_to_position(r.end) });
            Ok(vec![LocationLink {
                origin_selection_range: range,
                target_uri: uri,
                target_range: lsp_types::Range::default(),
                target_selection_range: lsp_types::Range::default(),
            }])
        })
    }
}

struct Hover_ {
    project: Entity<Project>,
    path: String,
}

impl HoverProvider for Hover_ {
    fn hover(&self, text: &Rope, offset: usize, _window: &mut Window, cx: &mut App) -> Task<anyhow::Result<Option<Hover>>> {
        let path = self.path.clone();
        let off = utf16(text, offset);
        let rope = text.clone();
        let lang = match crate::editor_lang::for_path(&path) {
            "php" => "php_only",
            l => l,
        };
        let own = path.clone();
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::symbols::quick_info(s, &path, off, Some(&rope.to_string())));
        cx.spawn(async move |_| {
            let Ok(Some(info)) = task.await else { return Ok(None) };
            let mut md = String::new();
            if !info.signature.trim().is_empty() {
                md.push_str(&format!("```{lang}\n{}\n```\n", info.signature.trim_end()));
            }
            if !info.doc.trim().is_empty() {
                md.push_str("\n");
                md.push_str(info.doc.trim());
                md.push('\n');
            }
            let place = if info.path.is_empty() {
                format!("{} built-in", info.container)
            } else if info.path == own && info.container.is_empty() {
                format!("Line {} of this file", info.line)
            } else if info.container.is_empty() {
                format!("{}:{}", info.path, info.line)
            } else {
                format!("{} · {}:{}", info.container, info.path, info.line)
            };
            md.push_str(&format!("\n*{place}*"));
            if info.count > 1 {
                md.push_str(&format!(" · {} definitions", info.count));
            }
            Ok(Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: md }), range: None }))
        })
    }
}

struct Complete_ {
    project: Entity<Project>,
    path: String,
}

fn kind_of(kind: &str) -> CompletionItemKind {
    match kind {
        "method" => CompletionItemKind::METHOD,
        "function" => CompletionItemKind::FUNCTION,
        "property" | "field" => CompletionItemKind::FIELD,
        "constant" | "const" => CompletionItemKind::CONSTANT,
        "case" | "variant" => CompletionItemKind::ENUM_MEMBER,
        "class" | "struct" => CompletionItemKind::CLASS,
        "interface" | "trait" => CompletionItemKind::INTERFACE,
        "enum" => CompletionItemKind::ENUM,
        "module" | "namespace" | "crate" => CompletionItemKind::MODULE,
        "keyword" => CompletionItemKind::KEYWORD,
        _ => CompletionItemKind::TEXT,
    }
}

impl CompletionProvider for Complete_ {
    fn completions(&self, text: &Rope, offset: usize, _trigger: CompletionContext, _window: &mut Window, cx: &mut App) -> Task<anyhow::Result<CompletionResponse>> {
        let path = self.path.clone();
        if offset > text.len() {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        }
        // The word being typed and what is right before it, from the caret's line only: the
        // whole text is copied (once, off the UI thread) only when a list is asked for.
        let line_start = text.line_start_offset(text.offset_to_point(offset).row);
        let head = text.slice(line_start..offset).to_string();
        let bytes = head.as_bytes();
        let mut at = head.len();
        while at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_' || bytes[at - 1] == b'$') {
            at -= 1;
        }
        let start = line_start + at;
        let prefix = head[at..].to_string();
        let before = &head[..at];
        let member = before.ends_with('.') || before.ends_with("::") || before.ends_with("->");
        if !member && prefix.chars().count() < 2 {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        }
        let rope = text.clone();
        let off16 = utf16(text, offset);
        let changed: Vec<String> = self.project.read(cx).status.as_ref().map(|st| st.staged.iter().chain(st.unstaged.iter()).map(|e| e.path.clone()).collect()).unwrap_or_default();
        let range = lsp_types::Range { start: text.offset_to_position(start), end: text.offset_to_position(offset) };
        let at = path.ends_with(".rs") || path.ends_with(".go");
        let task = self.project.read(cx).call(cx, move |st| {
            let root = st.path()?;
            let s = rope.to_string();
            // The file's own words, as a fallback list.
            let mut words: Vec<String> = Vec::new();
            if !member {
                let mut seen = std::collections::HashSet::new();
                for w in s.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                    if w.len() > prefix.len() && w.starts_with(prefix.as_str()) && seen.insert(w) && words.len() < 30 {
                        words.push(w.to_string());
                    }
                }
            }
            let mut items: Vec<(String, CompletionItemKind, Option<String>)> = Vec::new();
            if member {
                let list = gitnoob_core::complete::complete_members(&root, &path, off16, &s);
                for m in list.items {
                    let detail = match (&m.signature, m.inherited) {
                        (Some(sig), true) => Some(format!("{sig} · {}", m.class)),
                        (Some(sig), false) => Some(sig.clone()),
                        (None, true) => Some(m.class.clone()),
                        _ => None,
                    };
                    items.push((m.name, kind_of(m.kind), detail));
                }
            } else {
                let found = gitnoob_core::complete::complete_symbols_at(&root, &prefix, &path, 40, &changed, if at { Some((off16, s.as_str())) } else { None });
                for c in found {
                    let detail = Some(c.path.clone());
                    items.push((c.name, kind_of(c.kind), detail));
                }
            }
            Ok((items, words))
        });
        let offers_path = self.path.clone();
        cx.spawn(async move |_| {
            let mut out: Vec<CompletionItem> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let (items, words) = task.await.unwrap_or_default();
            {
                // What an accepted name may need a `use` line for (see `offered`).
                if !member {
                    let offers: HashMap<String, String> = items.iter().filter(|(_, k, d)| d.as_deref().is_some_and(|d| d != offers_path) && importable(*k)).map(|(n, _, d)| (n.clone(), d.clone().unwrap_or_default())).collect();
                    OFFERS.with(|o| {
                        let mut o = o.borrow_mut();
                        // Only the files typed in lately matter (an accept follows its list).
                        if o.len() >= 16 && !o.contains_key(&offers_path) {
                            o.clear();
                        }
                        o.insert(offers_path.clone(), offers);
                    });
                }
                for (name, kind, detail) in items {
                    if seen.insert(name.clone()) {
                        out.push(CompletionItem {
                            label: name.clone(),
                            kind: Some(kind),
                            detail,
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: name })),
                            ..Default::default()
                        });
                    }
                }
            }
            for w in words {
                if seen.insert(w.clone()) {
                    out.push(CompletionItem { label: w.clone(), kind: Some(CompletionItemKind::TEXT), text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: w })), sort_text: Some("~".into()), ..Default::default() });
                }
            }
            Ok(CompletionResponse::Array(out))
        })
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text.chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == ':' || c == '>' || c == '$')
    }
}

thread_local! {
    /// The project names the completion list last offered per file: name → the file declaring it.
    static OFFERS: RefCell<HashMap<String, HashMap<String, String>>> = RefCell::new(HashMap::new());
}

fn importable(kind: CompletionItemKind) -> bool {
    matches!(kind, CompletionItemKind::CLASS | CompletionItemKind::INTERFACE | CompletionItemKind::ENUM | CompletionItemKind::FUNCTION | CompletionItemKind::CONSTANT | CompletionItemKind::MODULE)
}

/// The file that declares `name`, when the completion list just offered it for `path` (so an
/// edit that inserts exactly that name was most likely the list's accept).
pub fn offered(path: &str, name: &str) -> Option<String> {
    OFFERS.with(|o| o.borrow().get(path).and_then(|m| m.get(name).cloned()))
}

/// "3 usages" at the end of each definition line (`symbols::usage_counts`), as inlay hints:
/// the editor has no lines between lines, so the count sits after the code like Zed's hints.
struct Lenses_ {
    project: Entity<Project>,
    path: String,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What a lens says (the Vue app's `lensText`).
pub fn lens_text(l: &gitnoob_core::symbols::Lens) -> String {
    if l.framework {
        return match (l.count, &l.owner) {
            (0, _) => "called by the framework".into(),
            (n, Some(owner)) => format!("{} of {owner}", plural(n, "use", "uses")),
            (n, None) => format!("called by the framework · {}", plural(n, "reference", "references")),
        };
    }
    let mut out = if l.config > 0 && l.count == 0 { plural(l.config, "reference in config", "references in config") } else { plural(l.count, "usage", "usages") };
    if l.config > 0 && l.count > 0 {
        out.push_str(&format!(" · {} in config", l.config));
    }
    if l.possible > 0 {
        out.push_str(&format!(" · {} possible", l.possible));
    }
    out
}

impl InlayHintProvider for Lenses_ {
    fn inlay_hints(&self, text: &Rope, _range: std::ops::Range<usize>, _window: &mut Window, cx: &mut App) -> Task<anyhow::Result<Vec<InlayHint>>> {
        if !crate::state::config(cx).global.usage_counts {
            return Task::ready(Ok(Vec::new()));
        }
        let path = self.path.clone();
        let rope = text.clone();
        let snapshot = text.clone();
        let task = self.project.read(cx).call(cx, move |s| gitnoob_core::commands::usage_counts(s, path, Some(snapshot.to_string())));
        cx.spawn(async move |_| {
            let lenses = task.await.unwrap_or_default();
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            for l in lenses {
                if l.line == 0 || !seen.insert(l.line) {
                    continue;
                }
                let row = l.line as usize - 1;
                if row >= rope.lines_len() {
                    continue;
                }
                let end = rope.line_end_offset(row);
                out.push(InlayHint {
                    position: rope.offset_to_position(end),
                    label: InlayHintLabel::String(format!("   {}", lens_text(&l))),
                    kind: None,
                    text_edits: None,
                    tooltip: None,
                    padding_left: None,
                    padding_right: None,
                    data: None,
                });
            }
            Ok(out)
        })
    }
}

/// Hooks the providers up on an editor.
pub fn install(state: &Entity<EditorState>, project: Entity<Project>, path: String, readonly: bool, owner: WeakEntity<FileEditor>, cx: &mut App) {
    let dependency = path.starts_with('~');
    let work_file = !readonly || dependency;
    if !named(&path) && !path.ends_with(".xml") && !path.ends_with(".json") && !path.ends_with(".html") {
        return;
    }
    state.update(cx, |st, _| {
        let lsp = st.lsp_mut();
        if work_file {
            lsp.definition_provider = Some(Rc::new(Nav_ { project: project.clone(), path: path.clone() }));
            if named(&path) {
                lsp.hover_provider = Some(Rc::new(Hover_ { project: project.clone(), path: path.clone() }));
            }
        }
        if !readonly && named(&path) {
            lsp.completion_provider = Some(Rc::new(Complete_ { project: project.clone(), path: path.clone() }));
            lsp.inlay_hint_provider = Some(Rc::new(Lenses_ { project: project.clone(), path: path.clone() }));
        }
        let owner = owner.clone();
        lsp.show_document = Some(Rc::new(move |params, window, cx| {
            let uri = params.uri.to_string();
            let Some(id) = uri.strip_prefix("gitnoob://nav/").and_then(|i| i.parse::<u64>().ok()) else { return false };
            let Some(nav) = RESULTS.with(|r| r.borrow().get(&id).cloned()) else { return true };
            owner.update(cx, |e, cx| e.navigate(nav, window, cx)).ok();
            true
        }));
    });
}

/// The usages / definitions popup: ↑↓ ↵ Esc, definite first, a folded "Possible (n)" group.
pub struct UsagesPopup {
    pub title: String,
    pub targets: Vec<Target>,
    pub possible: Vec<Target>,
    pub open_possible: bool,
    pub selected: usize,
    pub focus: FocusHandle,
    /// The file the popup was opened from (its rows say "this file").
    here: String,
    /// The symbol, picked out in each snippet.
    symbol: Option<String>,
    /// Each target's line, trimmed and syntax-coloured, by (path, line).
    snippets: HashMap<(String, u32), (SharedString, Vec<(std::ops::Range<usize>, HighlightStyle)>)>,
}

pub enum UsagesEvent {
    Open(Target),
    Dismiss,
}

impl EventEmitter<UsagesEvent> for UsagesPopup {}

actions!(usages_popup, [UpRow, DownRow, Confirm, Dismiss]);

impl UsagesPopup {
    pub fn new(title: String, targets: Vec<Target>, possible: Vec<Target>, here: &str, cx: &mut Context<Self>) -> Self {
        static KEYS: std::sync::Once = std::sync::Once::new();
        KEYS.call_once(|| {
            cx.bind_keys([
                KeyBinding::new("up", UpRow, Some("UsagesPopup")),
                KeyBinding::new("down", DownRow, Some("UsagesPopup")),
                KeyBinding::new("enter", Confirm, Some("UsagesPopup")),
                KeyBinding::new("escape", Dismiss, Some("UsagesPopup")),
            ]);
        });
        let open_possible = targets.is_empty();
        // "Usages of Name · 4", "Definitions of Name · 2".
        let symbol = title.split_once(" of ").map(|(_, rest)| rest.split(" ·").next().unwrap_or(rest).trim().to_string()).filter(|s| !s.is_empty() && !s.contains(' '));
        let theme = { let app: &App = cx; gpui_component::ActiveTheme::theme(app).highlight_theme.clone() };
        let mut by_lang: HashMap<&'static str, Vec<&Target>> = HashMap::new();
        for t in targets.iter().chain(possible.iter()).take(300) {
            by_lang.entry(crate::editor_lang::for_path(&t.path)).or_default().push(t);
        }
        let mut snippets = HashMap::new();
        for (lang, list) in by_lang {
            let lines: Vec<String> = list.iter().map(|t| crate::diff_model::expand_tabs(t.text.trim())).collect();
            let styles = crate::editor_lang::highlight_lines(lang, &lines, &theme);
            for ((t, line), hl) in list.iter().zip(lines).zip(styles) {
                snippets.insert((t.path.clone(), t.line), (SharedString::from(line), hl));
            }
        }
        Self { title, targets, possible, open_possible, selected: 0, focus: cx.focus_handle(), here: here.to_string(), symbol, snippets }
    }

    /// A target's line with the symbol picked out over its syntax colours.
    fn snippet(&self, t: &Target, cx: &App) -> StyledText {
        let Some((text, hl)) = self.snippets.get(&(t.path.clone(), t.line)) else {
            return StyledText::new(SharedString::from(t.text.trim().to_string()));
        };
        let mut marks = Vec::new();
        if let Some(sym) = &self.symbol {
            let c = ui(cx);
            let mark = HighlightStyle { background_color: Some(c.accent_soft), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
            let mut from = 0;
            while let Some(i) = text[from..].find(sym.as_str()) {
                let a = from + i;
                marks.push((a..a + sym.len(), mark));
                from = a + sym.len();
            }
        }
        StyledText::new(text.clone()).with_highlights(crate::diff_model::merge(hl.clone(), marks))
    }

    fn rows(&self) -> Vec<Option<&Target>> {
        let mut rows: Vec<Option<&Target>> = self.targets.iter().map(Some).collect();
        if !self.possible.is_empty() {
            rows.push(None);
            if self.open_possible {
                rows.extend(self.possible.iter().map(Some));
            }
        }
        rows
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows();
        match rows.get(self.selected) {
            Some(Some(t)) => {
                let t = (*t).clone();
                cx.emit(UsagesEvent::Open(t));
            }
            Some(None) => {
                self.open_possible = !self.open_possible;
                cx.notify();
            }
            None => {}
        }
    }
}

impl Focusable for UsagesPopup {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for UsagesPopup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let rows: Vec<Option<Target>> = self.rows().into_iter().map(|r| r.cloned()).collect();
        let n = rows.len();
        let possible_count = self.possible.len();
        let open = self.open_possible;
        v_flex()
            .id("usages")
            .key_context("UsagesPopup")
            .track_focus(&self.focus)
            .occlude()
            .w(u(640.))
            .max_h(u(460.))
            .rounded(px(6.))
            .border_1()
            .border_color(c.border)
            .bg(c.popover)
            .shadow_lg()
            .text_size(u(13.))
            .on_action(cx.listener(move |this, _: &UpRow, _, cx| {
                this.selected = (this.selected + n.max(1) - 1) % n.max(1);
                cx.notify();
            }))
            .on_action(cx.listener(move |this, _: &DownRow, _, cx| {
                this.selected = (this.selected + 1) % n.max(1);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(UsagesEvent::Dismiss)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(UsagesEvent::Dismiss)))
            .child(div().h(u(34.)).px(u(12.)).flex().items_center().border_b_1().border_color(c.border).font_weight(FontWeight::MEDIUM).child(self.title.clone()))
            .child(
                div().id("usages-list").flex_1().overflow_y_scroll().py(u(4.)).children(rows.into_iter().enumerate().map(|(i, row)| {
                    let selected = i == self.selected;
                    match row {
                        None => h_flex()
                            .id(("usage", i))
                            .h(u(30.))
                            .px(u(12.))
                            .gap(u(8.))
                            .cursor_pointer()
                            .when(selected, |d| d.bg(c.selected))
                            .when(!selected, |d| d.hover(|s| s.bg(c.hover)))
                            .child(crate::diff_style::icon(if open { "chevron-down" } else { "chevron-right" }).size(u(12.)).text_color(c.muted))
                            .child(div().text_color(c.muted).child(format!("Possible ({possible_count})")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_possible = !this.open_possible;
                                cx.notify();
                            }))
                            .into_any_element(),
                        Some(t) => {
                            let name = t.path.rsplit('/').next().unwrap_or(&t.path).to_string();
                            let folder = t.path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
                            let tag = t.label.clone().or_else(|| if t.path == self.here { Some("this file".into()) } else if t.dependency || t.path.starts_with('~') { Some("dependency".into()) } else if is_test(&t.path) { Some("test".into()) } else { None });
                            let t2 = t.clone();
                            // Two lines: where (file, line, folder), then the line itself.
                            h_flex()
                                .id(("usage", i))
                                .px(u(12.))
                                .py(u(7.))
                                .gap(u(10.))
                                .items_start()
                                .cursor_pointer()
                                .when(selected, |d| d.bg(c.selected))
                                .when(!selected, |d| d.hover(|s| s.bg(c.hover)))
                                .child(div().pt(u(2.)).child(crate::file_icons::element(&name, 14., true, c.muted)))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(u(3.))
                                        .child(
                                            h_flex()
                                                .gap(u(6.))
                                                .min_w_0()
                                                .child(h_flex().flex_none().child(div().font_weight(FontWeight::MEDIUM).child(name)).child(div().text_color(c.muted).child(format!(":{}", t.line))))
                                                .child(div().flex_1().min_w_0().truncate().text_size(u(12.)).text_color(c.placeholder).child(folder))
                                                .when_some(tag, |d, tag| d.child(div().flex_none().px(u(6.)).py(u(1.)).rounded(px(3.)).bg(c.elevated).text_size(u(11.)).text_color(c.muted).child(tag))),
                                        )
                                        .child(div().min_w_0().truncate().font_family(crate::diff_style::code_font(cx)).text_size(u(12.5)).text_color(c.text).child(self.snippet(&t, cx))),
                                )
                                .on_click(cx.listener(move |_, _, _, cx| cx.emit(UsagesEvent::Open(t2.clone()))))
                                .into_any_element()
                        }
                    }
                })),
            )
            .child(div().h(u(28.)).px(u(12.)).flex().items_center().border_t_1().border_color(c.border).text_size(u(12.)).text_color(c.placeholder).child("↑↓ pick · ↵ open · Esc close · ⌘[ goes back"))
    }
}

#[cfg(test)]
mod tests {
    /// `GITNOOB_NAV_REPO=<scratch repo with src/main.rs> cargo test --bin gitnoob -- --ignored nav_resolves`
    #[::core::prelude::v1::test]
    #[ignore]
    fn nav_resolves() {
        let Ok(repo) = std::env::var("GITNOOB_NAV_REPO") else { return };
        let dir = std::env::temp_dir().join("gitnoob-nav-test-cfg");
        let _ = std::fs::create_dir_all(&dir);
        gitnoob_core::config::silence_keychain();
        let state = gitnoob_core::state::AppState::new(dir).pinned_to(std::path::PathBuf::from(&repo));
        let text = std::fs::read_to_string(std::path::Path::new(&repo).join("src/main.rs")).unwrap();
        // `Cart::new()` in main: jump to `pub fn new`.
        let at = text.find("Cart::new()").unwrap() + "Cart::".len() + 1;
        let off16 = text[..at].encode_utf16().count() as u32;
        let nav = super::resolve(&state, "src/main.rs", off16, &text).unwrap();
        match nav {
            Some(super::Nav::One(t, _)) => assert_eq!((t.path.as_str(), t.line), ("src/main.rs", 9)),
            other => panic!("unexpected {other:?}"),
        }
    }
}
