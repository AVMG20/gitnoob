//! Go, read the way the compiler finds names, as far as the code says it
//! plainly: ⌘-click, the hover, and completion after `.` for `.go` files.
//!
//! The symbol index (`symbols.rs`) knows Go by name only. This module knows
//! where a name comes from instead:
//!
//! - Scopes: a function's parameters, receiver and named results, `:=` and
//!   `var` above the spot in every block around it, `if`/`for`/`switch`
//!   initialisers, `range` variables, a type switch's variable (with the
//!   case's type), then the package (every file in the folder), then the
//!   imports, then the universe (`builtin/builtin.go`).
//! - Packages: an import path goes to this module's folders, another module
//!   in the work tree, a `replace`, `vendor/`, the module cache or `GOROOT`
//!   (`gomod.rs`), and `pkg.Name` to the declaration in that folder.
//! - Types and their members: `value.Method()` and `value.Field` look in the
//!   methods declared on the type anywhere in its package, then in its
//!   struct's fields and the fields and methods promoted from what it embeds,
//!   or in an interface's methods. A value's type is what the code declares:
//!   a parameter's or variable's type, `T{}`, `&T{}`, `new(T)`, a call's
//!   declared result (type arguments put in, written or taken from a
//!   parameter of type `T`), `x.(T)`, an index into a slice or map, a
//!   `range`, a receive. Anything else is unknown, and the caller falls back
//!   to the index by name.
//!
//! Files are parsed once and kept until they change, and every question has
//! a budget, so a huge package or a cycle cannot hang a click.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use tree_sitter::{Node, Parser, Tree};

use crate::deps::Jump;
use crate::gomod::{self, Graph, Module, Place};
use crate::rustnav::{Answer, Info, MemberItem, NameItem};

/// Files bigger than this are not read: generated tables.
const MAX_SOURCE: u64 = 2 * 1024 * 1024;
/// How many files of one package are read.
const MAX_PACKAGE_FILES: usize = 400;
/// How many steps one question may take.
const BUDGET: u32 = 20_000;
/// How deep a chain of types is followed.
const MAX_DEPTH: u32 = 16;

// --- parsed files ------------------------------------------------------------

/// One file, parsed.
pub struct Source {
    pub path: PathBuf,
    pub text: String,
    tree: Tree,
    starts: Vec<usize>,
    /// Methods with type parameters of their own (Go 1.27), which the grammar
    /// cannot read: their names by where the method's name starts.
    generic_methods: HashMap<usize, Vec<String>>,
}

impl Source {
    fn new(path: PathBuf, text: String) -> Option<Source> {
        let mut parser = Parser::new();
        parser.set_language(&tree_sitter_go::LANGUAGE.into()).ok()?;
        let (parsed, generic_methods) = blank_method_type_params(&text);
        let tree = parser.parse(parsed.as_deref().unwrap_or(&text), None)?;
        let mut starts = vec![0];
        for (at, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(at + 1);
            }
        }
        Some(Source {
            path,
            text,
            tree,
            starts,
            generic_methods,
        })
    }

    fn root(&self) -> Node<'_> {
        self.tree.root_node()
    }

    fn of(&self, node: Node) -> &str {
        self.text.get(node.byte_range()).unwrap_or("")
    }

    /// `(line from 1, UTF-16 column)`.
    fn position(&self, byte: usize) -> (u32, u32) {
        let line = self.starts.partition_point(|start| *start <= byte) - 1;
        let start = self.starts[line];
        let column = self
            .text
            .get(start..byte.min(self.text.len()))
            .map(|part| part.encode_utf16().count() as u32)
            .unwrap_or(0);
        (line as u32 + 1, column)
    }

    fn line_text(&self, line: u32) -> String {
        let at = line.saturating_sub(1) as usize;
        let start = self.starts.get(at).copied().unwrap_or(self.text.len());
        let end = self.starts.get(at + 1).copied().unwrap_or(self.text.len());
        self.text[start..end].trim().chars().take(200).collect()
    }

    fn node_at(&self, range: (usize, usize)) -> Option<Node<'_>> {
        let mut node = self.root().descendant_for_byte_range(range.0, range.1)?;
        while node.byte_range() != (range.0..range.1) {
            node = node.parent()?;
        }
        Some(node)
    }

    fn dir(&self) -> PathBuf {
        self.path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    fn package_name(&self) -> Option<String> {
        let clause = named(self.root())
            .into_iter()
            .find(|node| node.kind() == "package_clause")?;
        let name = named(clause).into_iter().next()?;
        Some(self.of(name).to_string())
    }
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Source({})", self.path.display())
    }
}

type Stamp = (u64, Option<SystemTime>);

/// `func (r *Request) Validate[T any]() (T, error)`: a method with type
/// parameters, new in Go 1.27, which the grammar reads as garbage. The list
/// is blanked out (same length, so every offset stays) in a copy for the
/// parser, and its names are kept by where the method's name starts.
fn blank_method_type_params(text: &str) -> (Option<String>, HashMap<usize, Vec<String>>) {
    let mut found: HashMap<usize, Vec<String>> = HashMap::new();
    let mut blanks: Vec<(usize, usize)> = Vec::new();
    let bytes = text.as_bytes();
    let mut line_start = 0;
    while line_start < bytes.len() {
        let line_end = text[line_start..]
            .find('\n')
            .map(|at| line_start + at)
            .unwrap_or(bytes.len());
        let line = &text[line_start..line_end];
        if let Some(rest) = line.strip_prefix("func") {
            let rest_at = line_start + 4;
            let trimmed = rest.trim_start();
            if trimmed.starts_with('(') {
                let open = rest_at + (rest.len() - trimmed.len());
                // The receiver's closing paren.
                let mut depth = 0i32;
                let mut close = None;
                for (at, c) in text[open..line_end].char_indices() {
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                close = Some(open + at);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(close) = close {
                    let after = &text[close + 1..line_end];
                    let name_at = close + 1 + (after.len() - after.trim_start().len());
                    let name_len = text[name_at..line_end]
                        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .unwrap_or(0);
                    let bracket = name_at + name_len;
                    if name_len > 0 && text[bracket..].starts_with('[') {
                        let mut depth = 0i32;
                        let mut end = None;
                        for (at, c) in text[bracket..line_end].char_indices() {
                            match c {
                                '[' => depth += 1,
                                ']' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        end = Some(bracket + at);
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                        if let Some(end) = end {
                            let names: Vec<String> = text[bracket + 1..end]
                                .split(',')
                                .filter_map(|part| part.split_whitespace().next())
                                .map(str::to_string)
                                .collect();
                            found.insert(name_at, names);
                            blanks.push((bracket, end + 1));
                        }
                    }
                }
            }
        }
        line_start = line_end + 1;
    }
    if blanks.is_empty() {
        return (None, found);
    }
    let mut copy = text.as_bytes().to_vec();
    for (from, to) in blanks {
        for byte in &mut copy[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    (String::from_utf8(copy).ok(), found)
}
type Sources = Mutex<HashMap<PathBuf, (Stamp, Arc<Source>)>>;

fn cache() -> &'static Sources {
    static ALL: OnceLock<Sources> = OnceLock::new();
    ALL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A file from disk, parsed, or the copy parsed before if it has not changed.
fn load(path: &Path) -> Option<Arc<Source>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SOURCE {
        return None;
    }
    let stamp = (meta.len(), meta.modified().ok());
    if let Some((held, source)) = cache().lock().ok()?.get(path) {
        if *held == stamp {
            return Some(source.clone());
        }
    }
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    let source = Arc::new(Source::new(path.to_path_buf(), text)?);
    if let Ok(mut all) = cache().lock() {
        // The standard library and a few modules are thousands of files.
        if all.len() > 6000 {
            all.clear();
        }
        all.insert(path.to_path_buf(), (stamp, source.clone()));
    }
    Some(source)
}

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

fn fields<'t>(node: Node<'t>, name: &str) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.children_by_field_name(name, &mut cursor).collect()
}

fn ancestors(node: Node) -> impl Iterator<Item = Node> {
    std::iter::successors(node.parent(), |n| n.parent())
}

fn utf16_to_byte(text: &str, offset: u32) -> usize {
    let mut units = 0u32;
    for (at, c) in text.char_indices() {
        if units >= offset {
            return at;
        }
        units += c.len_utf16() as u32;
    }
    text.len()
}

fn utf16_at(text: &str, byte: usize) -> u32 {
    text[..byte.min(text.len())]
        .chars()
        .map(|c| c.len_utf16() as u32)
        .sum()
}

fn exported(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// The operating systems a file name can be limited to (`x_windows.go`).
const GOOS: &[&str] = &[
    "aix",
    "android",
    "darwin",
    "dragonfly",
    "freebsd",
    "hurd",
    "illumos",
    "ios",
    "js",
    "linux",
    "nacl",
    "netbsd",
    "openbsd",
    "plan9",
    "solaris",
    "wasip1",
    "windows",
    "zos",
];

/// How well a file fits this machine: 0 for any, 1 for this OS, 2 for another.
fn os_rank(path: &Path) -> u8 {
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let here = std::env::consts::OS;
    let here = if here == "macos" { "darwin" } else { here };
    let parts: Vec<&str> = name.split('_').collect();
    for part in parts.iter().skip(1).rev().take(2) {
        if GOOS.contains(part) {
            return if *part == here { 1 } else { 2 };
        }
    }
    0
}

// --- types ---------------------------------------------------------------------------

type Subst = Vec<(String, Ty)>;

/// A type, as far as the code declares it.
#[derive(Clone, Debug)]
enum Ty {
    /// A declared type: `name` in the package in `dir`.
    Named {
        dir: PathBuf,
        name: String,
        args: Vec<Ty>,
    },
    Builtin(String),
    Pointer(Box<Ty>),
    Slice(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Chan(Box<Ty>),
    Func(Vec<Ty>),
    /// Several results of one call.
    Tuple(Vec<Ty>),
    /// A struct or interface written out, with what its type parameters stand for.
    Struct(Arc<Source>, (usize, usize), Subst),
    Interface(Arc<Source>, (usize, usize), Subst),
    /// A type parameter nothing said the argument of.
    Param(String),
    /// An imported package, as the receiver of `pkg.`.
    Package(PathBuf),
}

const BUILTIN_TYPES: &[&str] = &[
    "bool",
    "byte",
    "rune",
    "string",
    "error",
    "any",
    "comparable",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float32",
    "float64",
    "complex64",
    "complex128",
];

/// A definition: the name's place and the node that declares it.
#[derive(Clone)]
struct Def {
    src: Arc<Source>,
    name: (usize, usize),
    decl: (usize, usize),
    /// Which of several names the declaration has (`a, b := f()`).
    slot: usize,
    kind: &'static str,
}

/// A field or method a type has.
#[derive(Clone)]
struct Member {
    def: Def,
    /// A field's type, or a method's results.
    ty: Option<Ty>,
    owner: String,
    promoted: bool,
}

struct Import {
    alias: Option<String>,
    path: String,
    range: (usize, usize),
}

fn imports_of(src: &Source) -> Vec<Import> {
    let mut out = Vec::new();
    for decl in named(src.root()) {
        if decl.kind() != "import_declaration" {
            continue;
        }
        let mut specs = Vec::new();
        for child in named(decl) {
            match child.kind() {
                "import_spec" => specs.push(child),
                "import_spec_list" => specs.extend(
                    named(child)
                        .into_iter()
                        .filter(|n| n.kind() == "import_spec"),
                ),
                _ => {}
            }
        }
        for spec in specs {
            let Some(path) = field(spec, "path") else {
                continue;
            };
            let alias = field(spec, "name").map(|name| src.of(name).to_string());
            out.push(Import {
                alias,
                path: src
                    .of(path)
                    .trim_matches(|c| c == '"' || c == '`')
                    .to_string(),
                range: (spec.start_byte(), spec.end_byte()),
            });
        }
    }
    out
}

/// The names a package at `path` is probably used by, before its files are read.
fn guess_names(path: &str) -> Vec<String> {
    let mut parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let mut last = parts.pop().unwrap_or("");
    if last.len() > 1 && last.starts_with('v') && last[1..].chars().all(|c| c.is_ascii_digit()) {
        last = parts.pop().unwrap_or(last);
    }
    let bare = last.split(".v").next().unwrap_or(last);
    let trimmed = bare
        .strip_prefix("go-")
        .unwrap_or(bare)
        .trim_end_matches("-go")
        .trim_end_matches(".go");
    let mut out = vec![
        last.to_string(),
        bare.to_string(),
        trimmed.to_string(),
        trimmed.replace(['-', '.'], ""),
    ];
    out.dedup();
    out
}

// --- the engine ------------------------------------------------------------------------

struct Engine {
    graph: Arc<Graph>,
    current: Arc<Source>,
    budget: Cell<u32>,
}

impl Engine {
    fn new(graph: Arc<Graph>, current: Arc<Source>) -> Engine {
        Engine {
            graph,
            current,
            budget: Cell::new(BUDGET),
        }
    }

    fn spend(&self, cost: u32) -> bool {
        let left = self.budget.get();
        if left < cost {
            return false;
        }
        self.budget.set(left - cost);
        true
    }

    fn module_of(&self, file: &Path) -> Option<Arc<Module>> {
        self.graph.module_of(file)
    }

    /// The `.go` files of a package, the editor's copy of the current file in
    /// place of the disk's. Tests only when the asking file is one.
    fn package(&self, dir: &Path) -> Vec<Arc<Source>> {
        if !self.spend(5) {
            return Vec::new();
        }
        let here = self.current.dir() == dir;
        let tests = here
            && self
                .current
                .path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with("_test.go"));
        let Ok(entries) = std::fs::read_dir(dir) else {
            return if here {
                vec![self.current.clone()]
            } else {
                Vec::new()
            };
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                name.ends_with(".go")
                    && (tests || !name.ends_with("_test.go"))
                    && !name.starts_with('.')
            })
            .collect();
        paths.sort();
        paths.truncate(MAX_PACKAGE_FILES);
        let own = here.then(|| self.current.package_name()).flatten();
        let mut out = Vec::new();
        for path in paths {
            if here && path == self.current.path {
                out.push(self.current.clone());
                continue;
            }
            if !self.spend(2) {
                break;
            }
            let Some(src) = load(&path) else { continue };
            // `//go:build ignore` tools, and an external `_test` package.
            if src
                .text
                .lines()
                .take(5)
                .any(|line| line.trim() == "//go:build ignore")
            {
                continue;
            }
            if let (Some(own), Some(theirs)) = (&own, src.package_name()) {
                if *own != theirs && !own.ends_with("_test") {
                    continue;
                }
            }
            out.push(src);
        }
        if here && !out.iter().any(|src| Arc::ptr_eq(src, &self.current)) {
            out.push(self.current.clone());
        }
        // A file for this OS before one for another.
        out.sort_by_key(|src| os_rank(&src.path));
        out
    }

    /// Where the import `path` is, seen from the file `src`.
    fn locate(&self, src: &Source, path: &str) -> Option<Place> {
        let module = self.module_of(&src.path);
        self.graph.locate(module.as_deref(), path)
    }

    /// The import `name` names in `src`: its folder, or why there is none.
    fn import_named(&self, src: &Source, name: &str) -> Option<Result<(PathBuf, String), String>> {
        let imports = imports_of(src);
        let note = |place: Place| match place {
            Place::Dir { dir, .. } => Ok((dir, String::new())),
            Place::Missing(module) => Err(format!(
                "{module} is not on this machine yet: `go mod download` fetches it."
            )),
            Place::NoStd => Err(
                "Go's standard library is not on this machine: install Go, or set GOROOT.".into(),
            ),
        };
        for import in &imports {
            if import.alias.as_deref() == Some(name) {
                return Some(
                    self.locate(src, &import.path)
                        .map(note)?
                        .map(|(dir, _)| (dir, import.path.clone())),
                );
            }
        }
        let bare: Vec<&Import> = imports
            .iter()
            .filter(|import| import.alias.is_none())
            .collect();
        // A guess from the path, checked against the package's own name.
        for import in &bare {
            if !guess_names(&import.path).iter().any(|guess| guess == name) {
                continue;
            }
            match self.locate(src, &import.path) {
                Some(Place::Dir { dir, .. }) => {
                    let actual = self.package_name(&dir);
                    if actual.as_deref().map_or(true, |actual| actual == name) {
                        return Some(Ok((dir, import.path.clone())));
                    }
                }
                Some(other) => return Some(note(other).map(|(dir, _)| (dir, import.path.clone()))),
                None => {}
            }
        }
        // A package called something its path does not say.
        for import in &bare {
            if let Some(Place::Dir { dir, .. }) = self.locate(src, &import.path) {
                if self.package_name(&dir).as_deref() == Some(name) {
                    return Some(Ok((dir, import.path.clone())));
                }
            }
        }
        None
    }

    fn package_name(&self, dir: &Path) -> Option<String> {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                name.ends_with(".go") && !name.ends_with("_test.go")
            })
            .collect();
        paths.sort();
        for path in paths.iter().take(4) {
            if let Some(name) = load(path).and_then(|src| src.package_name()) {
                if name != "main" || paths.len() == 1 {
                    return Some(name);
                }
            }
        }
        None
    }

    /// The import path a package folder is known by.
    fn import_path_of(&self, dir: &Path) -> String {
        if let Some(goroot) = self.graph.goroot() {
            if let Ok(inner) = dir.strip_prefix(goroot.join("src")) {
                return crate::files::slashed(inner);
            }
        }
        if let Some(module) = self.module_of(&dir.join("x.go")) {
            if let Ok(inner) = dir.strip_prefix(&module.dir) {
                let inner = crate::files::slashed(inner);
                return if inner.is_empty() {
                    module.path.clone()
                } else {
                    format!("{}/{inner}", module.path)
                };
            }
        }
        dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    // --- definitions in a package ---------------------------------------------------

    /// What the package in `dir` declares as `name` at its top level.
    fn package_level(&self, dir: &Path, name: &str) -> Vec<Def> {
        let mut out = Vec::new();
        for src in self.package(dir) {
            for decl in named(src.root()) {
                top_level_defs(&src, decl, &mut |def, own| {
                    if own == name {
                        out.push(def);
                    }
                });
            }
            // Go has one of each; the first for this OS is it.
            if !out.is_empty() {
                break;
            }
        }
        out
    }

    /// The universe's names: `len`, `error`, `any`, from `builtin/builtin.go`.
    fn universe(&self, name: &str) -> Vec<Def> {
        let Some(goroot) = self.graph.goroot() else {
            return Vec::new();
        };
        let Some(src) = load(&goroot.join("src/builtin/builtin.go")) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for decl in named(src.root()) {
            top_level_defs(&src, decl, &mut |def, own| {
                if own == name {
                    out.push(def);
                }
            });
        }
        out
    }

    /// The methods declared on the type `name` in the package in `dir`.
    fn methods_of(&self, dir: &Path, name: &str) -> Vec<(Def, Vec<String>)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for src in self.package(dir) {
            for decl in named(src.root()) {
                if decl.kind() != "method_declaration" {
                    continue;
                }
                let Some((owner, params)) = receiver_of(&src, decl) else {
                    continue;
                };
                if owner != name {
                    continue;
                }
                let Some(method) = field(decl, "name") else {
                    continue;
                };
                if !seen.insert(src.of(method).to_string()) {
                    continue;
                }
                out.push((
                    Def {
                        src: src.clone(),
                        name: (method.start_byte(), method.end_byte()),
                        decl: (decl.start_byte(), decl.end_byte()),
                        slot: 0,
                        kind: "method",
                    },
                    params,
                ));
            }
        }
        out
    }

    // --- scopes ------------------------------------------------------------------------

    /// What `name` means at `node`: a local, the package's, an import, the universe's.
    fn lookup(&self, src: &Arc<Source>, node: Node, name: &str) -> Option<Lookup> {
        if let Some(def) = self.local(src, node, name) {
            return Some(Lookup::Defs(vec![def]));
        }
        let own = self.package_level(&src.dir(), name);
        if !own.is_empty() {
            return Some(Lookup::Defs(own));
        }
        if let Some(found) = self.import_named(src, name) {
            return Some(match found {
                Ok((dir, path)) => Lookup::Package(dir, path),
                Err(note) => Lookup::Missing(note),
            });
        }
        // Dot imports bring a package's exported names in.
        for import in imports_of(src) {
            if import.alias.as_deref() != Some(".") {
                continue;
            }
            if let Some(Place::Dir { dir, .. }) = self.locate(src, &import.path) {
                let found = self.package_level(&dir, name);
                if !found.is_empty() {
                    return Some(Lookup::Defs(found));
                }
            }
        }
        let universe = self.universe(name);
        (!universe.is_empty()).then_some(Lookup::Defs(universe))
    }

    /// A name declared inside the function around `node`, before it.
    fn local(&self, src: &Arc<Source>, node: Node, name: &str) -> Option<Def> {
        let at = node.start_byte();
        let mut inner = node;
        for up in ancestors(node) {
            if !self.spend(1) {
                return None;
            }
            match up.kind() {
                "block" | "statement_list" | "expression_case" | "default_case"
                | "communication_case" | "type_case" => {
                    for stmt in named(up).into_iter().rev() {
                        if stmt.start_byte() >= at || stmt.id() == inner.id() {
                            continue;
                        }
                        if let Some(def) = declares(src, stmt, name) {
                            return Some(def);
                        }
                    }
                    if up.kind() == "communication_case" {
                        if let Some(receive) =
                            field(up, "communication").filter(|n| n.kind() == "receive_statement")
                        {
                            if receive.id() != inner.id() {
                                if let Some(def) =
                                    in_list(src, field(receive, "left"), name, receive, "variable")
                                {
                                    return Some(def);
                                }
                            }
                        }
                    }
                    if up.kind() == "type_case" {
                        // `switch v := x.(type)`: `v` has the case's type.
                        if let Some(switch) =
                            up.parent().filter(|n| n.kind() == "type_switch_statement")
                        {
                            if let Some(def) =
                                in_list(src, field(switch, "alias"), name, up, "variable")
                            {
                                return Some(def);
                            }
                        }
                    }
                }
                "if_statement" | "expression_switch_statement" | "type_switch_statement" => {
                    if let Some(init) = field(up, "initializer") {
                        if init.id() != inner.id() && init.end_byte() <= at {
                            if let Some(def) = declares(src, init, name) {
                                return Some(def);
                            }
                        }
                    }
                    if up.kind() == "type_switch_statement" && inner.kind() == "default_case" {
                        if let Some(def) = in_list(src, field(up, "alias"), name, up, "variable") {
                            return Some(def);
                        }
                    }
                }
                "for_statement" => {
                    for child in named(up) {
                        // The clause's own condition and update see its variable.
                        if child.id() == inner.id() && child.kind() != "for_clause" {
                            continue;
                        }
                        match child.kind() {
                            "for_clause" => {
                                if let Some(init) = field(child, "initializer") {
                                    if let Some(def) = declares(src, init, name) {
                                        return Some(def);
                                    }
                                }
                            }
                            "range_clause" if is_define(child) => {
                                if let Some(def) =
                                    in_list(src, field(child, "left"), name, child, "variable")
                                {
                                    return Some(def);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "func_literal" | "function_declaration" | "method_declaration" => {
                    for list in ["parameters", "receiver", "result"] {
                        let Some(list) = field(up, list).filter(|n| n.kind() == "parameter_list")
                        else {
                            continue;
                        };
                        for param in named(list) {
                            for id in fields(param, "name") {
                                if src.of(id) == name {
                                    return Some(Def {
                                        src: src.clone(),
                                        name: (id.start_byte(), id.end_byte()),
                                        decl: (param.start_byte(), param.end_byte()),
                                        slot: 0,
                                        kind: "parameter",
                                    });
                                }
                            }
                        }
                    }
                    if let Some(def) = type_param(src, up, name) {
                        return Some(def);
                    }
                    // A method's receiver names its type's parameters: `func (b *Box[T])`.
                    if up.kind() == "method_declaration" {
                        if let Some(receiver) = field(up, "receiver") {
                            if let Some(id) = find_descendant(receiver, &|n| {
                                n.kind() == "type_identifier"
                                    && n.parent().is_some_and(|p| p.kind() == "type_elem")
                                    && src.of(n) == name
                            }) {
                                return Some(Def {
                                    src: src.clone(),
                                    name: (id.start_byte(), id.end_byte()),
                                    decl: (id.start_byte(), id.end_byte()),
                                    slot: 0,
                                    kind: "type",
                                });
                            }
                        }
                    }
                    if up.kind() != "func_literal" {
                        return None;
                    }
                }
                "type_spec" | "type_alias" => {
                    if let Some(def) = type_param(src, up, name) {
                        return Some(def);
                    }
                }
                "source_file" => return None,
                _ => {}
            }
            inner = up;
        }
        None
    }

    // --- what a name is ----------------------------------------------------------------

    fn what_is(&self, src: &Arc<Source>, byte: usize) -> Option<Lookup> {
        let node = name_at(src, byte)?;
        let parent = node.parent()?;
        let own = src.of(node).to_string();
        match node.kind() {
            "interpreted_string_literal" | "raw_string_literal" => {
                let path = own.trim_matches(|c| c == '"' || c == '`');
                Some(match self.locate(src, path)? {
                    Place::Dir { dir, .. } => Lookup::Package(dir, path.to_string()),
                    Place::Missing(module) => Lookup::Missing(format!(
                        "{module} is not on this machine yet: `go mod download` fetches it."
                    )),
                    Place::NoStd => Lookup::Missing(
                        "Go's standard library is not on this machine: install Go, or set GOROOT."
                            .into(),
                    ),
                })
            }
            "package_identifier" => {
                if parent.kind() == "package_clause" {
                    return None;
                }
                if parent.kind() == "import_spec" {
                    let path = field(parent, "path")?;
                    return self.what_is(src, path.start_byte() + 1);
                }
                self.import_named(src, &own).map(|found| match found {
                    Ok((dir, path)) => Lookup::Package(dir, path),
                    Err(note) => Lookup::Missing(note),
                })
            }
            "field_identifier" => {
                if parent.kind() == "selector_expression" {
                    return self.selector(src, parent, 0);
                }
                None
            }
            "type_identifier" => {
                if is_declaration(node, parent) {
                    return None;
                }
                if parent.kind() == "qualified_type" {
                    let package = field(parent, "package")?;
                    if self.import_named(src, src.of(package)).is_none() {
                        // A value's field the grammar took for a type: `new(entry.StartedAt)`.
                        let owner = match self.lookup(src, package, src.of(package))? {
                            Lookup::Defs(defs) => self.def_type(defs.first()?, 0)?,
                            _ => return None,
                        };
                        return Some(Lookup::Defs(vec![self.member(&owner, &own, 0)?.def]));
                    }
                    return Some(match self.import_named(src, src.of(package))? {
                        Ok((dir, _)) => Lookup::Defs(self.package_level(&dir, &own)),
                        Err(note) => Lookup::Missing(note),
                    });
                }
                self.lookup(src, node, &own)
            }
            "identifier" => {
                if is_declaration(node, parent) {
                    return None;
                }
                // `T{Field: x}`: the struct's field.
                if let Some(owner) = literal_key_owner(node) {
                    if let Some(ty) = self.literal_type(src, owner, 0) {
                        if let Some(member) = self.member(&ty, &own, 0) {
                            return Some(Lookup::Defs(vec![member.def]));
                        }
                    }
                }
                self.lookup(src, node, &own)
            }
            "label_name" => {
                let function = ancestors(node).find(|n| {
                    matches!(
                        n.kind(),
                        "function_declaration" | "method_declaration" | "func_literal"
                    )
                })?;
                let label = find_descendant(function, &|n| {
                    n.kind() == "label_name"
                        && n.parent().is_some_and(|p| p.kind() == "labeled_statement")
                        && src.of(n) == own
                })?;
                if label.id() == node.id() {
                    return None;
                }
                Some(Lookup::Defs(vec![Def {
                    src: src.clone(),
                    name: (label.start_byte(), label.end_byte()),
                    decl: (label.start_byte(), label.end_byte()),
                    slot: 0,
                    kind: "label",
                }]))
            }
            _ => None,
        }
    }

    /// `x.name`: a package's declaration, or a field or method of `x`'s type.
    fn selector(&self, src: &Arc<Source>, sel: Node, depth: u32) -> Option<Lookup> {
        let operand = field(sel, "operand")?;
        let name = src.of(field(sel, "field")?).to_string();
        if let Some(dir) = self.package_operand(src, operand) {
            return Some(match dir {
                Ok(dir) => Lookup::Defs(self.package_level(&dir, &name)),
                Err(note) => Lookup::Missing(note),
            });
        }
        let ty = self.infer(src, operand, depth + 1)?;
        let member = self.member(&ty, &name, 0)?;
        Some(Lookup::Defs(vec![member.def]))
    }

    /// The package an operand names, when it is an import and not a value.
    fn package_operand(&self, src: &Arc<Source>, operand: Node) -> Option<Result<PathBuf, String>> {
        if operand.kind() != "identifier" {
            return None;
        }
        let name = src.of(operand);
        if self.local(src, operand, name).is_some() {
            return None;
        }
        if !self.package_level(&src.dir(), name).is_empty() {
            return None;
        }
        self.import_named(src, name)
            .map(|found| found.map(|(dir, _)| dir))
    }

    // --- types of things ------------------------------------------------------------

    /// The type a type expression stands for.
    fn ty_of_type(&self, src: &Arc<Source>, node: Node, subst: &Subst, depth: u32) -> Option<Ty> {
        if depth > MAX_DEPTH || !self.spend(1) {
            return None;
        }
        Some(match node.kind() {
            // A type argument written where an index could be: `r.Validate[Form]()`.
            "identifier" | "type_identifier" => {
                let name = src.of(node);
                if let Some((_, ty)) = subst.iter().find(|(param, _)| param == name) {
                    return Some(ty.clone());
                }
                if BUILTIN_TYPES.contains(&name) {
                    return Some(Ty::Builtin(name.to_string()));
                }
                if let Some(def) = self.local(src, node, name) {
                    if def.kind == "type" && def.decl == def.name {
                        return Some(Ty::Param(name.to_string()));
                    }
                    if def.kind == "type" {
                        return Some(Ty::Param(name.to_string()));
                    }
                }
                Ty::Named {
                    dir: src.dir(),
                    name: name.to_string(),
                    args: Vec::new(),
                }
            }
            "selector_expression" => {
                let package = field(node, "operand")?;
                let name = field(node, "field")?;
                let (dir, _) = self.import_named(src, src.of(package))?.ok()?;
                Ty::Named {
                    dir,
                    name: src.of(name).to_string(),
                    args: Vec::new(),
                }
            }
            "qualified_type" => {
                let package = field(node, "package")?;
                let name = field(node, "name")?;
                let (dir, _) = self.import_named(src, src.of(package))?.ok()?;
                Ty::Named {
                    dir,
                    name: src.of(name).to_string(),
                    args: Vec::new(),
                }
            }
            "generic_type" => {
                let base = self.ty_of_type(src, field(node, "type")?, subst, depth + 1)?;
                let args: Vec<Ty> = field(node, "type_arguments")
                    .map(|list| {
                        named(list)
                            .into_iter()
                            .filter_map(|elem| {
                                let inner = named(elem).into_iter().next().unwrap_or(elem);
                                self.ty_of_type(src, inner, subst, depth + 1)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                match base {
                    Ty::Named { dir, name, .. } => Ty::Named { dir, name, args },
                    other => other,
                }
            }
            "pointer_type" => Ty::Pointer(Box::new(self.ty_of_type(
                src,
                named(node).into_iter().next()?,
                subst,
                depth + 1,
            )?)),
            // `AsType[*rate.Error]`: a pointer type read as an expression.
            "unary_expression" if field(node, "operator").is_some_and(|op| src.of(op) == "*") => {
                Ty::Pointer(Box::new(self.ty_of_type(
                    src,
                    field(node, "operand")?,
                    subst,
                    depth + 1,
                )?))
            }
            "slice_type" | "array_type" | "implicit_length_array_type" => Ty::Slice(Box::new(
                self.ty_of_type(src, field(node, "element")?, subst, depth + 1)?,
            )),
            "map_type" => Ty::Map(
                Box::new(self.ty_of_type(src, field(node, "key")?, subst, depth + 1)?),
                Box::new(self.ty_of_type(src, field(node, "value")?, subst, depth + 1)?),
            ),
            "channel_type" => Ty::Chan(Box::new(self.ty_of_type(
                src,
                field(node, "value")?,
                subst,
                depth + 1,
            )?)),
            "function_type" => Ty::Func(self.results(src, field(node, "result"), subst, depth + 1)),
            "struct_type" => Ty::Struct(
                src.clone(),
                (node.start_byte(), node.end_byte()),
                subst.clone(),
            ),
            "interface_type" => Ty::Interface(
                src.clone(),
                (node.start_byte(), node.end_byte()),
                subst.clone(),
            ),
            "parenthesized_type" | "type_elem" | "type_constraint" => {
                return self.ty_of_type(src, named(node).into_iter().next()?, subst, depth + 1)
            }
            _ => return None,
        })
    }

    /// A function's declared results.
    fn results(
        &self,
        src: &Arc<Source>,
        result: Option<Node>,
        subst: &Subst,
        depth: u32,
    ) -> Vec<Ty> {
        let Some(result) = result else {
            return Vec::new();
        };
        if result.kind() != "parameter_list" {
            return self
                .ty_of_type(src, result, subst, depth)
                .into_iter()
                .collect();
        }
        let mut out = Vec::new();
        for param in named(result) {
            let Some(ty) = field(param, "type") else {
                continue;
            };
            let count = fields(param, "name").len().max(1);
            let ty = self
                .ty_of_type(src, ty, subst, depth)
                .unwrap_or(Ty::Param("?".into()));
            for _ in 0..count {
                out.push(ty.clone());
            }
        }
        out
    }

    /// What a declared type is underneath: a struct, an interface, a slice.
    fn underlying(&self, ty: &Ty, depth: u32) -> Option<Ty> {
        if depth > MAX_DEPTH {
            return None;
        }
        let Ty::Named { dir, name, args } = ty else {
            return Some(ty.clone());
        };
        if BUILTIN_TYPES.contains(&name.as_str()) {
            return Some(Ty::Builtin(name.clone()));
        }
        let def = self.type_def(dir, name)?;
        let spec = def.src.node_at(def.decl)?;
        let subst = type_params_subst(&def.src, spec, args);
        let inner = self.ty_of_type(&def.src, field(spec, "type")?, &subst, depth + 1)?;
        match inner {
            Ty::Named { .. } => self.underlying(&inner, depth + 1),
            other => Some(other),
        }
    }

    fn type_def(&self, dir: &Path, name: &str) -> Option<Def> {
        self.package_level(dir, name)
            .into_iter()
            .find(|def| def.kind == "type")
            .or_else(|| {
                self.universe(name)
                    .into_iter()
                    .find(|def| def.kind == "type")
            })
    }

    /// The type of what a definition declares, for a value.
    fn def_type(&self, def: &Def, depth: u32) -> Option<Ty> {
        if depth > MAX_DEPTH || !self.spend(1) {
            return None;
        }
        let src = &def.src;
        let decl = src.node_at(def.decl)?;
        let none: Subst = Vec::new();
        match decl.kind() {
            "function_declaration" | "method_declaration" | "func_literal" => Some(Ty::Func(
                self.results(src, field(decl, "result"), &none, depth + 1),
            )),
            "method_elem" => Some(Ty::Func(self.results(
                src,
                field(decl, "result"),
                &none,
                depth + 1,
            ))),
            "parameter_declaration" | "field_declaration" => {
                self.ty_of_type(src, field(decl, "type")?, &none, depth + 1)
            }
            "variadic_parameter_declaration" => Some(Ty::Slice(Box::new(self.ty_of_type(
                src,
                field(decl, "type")?,
                &none,
                depth + 1,
            )?))),
            "var_spec" | "const_spec" => {
                if let Some(ty) = field(decl, "type") {
                    return self.ty_of_type(src, ty, &none, depth + 1);
                }
                let values = field(decl, "value")?;
                self.slot_of(src, values, def.slot, depth)
            }
            "short_var_declaration" => self.slot_of(src, field(decl, "right")?, def.slot, depth),
            "receive_statement" => {
                let right = field(decl, "right")?;
                let ty = self.infer(src, right, depth + 1)?;
                Some(ty)
            }
            "range_clause" => {
                let over = self.infer(src, field(decl, "right")?, depth + 1)?;
                let over = self.strip(&over, depth)?;
                match (over, def.slot) {
                    (Ty::Slice(elem), 1) => Some(*elem),
                    (Ty::Slice(_), _) => Some(Ty::Builtin("int".into())),
                    (Ty::Map(key, _), 0) => Some(*key),
                    (Ty::Map(_, value), _) => Some(*value),
                    (Ty::Chan(elem), _) => Some(*elem),
                    (Ty::Builtin(name), 1) if name == "string" => Some(Ty::Builtin("rune".into())),
                    (Ty::Builtin(name), _) => Some(Ty::Builtin(if name == "string" {
                        "int".into()
                    } else {
                        name
                    })),
                    _ => None,
                }
            }
            // `switch v := x.(type) { case T: … }`: `T` in its case.
            "type_case" => {
                let types = fields(decl, "type");
                if types.len() == 1 {
                    return self.ty_of_type(src, types[0], &none, depth + 1);
                }
                let switch = decl.parent()?;
                self.infer(src, field(switch, "value")?, depth + 1)
            }
            "type_switch_statement" => self.infer(src, field(decl, "value")?, depth + 1),
            _ => None,
        }
    }

    /// The `slot`th value of an expression list: one each, or several results of one call.
    fn slot_of(&self, src: &Arc<Source>, values: Node, slot: usize, depth: u32) -> Option<Ty> {
        let list = named(values);
        if list.len() == 1 && slot > 0 {
            return match self.infer(src, list[0], depth + 1)? {
                Ty::Tuple(all) => all.get(slot).cloned(),
                // `v, ok := m[k]`, `v, ok := x.(T)`, `v, ok := <-ch`.
                _ => Some(Ty::Builtin("bool".into())),
            };
        }
        match self.infer(src, *list.get(slot)?, depth + 1)? {
            Ty::Tuple(all) => all.into_iter().next(),
            ty => Some(ty),
        }
    }

    /// Pointers and declared types seen through, to what can be ranged or indexed.
    fn strip(&self, ty: &Ty, depth: u32) -> Option<Ty> {
        match ty {
            Ty::Pointer(inner) => self.strip(inner, depth + 1),
            Ty::Named { .. } => self.underlying(ty, depth + 1),
            other => Some(other.clone()),
        }
    }

    /// The type of an expression, as far as the code declares it.
    fn infer(&self, src: &Arc<Source>, node: Node, depth: u32) -> Option<Ty> {
        if depth > MAX_DEPTH || !self.spend(1) {
            return None;
        }
        match node.kind() {
            "identifier" => {
                let name = src.of(node);
                match name {
                    "true" | "false" => return Some(Ty::Builtin("bool".into())),
                    "nil" => return None,
                    _ => {}
                }
                match self.lookup(src, node, name)? {
                    Lookup::Defs(defs) => {
                        let def = defs.into_iter().next()?;
                        if def.kind == "type" {
                            return None;
                        }
                        self.def_type(&def, depth + 1)
                    }
                    Lookup::Package(dir, _) => Some(Ty::Package(dir)),
                    Lookup::Missing(_) => None,
                }
            }
            "selector_expression" => {
                let operand = field(node, "operand")?;
                let name = src.of(field(node, "field")?);
                if let Some(dir) = self.package_operand(src, operand) {
                    let def = self.package_level(&dir.ok()?, name).into_iter().next()?;
                    if def.kind == "type" {
                        return None;
                    }
                    return self.def_type(&def, depth + 1);
                }
                let ty = self.infer(src, operand, depth + 1)?;
                self.member(&ty, name, 0)?.ty
            }
            "call_expression" => self.call_result(src, node, depth),
            // `new(entry.StartedAt)`: the grammar reads a value as a type there.
            "qualified_type" => {
                let package = field(node, "package")?;
                let name = src.of(field(node, "name")?);
                if self.import_named(src, src.of(package)).is_some() {
                    return None;
                }
                let owner = match self.lookup(src, package, src.of(package))? {
                    Lookup::Defs(defs) => self.def_type(defs.first()?, depth + 1)?,
                    _ => return None,
                };
                self.member(&owner, name, 0)?.ty
            }
            "composite_literal" => {
                self.ty_of_type(src, field(node, "type")?, &Vec::new(), depth + 1)
            }
            "unary_expression" => {
                let operand = self.infer(src, field(node, "operand")?, depth + 1);
                let operator = field(node, "operator").map(|op| src.of(op)).unwrap_or("");
                match operator {
                    "&" => Some(Ty::Pointer(Box::new(operand?))),
                    "*" => match operand? {
                        Ty::Pointer(inner) => Some(*inner),
                        other => Some(other),
                    },
                    "<-" => match self.strip(&operand?, depth)? {
                        Ty::Chan(elem) => Some(*elem),
                        _ => None,
                    },
                    "!" => Some(Ty::Builtin("bool".into())),
                    _ => operand,
                }
            }
            "parenthesized_expression" => {
                self.infer(src, named(node).into_iter().next()?, depth + 1)
            }
            "type_assertion_expression" => {
                self.ty_of_type(src, field(node, "type")?, &Vec::new(), depth + 1)
            }
            "type_conversion_expression" => self
                .generic_call(src, node, depth)
                .or_else(|| self.ty_of_type(src, field(node, "type")?, &Vec::new(), depth + 1)),
            "index_expression" => {
                let over = self.infer(src, field(node, "operand")?, depth + 1)?;
                match self.strip(&over, depth)? {
                    Ty::Slice(elem) => Some(*elem),
                    Ty::Map(_, value) => Some(*value),
                    Ty::Builtin(name) if name == "string" => Some(Ty::Builtin("byte".into())),
                    _ => None,
                }
            }
            "slice_expression" => self.infer(src, field(node, "operand")?, depth + 1),
            "func_literal" => Some(Ty::Func(self.results(
                src,
                field(node, "result"),
                &Vec::new(),
                depth + 1,
            ))),
            "interpreted_string_literal" | "raw_string_literal" => {
                Some(Ty::Builtin("string".into()))
            }
            "int_literal" => Some(Ty::Builtin("int".into())),
            "float_literal" => Some(Ty::Builtin("float64".into())),
            "rune_literal" => Some(Ty::Builtin("rune".into())),
            "true" | "false" => Some(Ty::Builtin("bool".into())),
            "binary_expression" => {
                let operator = field(node, "operator").map(|op| src.of(op)).unwrap_or("");
                if matches!(
                    operator,
                    "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||"
                ) {
                    Some(Ty::Builtin("bool".into()))
                } else {
                    self.infer(src, field(node, "left")?, depth + 1)
                }
            }
            _ => None,
        }
    }

    /// What a call returns: a conversion's type, a built-in's, or the
    /// function's declared results with its type arguments put in.
    fn call_result(&self, src: &Arc<Source>, call: Node, depth: u32) -> Option<Ty> {
        let callee = field(call, "function")?;
        let args: Vec<Node> = field(call, "arguments").map(named).unwrap_or_default();
        let written: Vec<Node> = field(call, "type_arguments").map(named).unwrap_or_default();
        self.call_parts(src, callee, written, args, depth)
    }

    /// `f[T](x)` read by the grammar as a conversion to a generic type: a
    /// call when `f` is a function.
    fn generic_call(&self, src: &Arc<Source>, conversion: Node, depth: u32) -> Option<Ty> {
        let ty = field(conversion, "type")?;
        if ty.kind() != "generic_type" {
            return None;
        }
        let base = field(ty, "type")?;
        let (def, _) = self.callee_def(src, base, depth)?;
        if !matches!(def.kind, "function" | "method") {
            return None;
        }
        let written: Vec<Node> = field(ty, "type_arguments").map(named).unwrap_or_default();
        let args: Vec<Node> = field(conversion, "operand").into_iter().collect();
        self.call_parts(src, base, written, args, depth)
    }

    fn call_parts(
        &self,
        src: &Arc<Source>,
        callee: Node,
        written: Vec<Node>,
        args: Vec<Node>,
        depth: u32,
    ) -> Option<Ty> {
        // A built-in.
        if callee.kind() == "identifier" && self.local(src, callee, src.of(callee)).is_none() {
            let name = src.of(callee);
            let builtin = self.package_level(&src.dir(), name).is_empty();
            if builtin {
                match name {
                    "new" => {
                        // `new(T)`, or since Go 1.26 `new(expr)`.
                        let arg = *args.first()?;
                        let ty = self
                            .ty_of_type(src, arg, &Vec::new(), depth + 1)
                            .filter(|_| {
                                !matches!(
                                    arg.kind(),
                                    "call_expression"
                                        | "selector_expression"
                                        | "int_literal"
                                        | "interpreted_string_literal"
                                )
                            })
                            .or_else(|| self.infer(src, arg, depth + 1))?;
                        return Some(Ty::Pointer(Box::new(ty)));
                    }
                    "make" => return self.ty_of_type(src, *args.first()?, &Vec::new(), depth + 1),
                    "append" => return self.infer(src, *args.first()?, depth + 1),
                    "len" | "cap" | "copy" => return Some(Ty::Builtin("int".into())),
                    "min" | "max" => return self.infer(src, *args.first()?, depth + 1),
                    "recover" => return Some(Ty::Builtin("any".into())),
                    "string" | "int" | "int64" | "int32" | "float64" | "byte" | "rune" | "uint"
                    | "uint64" | "bool" => return Some(Ty::Builtin(name.into())),
                    _ => {}
                }
            }
        }
        // `[]byte(s)`, `(*T)(x)`: a conversion.
        if matches!(
            callee.kind(),
            "slice_type"
                | "array_type"
                | "map_type"
                | "pointer_type"
                | "parenthesized_type"
                | "channel_type"
        ) {
            return self.ty_of_type(src, callee, &Vec::new(), depth + 1);
        }
        let (def, mut subst) = self.callee_def(src, callee, depth)?;
        if def.kind == "type" {
            // `T(x)`: a conversion to a declared type.
            let ty_node = def.src.node_at(def.name)?;
            return self
                .ty_of_type(&def.src, ty_node, &Vec::new(), depth + 1)
                .or(Some(Ty::Named {
                    dir: def.src.dir(),
                    name: def.src.of(ty_node).to_string(),
                    args: Vec::new(),
                }));
        }
        let decl = def.src.node_at(def.decl)?;
        // A variable holding a function.
        if !matches!(
            decl.kind(),
            "function_declaration" | "method_declaration" | "method_elem"
        ) {
            // `next(r)` with `next web.Handler`: a declared function type.
            let ty = self.def_type(&def, depth + 1)?;
            return match self.strip(&ty, depth)? {
                Ty::Func(results) => one_or_tuple(results),
                _ => None,
            };
        }
        // Type arguments: written (`F[int](…)`), or from an argument whose
        // parameter's type is the parameter itself (`F(x)` with `x T`).
        let declared: Option<Vec<String>> = match field(decl, "type_parameters") {
            Some(params) => Some(
                named(params)
                    .into_iter()
                    .flat_map(|param| fields(param, "name"))
                    .map(|name| def.src.of(name).to_string())
                    .collect(),
            ),
            None => def.src.generic_methods.get(&def.name.0).cloned(),
        };
        if let Some(names) = declared {
            let mut written = written.clone();
            // `r.Validate[Form]()`: a method's type argument reads as an index.
            if written.is_empty() && callee.kind() == "index_expression" {
                written.extend(field(callee, "index"));
            }
            for (at, name) in names.iter().enumerate() {
                if let Some(arg) = written.get(at) {
                    let inner = named(*arg).into_iter().next().unwrap_or(*arg);
                    if let Some(ty) = self.ty_of_type(src, inner, &Vec::new(), depth + 1) {
                        subst.push((name.clone(), ty));
                    }
                }
            }
            if let Some(list) = field(decl, "parameters") {
                let mut index = 0;
                for param in named(list) {
                    let count = fields(param, "name").len().max(1);
                    let ty = field(param, "type");
                    for _ in 0..count {
                        if names
                            .iter()
                            .all(|name| subst.iter().any(|(held, _)| held == name))
                        {
                            break;
                        }
                        if let (Some(ty), Some(arg)) = (ty, args.get(index)) {
                            if let Some(found) = self.infer(src, *arg, depth + 1) {
                                unify(&def.src, ty, &found, &names, &mut subst);
                            }
                        }
                        index += 1;
                    }
                }
            }
        }
        one_or_tuple(self.results(&def.src, field(decl, "result"), &subst, depth + 1))
    }

    /// The function a call goes to, with what its receiver's type parameters stand for.
    fn callee_def(&self, src: &Arc<Source>, callee: Node, depth: u32) -> Option<(Def, Subst)> {
        match callee.kind() {
            "identifier" => match self.lookup(src, callee, src.of(callee))? {
                Lookup::Defs(defs) => Some((defs.into_iter().next()?, Vec::new())),
                _ => None,
            },
            "selector_expression" => {
                let operand = field(callee, "operand")?;
                let name = src.of(field(callee, "field")?);
                if let Some(dir) = self.package_operand(src, operand) {
                    return Some((
                        self.package_level(&dir.ok()?, name).into_iter().next()?,
                        Vec::new(),
                    ));
                }
                let ty = self.infer(src, operand, depth + 1)?;
                let member = self.member_with_subst(&ty, name, 0)?;
                Some((member.0.def, member.1))
            }
            "parenthesized_expression" => {
                self.callee_def(src, named(callee).into_iter().next()?, depth + 1)
            }
            "index_expression" => self.callee_def(src, field(callee, "operand")?, depth + 1),
            "generic_type" => {
                let ty = field(callee, "type")?;
                self.callee_def(src, ty, depth + 1)
            }
            "qualified_type" => {
                let package = field(callee, "package")?;
                let (dir, _) = self.import_named(src, src.of(package))?.ok()?;
                let name = src.of(field(callee, "name")?);
                Some((
                    self.package_level(&dir, name).into_iter().next()?,
                    Vec::new(),
                ))
            }
            "type_identifier" => match self.lookup(src, callee, src.of(callee))? {
                Lookup::Defs(defs) => Some((defs.into_iter().next()?, Vec::new())),
                _ => None,
            },
            _ => None,
        }
    }

    /// The type a composite literal's braces are, for `{Key: …}` inside it.
    fn literal_type(&self, src: &Arc<Source>, literal_value: Node, depth: u32) -> Option<Ty> {
        if depth > 6 {
            return None;
        }
        let parent = literal_value.parent()?;
        match parent.kind() {
            "composite_literal" => self.ty_of_type(src, field(parent, "type")?, &Vec::new(), 0),
            // `[]T{{A: 1}}` and `map[K]T{"k": {A: 1}}`: the element's type.
            "literal_element" => {
                let holder = parent.parent()?;
                let (outer_value, is_key) = if holder.kind() == "keyed_element" {
                    (
                        holder.parent()?,
                        field(holder, "key").is_some_and(|key| key.id() == parent.id()),
                    )
                } else {
                    (holder, false)
                };
                let outer = self.literal_type(src, outer_value, depth + 1)?;
                match self.strip(&outer, 0)? {
                    Ty::Slice(elem) => Some(strip_pointer(*elem)),
                    Ty::Map(key, value) => Some(strip_pointer(if is_key { *key } else { *value })),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    // --- members -----------------------------------------------------------------------

    fn member(&self, ty: &Ty, name: &str, depth: u32) -> Option<Member> {
        self.member_with_subst(ty, name, depth)
            .map(|(member, _)| member)
    }

    /// A field or method of a type, and what the type's parameters stand for
    /// in it (a method's results are written with the receiver's names).
    fn member_with_subst(&self, ty: &Ty, name: &str, depth: u32) -> Option<(Member, Subst)> {
        self.members(ty, depth, Some(name)).into_iter().next()
    }

    /// The fields and methods of a type: its own methods, then its struct's
    /// fields, then what its embedded fields bring, or an interface's methods.
    fn members(&self, ty: &Ty, depth: u32, only: Option<&str>) -> Vec<(Member, Subst)> {
        let mut out: Vec<(Member, Subst)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        self.collect_members(ty, depth, only, true, false, &mut out, &mut seen);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_members(
        &self,
        ty: &Ty,
        depth: u32,
        only: Option<&str>,
        methods: bool,
        promoted: bool,
        out: &mut Vec<(Member, Subst)>,
        seen: &mut HashSet<String>,
    ) {
        if depth > 5 || !self.spend(1) {
            return;
        }
        let done = |out: &Vec<(Member, Subst)>| only.is_some() && !out.is_empty();
        match ty {
            Ty::Pointer(inner) => {
                self.collect_members(inner, depth, only, methods, promoted, out, seen)
            }
            Ty::Named { dir, name, args } => {
                let Some(def) = self.type_def(dir, name) else {
                    return;
                };
                let Some(spec) = def.src.node_at(def.decl) else {
                    return;
                };
                if spec.kind() == "type_alias" {
                    if let Some(target) = field(spec, "type") {
                        let subst = type_params_subst(&def.src, spec, args);
                        if let Some(target) = self.ty_of_type(&def.src, target, &subst, 0) {
                            self.collect_members(
                                &target,
                                depth + 1,
                                only,
                                methods,
                                promoted,
                                out,
                                seen,
                            );
                        }
                    }
                    return;
                }
                if methods {
                    for (method, params) in self.methods_of(dir, name) {
                        let own = method
                            .src
                            .of(method.src.node_at(method.name).unwrap_or(method.src.root()))
                            .to_string();
                        if only.is_some_and(|only| only != own) || !seen.insert(own) {
                            continue;
                        }
                        let subst: Subst =
                            params.iter().cloned().zip(args.iter().cloned()).collect();
                        let ty = method.src.node_at(method.decl).map(|decl| {
                            Ty::Func(self.results(&method.src, field(decl, "result"), &subst, 1))
                        });
                        out.push((
                            Member {
                                def: method,
                                ty,
                                owner: name.clone(),
                                promoted,
                            },
                            subst,
                        ));
                        if done(out) {
                            return;
                        }
                    }
                }
                let subst = type_params_subst(&def.src, spec, args);
                let Some(inner) = field(spec, "type") else {
                    return;
                };
                let Some(under) = self.ty_of_type(&def.src, inner, &subst, 0) else {
                    return;
                };
                match under {
                    // `type X Y`: Y's fields, not its methods.
                    Ty::Named { .. } => {
                        self.collect_members(&under, depth + 1, only, false, promoted, out, seen)
                    }
                    Ty::Struct(..) | Ty::Interface(..) => {
                        self.collect_written(&under, name, depth, only, promoted, out, seen)
                    }
                    _ => {}
                }
            }
            Ty::Struct(..) | Ty::Interface(..) => {
                self.collect_written(ty, "struct", depth, only, promoted, out, seen)
            }
            // `err.Error()`: `error` is an interface in the universe.
            Ty::Builtin(name) if name == "error" => {
                if let Some(def) = self
                    .universe(name)
                    .into_iter()
                    .find(|def| def.kind == "type")
                {
                    let named = Ty::Named {
                        dir: def.src.dir(),
                        name: name.clone(),
                        args: Vec::new(),
                    };
                    self.collect_members(&named, depth + 1, only, methods, promoted, out, seen);
                }
            }
            _ => {}
        }
    }

    /// The fields of a struct, or the methods of an interface, written out.
    #[allow(clippy::too_many_arguments)]
    fn collect_written(
        &self,
        ty: &Ty,
        owner: &str,
        depth: u32,
        only: Option<&str>,
        promoted: bool,
        out: &mut Vec<(Member, Subst)>,
        seen: &mut HashSet<String>,
    ) {
        let (src, range, subst, is_struct) = match ty {
            Ty::Struct(src, range, subst) => (src, *range, subst, true),
            Ty::Interface(src, range, subst) => (src, *range, subst, false),
            _ => return,
        };
        let Some(node) = src.node_at(range) else {
            return;
        };
        let mut embedded: Vec<Ty> = Vec::new();
        let items: Vec<Node> = if is_struct {
            named(node)
                .into_iter()
                .filter(|n| n.kind() == "field_declaration_list")
                .flat_map(named)
                .filter(|n| n.kind() == "field_declaration")
                .collect()
        } else {
            named(node)
        };
        for item in items {
            let names = fields(item, "name");
            match item.kind() {
                "field_declaration" if names.is_empty() => {
                    if let Some(ty) =
                        field(item, "type").and_then(|ty| self.ty_of_type(src, ty, subst, 0))
                    {
                        // An embedded field is a field too, by its type's name.
                        let type_node = field(item, "type");
                        let ty_name = match &ty {
                            Ty::Named { name, .. } => Some(name.clone()),
                            Ty::Pointer(inner) => match inner.as_ref() {
                                Ty::Named { name, .. } => Some(name.clone()),
                                _ => None,
                            },
                            _ => None,
                        };
                        if let (Some(ty_name), Some(type_node)) = (ty_name, type_node) {
                            if only.map_or(true, |only| only == ty_name)
                                && seen.insert(ty_name.clone())
                            {
                                let at = find_descendant(type_node, &|n| {
                                    n.kind() == "type_identifier" && src.of(n) == ty_name
                                })
                                .unwrap_or(type_node);
                                out.push((
                                    Member {
                                        def: Def {
                                            src: src.clone(),
                                            name: (at.start_byte(), at.end_byte()),
                                            decl: (item.start_byte(), item.end_byte()),
                                            slot: 0,
                                            kind: "property",
                                        },
                                        ty: Some(ty.clone()),
                                        owner: owner.to_string(),
                                        promoted,
                                    },
                                    subst.clone(),
                                ));
                            }
                        }
                        embedded.push(ty);
                    }
                }
                "field_declaration" => {
                    let ty = field(item, "type").and_then(|ty| self.ty_of_type(src, ty, subst, 0));
                    for (slot, id) in names.into_iter().enumerate() {
                        let own = src.of(id).to_string();
                        if only.is_some_and(|only| only != own) || !seen.insert(own) {
                            continue;
                        }
                        out.push((
                            Member {
                                def: Def {
                                    src: src.clone(),
                                    name: (id.start_byte(), id.end_byte()),
                                    decl: (item.start_byte(), item.end_byte()),
                                    slot,
                                    kind: "property",
                                },
                                ty: ty.clone(),
                                owner: owner.to_string(),
                                promoted,
                            },
                            subst.clone(),
                        ));
                    }
                }
                "method_elem" => {
                    let Some(id) = field(item, "name") else {
                        continue;
                    };
                    let own = src.of(id).to_string();
                    if only.is_some_and(|only| only != own) || !seen.insert(own) {
                        continue;
                    }
                    let ty = Ty::Func(self.results(src, field(item, "result"), subst, 0));
                    out.push((
                        Member {
                            def: Def {
                                src: src.clone(),
                                name: (id.start_byte(), id.end_byte()),
                                decl: (item.start_byte(), item.end_byte()),
                                slot: 0,
                                kind: "method",
                            },
                            ty: Some(ty),
                            owner: owner.to_string(),
                            promoted,
                        },
                        subst.clone(),
                    ));
                }
                "type_elem" => {
                    if let Some(ty) = named(item)
                        .into_iter()
                        .next()
                        .and_then(|ty| self.ty_of_type(src, ty, subst, 0))
                    {
                        embedded.push(ty);
                    }
                }
                _ => {}
            }
            if only.is_some() && !out.is_empty() {
                return;
            }
        }
        for ty in embedded {
            self.collect_members(&ty, depth + 1, only, true, true, out, seen);
            if only.is_some() && !out.is_empty() {
                return;
            }
        }
    }

    // --- answers -----------------------------------------------------------------------

    fn jump(&self, def: &Def) -> Option<Jump> {
        let (line, column) = def.src.position(def.name.0);
        let path = self.graph.window_path(&def.src.path)?;
        Some(Jump {
            text: def.src.line_text(line),
            dependency: gomod::is_virtual(&path) || crate::files::in_dependency(&path),
            path,
            line,
            column,
            kind: def.kind,
            note: None,
        })
    }

    /// The file a package is introduced in: `doc.go`, one named after the
    /// package, or the first.
    fn package_file(&self, dir: &Path) -> Option<Arc<Source>> {
        let files = self.package(dir);
        let name = self.package_name(dir).unwrap_or_default();
        let pick = files
            .iter()
            .find(|src| src.path.file_name().is_some_and(|n| n == "doc.go"))
            .or_else(|| {
                files.iter().find(|src| {
                    src.path
                        .file_stem()
                        .is_some_and(|n| n.to_string_lossy() == name)
                })
            })
            .or_else(|| files.iter().find(|src| !package_doc(src).is_empty()))
            .or(files.first())?;
        Some(pick.clone())
    }

    fn jump_to_package(&self, dir: &Path) -> Option<Jump> {
        let src = self.package_file(dir)?;
        let clause = named(src.root())
            .into_iter()
            .find(|n| n.kind() == "package_clause")?;
        let at = named(clause).into_iter().next().unwrap_or(clause);
        let (line, column) = src.position(at.start_byte());
        let path = self.graph.window_path(&src.path)?;
        Some(Jump {
            text: src.line_text(line),
            dependency: gomod::is_virtual(&path) || crate::files::in_dependency(&path),
            path,
            line,
            column,
            kind: "namespace",
            note: None,
        })
    }

    fn answer(&self, found: Lookup) -> Answer {
        match found {
            Lookup::Defs(defs) => Answer {
                targets: defs.iter().filter_map(|def| self.jump(def)).collect(),
                ..Answer::default()
            },
            Lookup::Package(dir, _) => Answer {
                targets: self.jump_to_package(&dir).into_iter().collect(),
                ..Answer::default()
            },
            Lookup::Missing(note) => Answer {
                note: Some(note),
                ..Answer::default()
            },
        }
    }

    /// A type as Go writes it, packages named as seen from `here`.
    fn render(&self, ty: &Ty, here: &Path) -> String {
        match ty {
            Ty::Named { dir, name, args } => {
                let mut out = String::new();
                if dir != here && !BUILTIN_TYPES.contains(&name.as_str()) {
                    if let Some(package) = self.package_name(dir) {
                        if package != "builtin" {
                            out.push_str(&package);
                            out.push('.');
                        }
                    }
                }
                out.push_str(name);
                if !args.is_empty() {
                    let inner: Vec<String> =
                        args.iter().map(|arg| self.render(arg, here)).collect();
                    out.push_str(&format!("[{}]", inner.join(", ")));
                }
                out
            }
            Ty::Builtin(name) | Ty::Param(name) => name.clone(),
            Ty::Pointer(inner) => format!("*{}", self.render(inner, here)),
            Ty::Slice(inner) => format!("[]{}", self.render(inner, here)),
            Ty::Map(key, value) => format!(
                "map[{}]{}",
                self.render(key, here),
                self.render(value, here)
            ),
            Ty::Chan(inner) => format!("chan {}", self.render(inner, here)),
            Ty::Func(results) => match results.len() {
                0 => "func(…)".into(),
                1 => format!("func(…) {}", self.render(&results[0], here)),
                _ => format!(
                    "func(…) ({})",
                    results
                        .iter()
                        .map(|r| self.render(r, here))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            },
            Ty::Tuple(all) => format!(
                "({})",
                all.iter()
                    .map(|r| self.render(r, here))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Ty::Struct(..) => "struct{…}".into(),
            Ty::Interface(..) => "interface{…}".into(),
            Ty::Package(dir) => format!("package {}", self.package_name(dir).unwrap_or_default()),
        }
    }

    /// The hover for a definition, `ty` being what is known of its type.
    fn info_for(&self, def: &Def, count: u32, owner: Option<&str>) -> Option<Info> {
        let src = &def.src;
        let decl = src.node_at(def.decl)?;
        let name = src.of(src.node_at(def.name)?).to_string();
        let here = self.current.dir();
        let (line, _) = src.position(def.name.0);
        let path = self.graph.window_path(&src.path)?;
        let package = self.package_name(&src.dir()).unwrap_or_default();
        let import = self.import_path_of(&src.dir());
        let squash = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let typed = |ty: Option<Ty>| ty.map(|ty| self.render(&ty, &here));
        let (kind, signature, container): (&'static str, String, String) = match decl.kind() {
            "function_declaration" | "method_declaration" => {
                let end = field(decl, "body")
                    .map(|body| body.start_byte())
                    .unwrap_or(decl.end_byte());
                let header = src.text[decl.start_byte()..end].trim_end().to_string();
                let kind = if decl.kind() == "method_declaration" {
                    "method"
                } else {
                    "function"
                };
                let container = match receiver_of(src, decl) {
                    Some((owner, _)) => format!("{package}.{owner}"),
                    None => import.clone(),
                };
                (kind, header, container)
            }
            "type_spec" | "type_alias" => {
                let text = src.of(decl);
                let body = if text.lines().count() <= 24 {
                    text.to_string()
                } else {
                    let cut = text.find('{').map(|at| &text[..=at]).unwrap_or(text);
                    format!("{cut} … }}")
                };
                let kind = match field(decl, "type").map(|t| t.kind()) {
                    Some("struct_type") => "class",
                    Some("interface_type") => "interface",
                    _ => "type",
                };
                (kind, format!("type {body}"), import.clone())
            }
            "var_spec" | "const_spec" => {
                let word = if decl.kind() == "var_spec" {
                    "var"
                } else {
                    "const"
                };
                let declared = field(decl, "type").is_some();
                let shown = if declared || decl.kind() == "const_spec" {
                    let text = squash(src.of(decl));
                    if fields(decl, "name").len() > 1
                        || decl.kind() == "const_spec" && field(decl, "value").is_none()
                    {
                        match typed(self.def_type(def, 0)) {
                            Some(ty) => format!("{word} {name} {ty}"),
                            None => format!("{word} {text}"),
                        }
                    } else {
                        format!("{word} {text}")
                    }
                } else {
                    match typed(self.def_type(def, 0)) {
                        Some(ty) => format!("{word} {name} {ty}"),
                        None => format!("{word} {}", squash(src.of(decl))),
                    }
                };
                let kind = if word == "const" {
                    "constant"
                } else {
                    "variable"
                };
                let local = ancestors(decl).any(|n| matches!(n.kind(), "block" | "func_literal"));
                (
                    kind,
                    shown,
                    if local { String::new() } else { import.clone() },
                )
            }
            "field_declaration" => {
                let ty = field(decl, "type")
                    .map(|t| squash(src.of(t)))
                    .unwrap_or_default();
                let tag = field(decl, "tag")
                    .map(|t| format!(" {}", src.of(t)))
                    .unwrap_or_default();
                let shown = if fields(decl, "name").is_empty() {
                    format!("{ty}{tag}")
                } else {
                    format!("{name} {ty}{tag}")
                };
                (
                    "property",
                    shown,
                    owner.map(|o| format!("{package}.{o}")).unwrap_or_default(),
                )
            }
            "method_elem" => (
                "method",
                squash(src.of(decl)),
                owner.map(|o| format!("{package}.{o}")).unwrap_or_default(),
            ),
            "parameter_declaration" | "variadic_parameter_declaration" => {
                let ty = field(decl, "type")
                    .map(|t| squash(src.of(t)))
                    .unwrap_or_default();
                let dots = if decl.kind() == "variadic_parameter_declaration" {
                    "..."
                } else {
                    ""
                };
                ("parameter", format!("{name} {dots}{ty}"), String::new())
            }
            "label_name" => ("label", format!("{name}:"), String::new()),
            _ => {
                // `:=`, `range`, a type switch, a receive: the type worked out.
                let shown = match typed(self.def_type(def, 0)) {
                    Some(ty) => format!("var {name} {ty}"),
                    None => format!("var {name}"),
                };
                ("variable", shown, String::new())
            }
        };
        let doc = match decl.kind() {
            "parameter_declaration"
            | "variadic_parameter_declaration"
            | "short_var_declaration"
            | "range_clause"
            | "type_case"
            | "receive_statement" => String::new(),
            _ => doc_of(src, decl),
        };
        Some(Info {
            name,
            kind,
            path,
            line,
            signature,
            doc,
            container,
            count,
        })
    }

    fn package_info(&self, dir: &Path, import: &str) -> Option<Info> {
        let src = self.package_file(dir)?;
        let name = src.package_name()?;
        let clause = named(src.root())
            .into_iter()
            .find(|n| n.kind() == "package_clause")?;
        let (line, _) = src.position(clause.start_byte());
        Some(Info {
            signature: format!("package {name}"),
            doc: package_doc(&src),
            container: if import.is_empty() {
                self.import_path_of(dir)
            } else {
                import.to_string()
            },
            path: self.graph.window_path(&src.path)?,
            line,
            name,
            kind: "namespace",
            count: 1,
        })
    }
}

/// What a name was found to be.
enum Lookup {
    Defs(Vec<Def>),
    /// An imported package: its folder and import path.
    Package(PathBuf, String),
    /// Something to say instead: a module not downloaded.
    Missing(String),
}

/// Binds the type parameters `names` that a parameter's written type holds
/// to what the argument's type has in their place: `*Factory[M]` against
/// `*Factory[User]` binds `M`.
fn unify(src: &Source, written: Node, ty: &Ty, names: &[String], subst: &mut Subst) {
    match written.kind() {
        "type_identifier" | "identifier" => {
            let name = src.of(written);
            if names.iter().any(|held| held == name) && !subst.iter().any(|(held, _)| held == name)
            {
                subst.push((name.to_string(), ty.clone()));
            }
        }
        "pointer_type" => {
            if let (Some(inner), Ty::Pointer(of)) = (named(written).into_iter().next(), ty) {
                unify(src, inner, of, names, subst);
            }
        }
        "slice_type" | "array_type" | "implicit_length_array_type" => {
            if let (Some(element), Ty::Slice(of)) = (field(written, "element"), ty) {
                unify(src, element, of, names, subst);
            }
        }
        "map_type" => {
            if let (Some(key), Some(value), Ty::Map(k, v)) =
                (field(written, "key"), field(written, "value"), ty)
            {
                unify(src, key, k, names, subst);
                unify(src, value, v, names, subst);
            }
        }
        "channel_type" => {
            if let (Some(value), Ty::Chan(of)) = (field(written, "value"), ty) {
                unify(src, value, of, names, subst);
            }
        }
        "generic_type" => {
            if let (Some(list), Ty::Named { args, .. }) = (field(written, "type_arguments"), ty) {
                for (elem, arg) in named(list).into_iter().zip(args) {
                    let inner = named(elem).into_iter().next().unwrap_or(elem);
                    unify(src, inner, arg, names, subst);
                }
            }
        }
        "function_type" => {
            if let (Some(result), Ty::Func(results)) = (field(written, "result"), ty) {
                if result.kind() == "parameter_list" {
                    let written: Vec<Node> = named(result)
                        .into_iter()
                        .filter_map(|p| field(p, "type"))
                        .collect();
                    for (one, of) in written.into_iter().zip(results) {
                        unify(src, one, of, names, subst);
                    }
                } else if let Some(first) = results.first() {
                    unify(src, result, first, names, subst);
                }
            }
        }
        "parenthesized_type" => {
            if let Some(inner) = named(written).into_iter().next() {
                unify(src, inner, ty, names, subst);
            }
        }
        _ => {}
    }
}

fn one_or_tuple(mut results: Vec<Ty>) -> Option<Ty> {
    match results.len() {
        0 => None,
        1 => results.pop(),
        _ => Some(Ty::Tuple(results)),
    }
}

fn strip_pointer(ty: Ty) -> Ty {
    match ty {
        Ty::Pointer(inner) => *inner,
        other => other,
    }
}

/// The type parameters of a declaration bound to `args`, in order.
fn type_params_subst(src: &Source, spec: Node, args: &[Ty]) -> Subst {
    let Some(params) = field(spec, "type_parameters") else {
        return Vec::new();
    };
    named(params)
        .into_iter()
        .flat_map(|param| fields(param, "name"))
        .map(|name| src.of(name).to_string())
        .zip(args.iter().cloned())
        .collect()
}

/// A type parameter of a declaration called `name`.
fn type_param(src: &Arc<Source>, decl: Node, name: &str) -> Option<Def> {
    let params = field(decl, "type_parameters")?;
    for param in named(params) {
        for id in fields(param, "name") {
            if src.of(id) == name {
                return Some(Def {
                    src: src.clone(),
                    name: (id.start_byte(), id.end_byte()),
                    decl: (id.start_byte(), id.end_byte()),
                    slot: 0,
                    kind: "type",
                });
            }
        }
    }
    None
}

/// `(type name, its type parameters' names)` of a method's receiver.
fn receiver_of(src: &Source, method: Node) -> Option<(String, Vec<String>)> {
    let receiver = field(method, "receiver")?;
    let param = named(receiver).into_iter().next()?;
    let mut ty = field(param, "type")?;
    while matches!(ty.kind(), "pointer_type" | "parenthesized_type") {
        ty = named(ty).into_iter().next()?;
    }
    match ty.kind() {
        "type_identifier" => Some((src.of(ty).to_string(), Vec::new())),
        "generic_type" => {
            let base = field(ty, "type")?;
            let params = field(ty, "type_arguments")
                .map(|list| {
                    named(list)
                        .into_iter()
                        .map(|elem| src.of(elem).trim().to_string())
                        .collect()
                })
                .unwrap_or_default();
            Some((src.of(base).to_string(), params))
        }
        _ => None,
    }
}

/// Calls `found` with each name a top-level declaration gives the package.
fn top_level_defs(src: &Arc<Source>, decl: Node, found: &mut dyn FnMut(Def, &str)) {
    let mut push = |id: Node, holder: Node, slot: usize, kind: &'static str| {
        let def = Def {
            src: src.clone(),
            name: (id.start_byte(), id.end_byte()),
            decl: (holder.start_byte(), holder.end_byte()),
            slot,
            kind,
        };
        found(def, src.of(id));
    };
    match decl.kind() {
        "function_declaration" => {
            if let Some(id) = field(decl, "name") {
                push(id, decl, 0, "function");
            }
        }
        "type_declaration" => {
            for spec in named(decl) {
                if matches!(spec.kind(), "type_spec" | "type_alias") {
                    if let Some(id) = field(spec, "name") {
                        push(id, spec, 0, "type");
                    }
                }
            }
        }
        "var_declaration" | "const_declaration" => {
            let kind = if decl.kind() == "var_declaration" {
                "variable"
            } else {
                "constant"
            };
            let mut specs = Vec::new();
            for child in named(decl) {
                match child.kind() {
                    "var_spec" | "const_spec" => specs.push(child),
                    "var_spec_list" => specs.extend(named(child)),
                    _ => {}
                }
            }
            for spec in specs {
                for (slot, id) in fields(spec, "name").into_iter().enumerate() {
                    push(id, spec, slot, kind);
                }
            }
        }
        _ => {}
    }
}

/// A statement that declares `name`: `:=`, `var`, `const`, `type`.
fn declares(src: &Arc<Source>, stmt: Node, name: &str) -> Option<Def> {
    match stmt.kind() {
        "short_var_declaration" => in_list(src, field(stmt, "left"), name, stmt, "variable"),
        "var_declaration" | "const_declaration" | "type_declaration" => {
            let mut out = None;
            top_level_defs(src, stmt, &mut |def, own| {
                if own == name && out.is_none() {
                    out = Some(def);
                }
            });
            out
        }
        "labeled_statement" => None,
        _ => None,
    }
}

/// `name` among the identifiers of an expression list, declared by `holder`.
fn in_list(
    src: &Arc<Source>,
    list: Option<Node>,
    name: &str,
    holder: Node,
    kind: &'static str,
) -> Option<Def> {
    let list = list?;
    for (slot, id) in named(list).into_iter().enumerate() {
        if id.kind() == "identifier" && src.of(id) == name {
            return Some(Def {
                src: src.clone(),
                name: (id.start_byte(), id.end_byte()),
                decl: (holder.start_byte(), holder.end_byte()),
                slot,
                kind,
            });
        }
    }
    None
}

fn find_descendant<'t>(node: Node<'t>, wanted: &dyn Fn(Node) -> bool) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(at) = stack.pop() {
        if wanted(at) {
            return Some(at);
        }
        let children: Vec<Node> = at.named_children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    None
}

/// The name node at a byte, or just before it (a caret at a name's end).
fn name_at(src: &Source, byte: usize) -> Option<Node<'_>> {
    const NAMES: &[&str] = &[
        "identifier",
        "field_identifier",
        "type_identifier",
        "package_identifier",
        "label_name",
        "interpreted_string_literal",
        "raw_string_literal",
    ];
    for at in [byte, byte.saturating_sub(1)] {
        let Some(mut node) = src.root().descendant_for_byte_range(at, at) else {
            continue;
        };
        if matches!(
            node.kind(),
            "interpreted_string_literal_content" | "raw_string_literal_content" | "\""
        ) {
            node = node.parent()?;
        }
        if NAMES.contains(&node.kind()) {
            if node.kind().ends_with("string_literal")
                && !node.parent().is_some_and(|p| p.kind() == "import_spec")
            {
                return None;
            }
            return Some(node);
        }
    }
    None
}

/// Whether a name is the one its declaration gives: ⌘-click there lists usages.
fn is_declaration(node: Node, parent: Node) -> bool {
    let is_field = |name: &str| field(parent, name).is_some_and(|n| n.id() == node.id());
    match parent.kind() {
        "function_declaration"
        | "method_declaration"
        | "type_spec"
        | "type_alias"
        | "method_elem" => is_field("name"),
        "parameter_declaration"
        | "variadic_parameter_declaration"
        | "var_spec"
        | "const_spec"
        | "field_declaration"
        | "type_parameter_declaration" => {
            fields(parent, "name").iter().any(|n| n.id() == node.id())
        }
        "expression_list" => {
            let Some(holder) = parent.parent() else {
                return false;
            };
            let left = field(holder, "left").is_some_and(|left| left.id() == parent.id());
            match holder.kind() {
                "short_var_declaration" => left,
                "range_clause" | "receive_statement" => left && is_define(holder),
                "type_switch_statement" => {
                    field(holder, "alias").is_some_and(|alias| alias.id() == parent.id())
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Whether a `range` or receive declares with `:=`.
fn is_define(node: Node) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|child| child.kind() == ":=");
    found
}

/// For an identifier that is the key of `T{Key: …}`, the literal's braces.
fn literal_key_owner(node: Node) -> Option<Node> {
    let element = node.parent().filter(|p| p.kind() == "literal_element")?;
    let keyed = element.parent().filter(|p| p.kind() == "keyed_element")?;
    let key = field(keyed, "key").or_else(|| named(keyed).into_iter().next())?;
    if key.id() != element.id() {
        return None;
    }
    keyed.parent().filter(|p| p.kind() == "literal_value")
}

/// The `//` lines right above a declaration (above its `type`/`var` keyword
/// when it is the only one), markers stripped, and a field's trailing comment.
fn doc_of(src: &Source, decl: Node) -> String {
    let mut holder = decl;
    if matches!(
        decl.kind(),
        "type_spec" | "type_alias" | "var_spec" | "const_spec"
    ) {
        if let Some(parent) = decl.parent() {
            if matches!(
                parent.kind(),
                "type_declaration" | "var_declaration" | "const_declaration"
            ) && named(parent)
                .iter()
                .filter(|n| n.kind() != "comment")
                .count()
                == 1
            {
                holder = parent;
            }
        }
    }
    let mut lines: Vec<String> = Vec::new();
    let mut at = holder.prev_sibling();
    let mut expect_row = holder.start_position().row;
    while let Some(comment) = at {
        if comment.kind() != "comment" || comment.end_position().row + 1 != expect_row {
            break;
        }
        let text = src.of(comment);
        if let Some(body) = text.strip_prefix("//") {
            if body.starts_with("go:") || body.starts_with("nolint") {
                expect_row = comment.start_position().row;
                at = comment.prev_sibling();
                continue;
            }
            lines.push(
                body.strip_prefix(' ')
                    .unwrap_or(body)
                    .trim_end()
                    .to_string(),
            );
        } else {
            let body = text.trim_start_matches("/*").trim_end_matches("*/");
            for line in body.lines().rev() {
                lines.push(line.trim().to_string());
            }
        }
        expect_row = comment.start_position().row;
        at = comment.prev_sibling();
    }
    lines.reverse();
    if lines.is_empty()
        && matches!(
            decl.kind(),
            "field_declaration" | "method_elem" | "const_spec" | "var_spec"
        )
    {
        // `Name string // what it is`.
        if let Some(next) = decl.next_sibling() {
            if next.kind() == "comment" && next.start_position().row == decl.end_position().row {
                let text = src.of(next).trim_start_matches("//").trim();
                lines.push(text.to_string());
            }
        }
    }
    lines.join("\n").trim().to_string()
}

/// The comment over a file's `package` line.
fn package_doc(src: &Source) -> String {
    named(src.root())
        .into_iter()
        .find(|n| n.kind() == "package_clause")
        .map(|clause| doc_of(src, clause))
        .unwrap_or_default()
}

/// The file asked about: its real path, and the editor's copy parsed.
fn open(root: &Path, path: &str, text: Option<&str>) -> Option<(Arc<Graph>, Arc<Source>)> {
    if !path.to_ascii_lowercase().ends_with(".go") {
        return None;
    }
    let real = crate::files::resolve(root, path, true).ok()?;
    let graph = gomod::graph(root);
    let source = match text {
        Some(text) => Arc::new(Source::new(real, text.to_string())?),
        None => load(&real)?,
    };
    Some((graph, source))
}

// --- the commands ------------------------------------------------------------------------

/// Where ⌘-click on the Go name at `offset` (UTF-16) goes. `None` leaves it to
/// the index (a definition's own name, or anything this cannot follow).
pub fn definition(root: &Path, path: &str, offset: u32, text: Option<&str>) -> Option<Answer> {
    let (graph, src) = open(root, path, text)?;
    let byte = utf16_to_byte(&src.text, offset);
    let engine = Engine::new(graph, src.clone());
    let found = engine.what_is(&src, byte)?;
    let answer = engine.answer(found);
    (!answer.targets.is_empty() || answer.note.is_some()).then_some(answer)
}

/// The hover for the Go name at `offset` (UTF-16): a declaration's header
/// and doc, or a variable's type as far as the code says it.
pub fn quick_info(root: &Path, path: &str, offset: u32, text: Option<&str>) -> Option<Info> {
    let (graph, src) = open(root, path, text)?;
    let byte = utf16_to_byte(&src.text, offset);
    let engine = Engine::new(graph, src.clone());
    let node = name_at(&src, byte)?;
    let parent = node.parent()?;
    // A declaration's own name: what it declares, from here.
    if is_declaration(node, parent) {
        let def = own_def(&src, node, parent)?;
        let owner = owner_of(&src, parent);
        return engine.info_for(&def, 1, owner.as_deref());
    }
    match engine.what_is(&src, byte)? {
        Lookup::Defs(defs) => {
            let def = defs.first()?;
            let decl = def.src.node_at(def.decl)?;
            let owner = owner_of(&def.src, decl);
            engine.info_for(def, defs.len() as u32, owner.as_deref())
        }
        Lookup::Package(dir, import) => engine.package_info(&dir, &import),
        Lookup::Missing(_) => None,
    }
}

/// A declaration's own name as a definition.
fn own_def(src: &Arc<Source>, node: Node, parent: Node) -> Option<Def> {
    let mut holder = parent;
    let mut slot = 0;
    if parent.kind() == "expression_list" {
        holder = parent.parent()?;
        slot = named(parent)
            .iter()
            .position(|n| n.id() == node.id())
            .unwrap_or(0);
        // A type switch's variable: the case around the caret is not known here.
    } else if matches!(
        parent.kind(),
        "var_spec" | "const_spec" | "field_declaration"
    ) {
        slot = fields(parent, "name")
            .iter()
            .position(|n| n.id() == node.id())
            .unwrap_or(0);
    }
    let kind = match holder.kind() {
        "function_declaration" => "function",
        "method_declaration" | "method_elem" => "method",
        "type_spec" | "type_alias" => "type",
        "field_declaration" => "property",
        "const_spec" => "constant",
        "parameter_declaration" | "variadic_parameter_declaration" => "parameter",
        _ => "variable",
    };
    Some(Def {
        src: src.clone(),
        name: (node.start_byte(), node.end_byte()),
        decl: (holder.start_byte(), holder.end_byte()),
        slot,
        kind,
    })
}

/// The struct or interface a field or method declaration is in, by name.
fn owner_of(src: &Source, decl: Node) -> Option<String> {
    if !matches!(decl.kind(), "field_declaration" | "method_elem") {
        return None;
    }
    let spec = ancestors(decl).find(|n| matches!(n.kind(), "type_spec" | "type_alias"))?;
    Some(src.of(field(spec, "name")?).to_string())
}

/// What can follow the `.` before the caret: `(receiver, access, from, items)`.
/// A package's exported names, or a value's fields and methods.
pub fn members(
    root: &Path,
    path: &str,
    offset: u32,
    text: &str,
) -> Option<(String, &'static str, u32, Vec<MemberItem>)> {
    let byte = utf16_to_byte(text, offset);
    let mut start = byte;
    while let Some(c) = text[..start].chars().next_back() {
        if !(c.is_alphanumeric() || c == '_') {
            break;
        }
        start -= c.len_utf8();
    }
    let mut end = byte;
    while let Some(c) = text[end..].chars().next() {
        if !(c.is_alphanumeric() || c == '_') {
            break;
        }
        end += c.len_utf8();
    }
    if !text[..start].ends_with('.') {
        return None;
    }
    // A placeholder where the name is being typed, so `x.` parses as a selector.
    const HOLE: &str = "gitnoobHole";
    let patched = format!("{}{HOLE}{}", &text[..start], &text[end..]);
    let (graph, src) = open(root, path, Some(&patched))?;
    let engine = Engine::new(graph, src.clone());
    let hole = src
        .root()
        .descendant_for_byte_range(start, start + HOLE.len())?;
    let selector = std::iter::once(hole)
        .chain(ancestors(hole))
        .find(|n| n.kind() == "selector_expression" || n.kind() == "qualified_type")?;
    let from = utf16_at(text, start);
    let here = src.dir();
    if selector.kind() == "qualified_type" {
        let package = field(selector, "package")?;
        let (dir, _) = engine.import_named(&src, src.of(package))?.ok()?;
        let items = engine.package_items(&dir, true);
        return Some((src.of(package).to_string(), "static", from, items));
    }
    let operand = field(selector, "operand")?;
    if let Some(dir) = engine.package_operand(&src, operand) {
        let items = engine.package_items(&dir.ok()?, false);
        return Some((src.of(operand).to_string(), "static", from, items));
    }
    let ty = engine.infer(&src, operand, 0)?;
    let receiver = engine.render(&ty, &here);
    let same_package = |def: &Def| def.src.dir() == here;
    let items = engine
        .members(&ty, 0, None)
        .into_iter()
        .filter(|(member, _)| {
            let name = member.def.src.of(member
                .def
                .src
                .node_at(member.def.name)
                .unwrap_or(member.def.src.root()));
            exported(name) || same_package(&member.def)
        })
        .filter_map(|(member, _)| engine.member_item(&member, &here))
        .collect();
    Some((receiver, "instance", from, items))
}

impl Engine {
    fn member_item(&self, member: &Member, here: &Path) -> Option<MemberItem> {
        let src = &member.def.src;
        let name = src.of(src.node_at(member.def.name)?).to_string();
        let decl = src.node_at(member.def.decl)?;
        let squash = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let signature = match decl.kind() {
            "method_declaration" | "method_elem" => {
                let params = field(decl, "parameters")
                    .map(|p| squash(src.of(p)))
                    .unwrap_or_default();
                let result = field(decl, "result")
                    .map(|r| format!(" {}", squash(src.of(r))))
                    .unwrap_or_default();
                Some(format!("{params}{result}"))
            }
            "field_declaration" => member.ty.as_ref().map(|ty| self.render(ty, here)),
            _ => None,
        };
        let doc = doc_of(src, decl);
        Some(MemberItem {
            name: name.clone(),
            kind: if member.def.kind == "method" {
                "method"
            } else {
                "property"
            },
            is_static: false,
            visibility: if exported(&name) { "public" } else { "private" },
            signature,
            summary: doc
                .lines()
                .next()
                .map(str::to_string)
                .filter(|line| !line.is_empty()),
            class: member.owner.clone(),
            inherited: member.promoted,
        })
    }

    /// A package's exported names, for the list after `pkg.`.
    fn package_items(&self, dir: &Path, types_only: bool) -> Vec<MemberItem> {
        let package = self.package_name(dir).unwrap_or_default();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let squash = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        for src in self.package(dir) {
            for decl in named(src.root()) {
                top_level_defs(&src, decl, &mut |def, own| {
                    if !exported(own) || !seen.insert(own.to_string()) {
                        return;
                    }
                    let Some(node) = src.node_at(def.decl) else {
                        return;
                    };
                    let (kind, signature) = match node.kind() {
                        "function_declaration" => {
                            if types_only {
                                return;
                            }
                            let params = field(node, "parameters")
                                .map(|p| squash(src.of(p)))
                                .unwrap_or_default();
                            let result = field(node, "result")
                                .map(|r| format!(" {}", squash(src.of(r))))
                                .unwrap_or_default();
                            ("function", Some(format!("{params}{result}")))
                        }
                        "type_spec" | "type_alias" => match field(node, "type").map(|t| t.kind()) {
                            Some("struct_type") => ("class", None),
                            Some("interface_type") => ("type", Some("interface".to_string())),
                            _ => ("type", field(node, "type").map(|t| squash(src.of(t)))),
                        },
                        "const_spec" => {
                            if types_only {
                                return;
                            }
                            ("constant", field(node, "type").map(|t| squash(src.of(t))))
                        }
                        _ => {
                            if types_only {
                                return;
                            }
                            ("property", field(node, "type").map(|t| squash(src.of(t))))
                        }
                    };
                    let doc = doc_of(&src, node);
                    out.push(MemberItem {
                        name: own.to_string(),
                        kind,
                        is_static: true,
                        visibility: "public",
                        signature,
                        summary: doc
                            .lines()
                            .next()
                            .map(str::to_string)
                            .filter(|line| !line.is_empty()),
                        class: package.clone(),
                        inherited: false,
                    });
                });
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

/// The names in scope at `offset`: locals and parameters, the package's
/// declarations, the imports, and the universe's.
pub fn names(root: &Path, path: &str, offset: u32, text: &str) -> Vec<NameItem> {
    let Some((graph, src)) = open(root, path, Some(text)) else {
        return Vec::new();
    };
    let byte = utf16_to_byte(&src.text, offset);
    let engine = Engine::new(graph, src.clone());
    let mut out: Vec<NameItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |out: &mut Vec<NameItem>, name: &str, kind: &'static str, detail: String| {
        if !name.is_empty() && name != "_" && seen.insert(name.to_string()) {
            out.push(NameItem {
                name: name.to_string(),
                kind,
                detail,
            });
        }
    };
    // Locals: every declaration above the caret in the blocks around it.
    if let Some(node) = src
        .root()
        .descendant_for_byte_range(byte.saturating_sub(1), byte)
    {
        for up in std::iter::once(node).chain(ancestors(node)) {
            match up.kind() {
                "block" | "statement_list" | "expression_case" | "default_case" | "type_case"
                | "communication_case" => {
                    for stmt in named(up).into_iter().rev() {
                        if stmt.end_byte() > byte {
                            continue;
                        }
                        match stmt.kind() {
                            "short_var_declaration" => {
                                if let Some(left) = field(stmt, "left") {
                                    for id in named(left) {
                                        push(&mut out, src.of(id), "variable", "local".into());
                                    }
                                }
                            }
                            "var_declaration" | "const_declaration" | "type_declaration" => {
                                top_level_defs(&src, stmt, &mut |def, own| {
                                    let kind = if def.kind == "type" {
                                        "type"
                                    } else if def.kind == "constant" {
                                        "constant"
                                    } else {
                                        "variable"
                                    };
                                    push(&mut out, own, kind, "local".into());
                                });
                            }
                            _ => {}
                        }
                    }
                }
                "for_statement"
                | "if_statement"
                | "expression_switch_statement"
                | "type_switch_statement" => {
                    for child in named(up) {
                        let left = match child.kind() {
                            "range_clause" => field(child, "left"),
                            "for_clause" => {
                                field(child, "initializer").and_then(|init| field(init, "left"))
                            }
                            "short_var_declaration" => field(child, "left"),
                            "expression_list" if up.kind() == "type_switch_statement" => {
                                Some(child)
                            }
                            _ => None,
                        };
                        if let Some(left) = left {
                            for id in named(left) {
                                push(&mut out, src.of(id), "variable", "local".into());
                            }
                        }
                    }
                }
                "func_literal" | "function_declaration" | "method_declaration" => {
                    for list in ["receiver", "parameters", "result"] {
                        let Some(list) = field(up, list).filter(|n| n.kind() == "parameter_list")
                        else {
                            continue;
                        };
                        for param in named(list) {
                            for id in fields(param, "name") {
                                push(&mut out, src.of(id), "variable", "parameter".into());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // The package's own names.
    for file in engine.package(&src.dir()) {
        let window = engine.graph.window_path(&file.path).unwrap_or_default();
        for decl in named(file.root()) {
            top_level_defs(&file, decl, &mut |def, own| {
                let kind = match def.kind {
                    "function" => "function",
                    "type" => "class",
                    "constant" => "constant",
                    _ => "variable",
                };
                push(&mut out, own, kind, window.clone());
            });
        }
    }
    for import in imports_of(&src) {
        if import.alias.as_deref() == Some("_") || import.alias.as_deref() == Some(".") {
            continue;
        }
        let name = match &import.alias {
            Some(alias) => alias.clone(),
            None => match engine.locate(&src, &import.path) {
                Some(Place::Dir { dir, .. }) => engine
                    .package_name(&dir)
                    .unwrap_or_else(|| guess_names(&import.path).pop().unwrap_or_default()),
                _ => guess_names(&import.path).pop().unwrap_or_default(),
            },
        };
        let _ = import.range;
        push(&mut out, &name, "namespace", import.path.clone());
    }
    out
}

/// Drops every file parsed in the work tree, for a project that was closed.
pub fn forget(root: &Path) {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if let Ok(mut all) = cache().lock() {
        all.retain(|path, _| !path.starts_with(&root));
    }
}

/// The type a Go method's receiver is, for the symbol search (`Server.Handle`).
pub fn receiver_owner(node: Node, source: &str) -> Option<String> {
    let method = std::iter::once(node)
        .chain(ancestors(node))
        .find(|n| n.kind() == "method_declaration")?;
    let receiver = field(method, "receiver")?;
    let param = named(receiver).into_iter().next()?;
    let mut ty = field(param, "type")?;
    while matches!(ty.kind(), "pointer_type" | "parenthesized_type") {
        ty = named(ty).into_iter().next()?;
    }
    if ty.kind() == "generic_type" {
        ty = field(ty, "type")?;
    }
    source.get(ty.byte_range()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_package_names_from_paths() {
        assert!(guess_names("github.com/redis/go-redis/v9").contains(&"redis".to_string()));
        assert!(guess_names("gopkg.in/yaml.v3").contains(&"yaml".to_string()));
        assert!(guess_names("net/http").contains(&"http".to_string()));
    }
}
