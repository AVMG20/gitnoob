//! Rust, read the way the compiler finds names, as far as the code says it
//! plainly: ⌘-click, the hover, and autocomplete for `.rs` files.
//!
//! The symbol index (`symbols.rs`) knows Rust by name only. This module knows
//! where a name comes from instead:
//!
//! - Modules: `mod foo;` is `foo.rs` or `foo/mod.rs` (or its `#[path]`), an
//!   inline `mod foo { }` is the block, and a file's own module path is
//!   worked out upward from it through the files that declare it.
//! - Paths: `crate::`, `self::`, `super::`, the module's items, its `use`
//!   lines (nested `{…}` groups, `as` renames, `*` globs, `pub use`
//!   re-exports), the crate's dependencies by the names their code uses
//!   (`cargo.rs` finds where cargo put them), and the standard prelude.
//! - Types and their members: `Type::assoc` and `value.method()` look in the
//!   `impl` blocks of the type, first in its own file, then in its crate and
//!   the workspace's crates, then in the traits it implements. A value's
//!   type is what the code declares: a parameter's type, `let x: T`, `T { }`,
//!   a call's declared return type (`-> Self` keeps the type it was called
//!   on), `?` and `unwrap()` on `Result` and `Option`, a field's type.
//!   Generic parameters stand for their bounds. Anything else is unknown, and
//!   the caller falls back to the index by name.
//!
//! Files are parsed once and kept until they change; a crate's whole list of
//! `impl` blocks and macros is read the first time something needs it.
//! Every lookup has a budget, so a glob cycle or a huge crate cannot hang a
//! click.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use serde::Serialize;
use tree_sitter::{Node, Parser, Tree};

use crate::cargo::{self, Graph, Package};
use crate::deps::{byte_at_utf16, utf16_at, Jump};

/// Files bigger than this are not read: generated tables, bindings.
const MAX_SOURCE: u64 = 2 * 1024 * 1024;
/// How many module lookups one question may make.
const BUDGET: u32 = 4000;
/// How deep a chain of types (calls, fields, `?`) is followed.
const MAX_DEPTH: u32 = 12;
/// How many crates' `impl` and macro lists are kept.
const MAX_CRATE_INDEXES: usize = 48;

// --- parsed files ------------------------------------------------------------

/// One file, parsed.
pub struct Source {
    pub path: PathBuf,
    pub text: String,
    tree: Tree,
    starts: Vec<usize>,
}

impl Source {
    fn new(path: PathBuf, text: String) -> Option<Source> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .ok()?;
        let tree = parser.parse(&text, None)?;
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

    /// The node at a range, found again from the tree.
    fn node_at(&self, range: (usize, usize)) -> Option<Node<'_>> {
        let mut node = self.root().descendant_for_byte_range(range.0, range.1)?;
        while node.byte_range() != (range.0..range.1) {
            node = node.parent()?;
        }
        Some(node)
    }
}

type Stamp = (u64, Option<SystemTime>);

/// Parsed files kept between questions, the least recently used going first.
/// A tree-sitter tree takes 25 to 50 times the memory of its text (measured
/// on Rust and Go code), so the bound is on text bytes. Shared with gonav.rs.
pub(crate) struct Kept<T> {
    budget: usize,
    held: HashMap<PathBuf, (Stamp, Arc<T>, usize, u64)>,
    total: usize,
    tick: u64,
}

impl<T> Kept<T> {
    pub(crate) fn new(budget: usize) -> Self {
        Kept {
            budget,
            held: HashMap::new(),
            total: 0,
            tick: 0,
        }
    }

    fn get(&mut self, path: &Path, stamp: &Stamp) -> Option<Arc<T>> {
        self.tick += 1;
        let entry = self.held.get_mut(path)?;
        if entry.0 != *stamp {
            return None;
        }
        entry.3 = self.tick;
        Some(entry.1.clone())
    }

    fn put(&mut self, path: PathBuf, stamp: Stamp, value: Arc<T>, size: usize) {
        // One file this big would push out everything else.
        if size > self.budget / 4 {
            return;
        }
        self.tick += 1;
        if let Some(old) = self.held.insert(path, (stamp, value, size, self.tick)) {
            self.total -= old.2;
        }
        self.total += size;
        if self.total <= self.budget {
            return;
        }
        let mut by_age: Vec<(u64, PathBuf)> = self
            .held
            .iter()
            .map(|(path, entry)| (entry.3, path.clone()))
            .collect();
        by_age.sort_unstable();
        for (_, path) in by_age {
            if self.total <= self.budget * 3 / 4 {
                break;
            }
            if let Some(gone) = self.held.remove(&path) {
                self.total -= gone.2;
            }
        }
    }

    /// Drops the files under a folder: a project that was closed.
    pub(crate) fn forget_under(&mut self, root: &Path) {
        let total = &mut self.total;
        self.held.retain(|path, entry| {
            let keep = !path.starts_with(root);
            if !keep {
                *total -= entry.2;
            }
            keep
        });
    }

    #[cfg(test)]
    fn total(&self) -> usize {
        self.total
    }
}

/// A file from disk, parsed by `parse`, or the copy kept from before if it
/// has not changed. With `keep` false a fresh parse is not kept: a crate's
/// whole index is read once and would push out the files in use.
pub(crate) fn load_kept<T>(
    cache: &Mutex<Kept<T>>,
    path: &Path,
    keep: bool,
    parse: impl FnOnce(PathBuf, String) -> Option<T>,
) -> Option<Arc<T>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SOURCE {
        return None;
    }
    let stamp = (meta.len(), meta.modified().ok());
    if let Some(held) = cache.lock().ok()?.get(path, &stamp) {
        return Some(held);
    }
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    let size = text.len();
    let value = Arc::new(parse(path.to_path_buf(), text)?);
    if keep {
        if let Ok(mut all) = cache.lock() {
            all.put(path.to_path_buf(), stamp, value.clone(), size);
        }
    }
    Some(value)
}

/// About 75 MB of trees for Rust.
const KEPT_TEXT: usize = 3 * 1024 * 1024;

fn cache() -> &'static Mutex<Kept<Source>> {
    static ALL: OnceLock<Mutex<Kept<Source>>> = OnceLock::new();
    ALL.get_or_init(|| Mutex::new(Kept::new(KEPT_TEXT)))
}

/// A file from disk, parsed, or the copy parsed before if it has not changed.
fn load(path: &Path) -> Option<Arc<Source>> {
    load_kept(cache(), path, true, Source::new)
}

/// [`load`] without keeping a fresh parse.
fn load_once(path: &Path) -> Option<Arc<Source>> {
    load_kept(cache(), path, false, Source::new)
}

// --- helpers on the tree -------------------------------------------------------

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

fn ancestors(node: Node) -> impl Iterator<Item = Node> {
    std::iter::successors(node.parent(), |n| n.parent())
}

const ITEM_KINDS: &[&str] = &[
    "function_item",
    "function_signature_item",
    "struct_item",
    "enum_item",
    "union_item",
    "trait_item",
    "type_item",
    "const_item",
    "static_item",
    "macro_definition",
    "mod_item",
    "associated_type",
];

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "function_item" | "function_signature_item" => "function",
        "struct_item" => "struct",
        "enum_item" => "enum",
        "union_item" => "union",
        "trait_item" => "trait",
        "type_item" | "associated_type" => "type",
        "const_item" => "constant",
        "static_item" => "static",
        "macro_definition" => "macro",
        "mod_item" => "module",
        "enum_variant" => "variant",
        "field_declaration" => "field",
        _ => "other",
    }
}

/// Attributes and doc comments right above a node, nearest first.
fn leading<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut at = node.prev_sibling();
    while let Some(sibling) = at {
        match sibling.kind() {
            "attribute_item" | "line_comment" | "block_comment" => out.push(sibling),
            _ => break,
        }
        at = sibling.prev_sibling();
    }
    out
}

/// `#[path = "x.rs"]` on a `mod` line.
fn path_attribute(node: Node, src: &Source) -> Option<String> {
    for one in leading(node) {
        if one.kind() != "attribute_item" {
            continue;
        }
        let text = src.of(one);
        let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        if let Some(rest) = squeezed.strip_prefix("#[path=\"") {
            return rest.split('"').next().map(str::to_string);
        }
    }
    None
}

// --- modules -------------------------------------------------------------------

/// One crate: a root file and the package it belongs to.
#[derive(Debug)]
struct Krate {
    root: PathBuf,
    pkg: Option<Arc<Package>>,
}

impl Krate {
    fn name(&self) -> String {
        self.pkg
            .as_ref()
            .map(|pkg| pkg.crate_name())
            .unwrap_or_else(|| "crate".into())
    }
}

/// A module: where its items are written, and where its `mod x;` files are.
#[derive(Clone, Debug)]
struct Module {
    krate: Arc<Krate>,
    /// From the crate root.
    path: Vec<String>,
    file: PathBuf,
    /// Inline `mod a { mod b { } }` names inside `file`, from its top.
    inline: Vec<String>,
    dir: PathBuf,
}

impl Module {
    fn key(&self) -> ModuleKey {
        (self.file.clone(), self.inline.clone())
    }

    fn same(&self, other: &Module) -> bool {
        self.file == other.file && self.inline == other.inline
    }

    /// `laravel::config::database`.
    fn display(&self) -> String {
        let mut parts = vec![self.krate.name()];
        parts.extend(self.path.iter().cloned());
        parts.join("::")
    }
}

/// An item somewhere: what it is, and where its node is.
#[derive(Clone, Debug)]
struct Item {
    module: Module,
    /// `function`, `struct`, `method`, `variant`, `field`, `constant`…
    kind: &'static str,
    name: String,
    /// The whole node, and its name.
    range: (usize, usize),
    name_range: (usize, usize),
    /// For a method or an associated item: the `impl` or `trait` block.
    owner: Option<(usize, usize)>,
}

impl Item {
    fn same(&self, other: &Item) -> bool {
        self.module.file == other.module.file && self.range == other.range
    }

    fn is_type(&self) -> bool {
        matches!(self.kind, "struct" | "enum" | "union" | "trait" | "type")
    }
}

/// What a path can mean.
#[derive(Clone, Debug)]
enum Def {
    Module(Module),
    Item(Item),
    /// A primitive type, such as `str` or `u8`.
    Prim(String),
}

/// A type, as far as it is known: an item with its type arguments, the
/// traits a generic parameter or `dyn`/`impl` stands for, or a primitive.
#[derive(Clone, Debug)]
enum Ty {
    Item(Item, Vec<Ty>),
    Traits(Vec<Item>),
    Prim(String),
}

impl Ty {
    fn name(&self) -> String {
        match self {
            Ty::Item(item, args) if args.is_empty() => item.name.clone(),
            Ty::Item(item, args) => format!(
                "{}<{}>",
                item.name,
                args.iter().map(Ty::name).collect::<Vec<_>>().join(", ")
            ),
            Ty::Traits(traits) => format!(
                "impl {}",
                traits
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" + ")
            ),
            Ty::Prim(name) => name.clone(),
        }
    }
}

/// One `use` line, flattened: `use a::{b as c, d::*}` is two of these.
#[derive(Clone, Debug)]
struct UseEntry {
    /// The name it brings in; `None` for a glob.
    alias: Option<String>,
    path: Vec<String>,
}

fn path_segments(node: Node, src: &Source, out: &mut Vec<String>) {
    match node.kind() {
        "scoped_identifier" | "scoped_type_identifier" => {
            if let Some(path) = field(node, "path") {
                path_segments(path, src, out);
            }
            if let Some(name) = field(node, "name") {
                out.push(src.of(name).to_string());
            }
        }
        "generic_type" => {
            if let Some(inner) = field(node, "type") {
                path_segments(inner, src, out);
            }
        }
        "bracketed_type" => {
            // `<T as Trait>::f`: the trait is where `f` is.
            if let Some(qualified) = named(node)
                .into_iter()
                .find(|n| n.kind() == "qualified_type")
            {
                if let Some(alias) = field(qualified, "alias") {
                    path_segments(alias, src, out);
                    return;
                }
            }
            if let Some(inner) = named(node).first() {
                path_segments(*inner, src, out);
            }
        }
        "generic_type_with_turbofish" => {
            if let Some(inner) = field(node, "type") {
                path_segments(inner, src, out);
            }
        }
        _ => out.push(src.of(node).to_string()),
    }
}

fn uses_of(node: Node, src: &Source) -> Vec<UseEntry> {
    let mut out = Vec::new();
    if let Some(argument) = field(node, "argument") {
        flatten_use(argument, src, &[], &mut out);
    }
    out
}

fn flatten_use(node: Node, src: &Source, prefix: &[String], out: &mut Vec<UseEntry>) {
    let with = |extra: &[String]| -> Vec<String> {
        let mut all = prefix.to_vec();
        all.extend(extra.iter().cloned());
        all
    };
    match node.kind() {
        "use_as_clause" => {
            let mut path = Vec::new();
            if let Some(inner) = field(node, "path") {
                path_segments(inner, src, &mut path);
            }
            let alias = field(node, "alias").map(|a| src.of(a).to_string());
            let full = with(&path);
            // `use foo::{self as bar}`.
            let full = if full.last().is_some_and(|last| last == "self") {
                full[..full.len() - 1].to_vec()
            } else {
                full
            };
            if alias.as_deref() != Some("_") {
                out.push(UseEntry { alias, path: full });
            }
        }
        "use_list" => {
            for child in named(node) {
                flatten_use(child, src, prefix, out);
            }
        }
        "scoped_use_list" => {
            let mut path = Vec::new();
            if let Some(inner) = field(node, "path") {
                path_segments(inner, src, &mut path);
            }
            let full = with(&path);
            if let Some(list) = field(node, "list") {
                flatten_use(list, src, &full, out);
            }
        }
        "use_wildcard" => {
            let mut path = Vec::new();
            if let Some(inner) = named(node).first() {
                path_segments(*inner, src, &mut path);
            }
            out.push(UseEntry {
                alias: None,
                path: with(&path),
            });
        }
        "self" if !prefix.is_empty() => out.push(UseEntry {
            alias: prefix.last().cloned(),
            path: prefix.to_vec(),
        }),
        _ => {
            let mut path = Vec::new();
            path_segments(node, src, &mut path);
            let full = with(&path);
            if let Some(last) = full.last().cloned() {
                out.push(UseEntry {
                    alias: Some(last),
                    path: full,
                });
            }
        }
    }
}

/// The segments of a `use` path up to the one at `node`, for a click on a
/// segment of a `use` line.
fn use_prefix_at(node: Node, src: &Source) -> Option<Vec<String>> {
    // Up to the use declaration, collecting what is before the node.
    let declaration = ancestors(node).find(|n| n.kind() == "use_declaration")?;
    let argument = field(declaration, "argument")?;
    let mut out = Vec::new();
    find_in_use(argument, node, src, &mut Vec::new(), &mut out).then_some(out)
}

fn find_in_use(
    node: Node,
    target: Node,
    src: &Source,
    prefix: &mut Vec<String>,
    out: &mut Vec<String>,
) -> bool {
    if !(node.start_byte() <= target.start_byte() && target.end_byte() <= node.end_byte()) {
        return false;
    }
    match node.kind() {
        "scoped_use_list" => {
            if let Some(path) = field(node, "path") {
                if path.start_byte() <= target.start_byte() && target.end_byte() <= path.end_byte()
                {
                    return find_in_use(path, target, src, prefix, out);
                }
                let mut segs = Vec::new();
                path_segments(path, src, &mut segs);
                let before = prefix.len();
                prefix.extend(segs);
                let found = field(node, "list")
                    .is_some_and(|list| find_in_use(list, target, src, prefix, out));
                prefix.truncate(before);
                return found;
            }
            false
        }
        "use_list" => named(node)
            .into_iter()
            .any(|child| find_in_use(child, target, src, prefix, out)),
        "use_as_clause" => {
            if let Some(path) = field(node, "path") {
                return find_in_use(path, target, src, prefix, out);
            }
            false
        }
        "use_wildcard" => named(node)
            .first()
            .is_some_and(|inner| find_in_use(*inner, target, src, prefix, out)),
        "scoped_identifier" => {
            if let Some(path) = field(node, "path") {
                if path.start_byte() <= target.start_byte() && target.end_byte() <= path.end_byte()
                {
                    return find_in_use(path, target, src, prefix, out);
                }
            }
            out.extend(prefix.iter().cloned());
            path_segments(node, src, out);
            true
        }
        "self" => {
            out.extend(prefix.iter().cloned());
            if out.is_empty() {
                out.push("self".into());
            }
            true
        }
        _ => {
            out.extend(prefix.iter().cloned());
            out.push(src.of(node).to_string());
            true
        }
    }
}

// --- the engine ------------------------------------------------------------------

/// What one question needs: the package graph, the editor's copy of the file
/// it is about, and how much work it has left.
struct Engine {
    graph: Arc<Graph>,
    overlay: Option<Arc<Source>>,
    budget: Cell<u32>,
    roots: RefCell<HashMap<PathBuf, Module>>,
    /// Lookups under way, so a `use` that names itself ends.
    active: RefCell<HashSet<(PathBuf, Vec<String>, String)>>,
    /// Crate indexes this question has checked already.
    checked: RefCell<HashMap<PathBuf, Arc<CrateIndex>>>,
    /// The `use` lines and items inside the functions and blocks around the
    /// spot asked about, by name, for the module they are in.
    block: RefCell<Option<BlockScope>>,
    /// The files this question read, so it never parses one twice whatever
    /// the shared cache let go of.
    files: RefCell<HashMap<PathBuf, Arc<Source>>>,
}

/// A module by its file and the inline modules inside it.
type ModuleKey = (PathBuf, Vec<String>);

/// What the blocks around a spot bring in, for the module they are in.
type BlockScope = (ModuleKey, Vec<(String, BlockName)>);

/// An `impl` block: the module it is written in and its byte range.
type ImplAt = (Module, (usize, usize));

/// A name a block brings in: a `use` path, or an item written in it.
#[derive(Clone, Debug)]
enum BlockName {
    Use(Vec<String>),
    Item(Item),
}

/// A crate's `impl` blocks and macros, read from every file of it.
struct CrateIndex {
    impls: HashMap<String, Vec<ImplAt>>,
    macros: HashMap<String, Vec<Item>>,
    stamps: Vec<(PathBuf, Stamp)>,
    local: bool,
}

fn indexes() -> &'static Mutex<HashMap<PathBuf, Arc<CrateIndex>>> {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<CrateIndex>>>> = OnceLock::new();
    ALL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn stamp(path: &Path) -> Stamp {
    std::fs::metadata(path)
        .map(|meta| (meta.len(), meta.modified().ok()))
        .unwrap_or((0, None))
}

/// The standard prelude and the names every crate has without a `use`.
const PRELUDE: &[(&str, &str)] = &[
    ("Option", "core::option::Option"),
    ("Some", "core::option::Option::Some"),
    ("None", "core::option::Option::None"),
    ("Result", "core::result::Result"),
    ("Ok", "core::result::Result::Ok"),
    ("Err", "core::result::Result::Err"),
    ("Vec", "alloc::vec::Vec"),
    ("String", "alloc::string::String"),
    ("ToString", "alloc::string::ToString"),
    ("Box", "alloc::boxed::Box"),
    ("ToOwned", "alloc::borrow::ToOwned"),
    ("Clone", "core::clone::Clone"),
    ("Copy", "core::marker::Copy"),
    ("Send", "core::marker::Send"),
    ("Sync", "core::marker::Sync"),
    ("Sized", "core::marker::Sized"),
    ("Unpin", "core::marker::Unpin"),
    ("Drop", "core::ops::Drop"),
    ("Fn", "core::ops::Fn"),
    ("FnMut", "core::ops::FnMut"),
    ("FnOnce", "core::ops::FnOnce"),
    ("Iterator", "core::iter::Iterator"),
    ("IntoIterator", "core::iter::IntoIterator"),
    ("DoubleEndedIterator", "core::iter::DoubleEndedIterator"),
    ("ExactSizeIterator", "core::iter::ExactSizeIterator"),
    ("Extend", "core::iter::Extend"),
    ("FromIterator", "core::iter::FromIterator"),
    ("Default", "core::default::Default"),
    ("Eq", "core::cmp::Eq"),
    ("PartialEq", "core::cmp::PartialEq"),
    ("Ord", "core::cmp::Ord"),
    ("PartialOrd", "core::cmp::PartialOrd"),
    ("AsRef", "core::convert::AsRef"),
    ("AsMut", "core::convert::AsMut"),
    ("Into", "core::convert::Into"),
    ("From", "core::convert::From"),
    ("TryFrom", "core::convert::TryFrom"),
    ("TryInto", "core::convert::TryInto"),
    ("Debug", "core::fmt::Debug"),
    ("Hash", "core::hash::Hash"),
    ("drop", "core::mem::drop"),
];

/// Where the standard library's macros are written.
const STD_MACRO_FILES: &[(&str, &str)] = &[
    ("std", "src/macros.rs"),
    ("alloc", "src/macros.rs"),
    ("core", "src/macros/mod.rs"),
];

/// The standard library's macros, for saying its source is missing.
const STD_MACROS: &[&str] = &[
    "println",
    "print",
    "eprintln",
    "eprint",
    "format",
    "vec",
    "panic",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "write",
    "writeln",
    "matches",
    "todo",
    "unimplemented",
    "unreachable",
    "dbg",
    "format_args",
    "concat",
    "stringify",
    "include_str",
    "include_bytes",
    "env",
    "cfg",
    "line",
    "file",
    "column",
    "thread_local",
];

/// Attributes the compiler itself knows: nothing to go to.
const BUILTIN_ATTRIBUTES: &[&str] = &[
    "derive",
    "cfg",
    "cfg_attr",
    "test",
    "allow",
    "warn",
    "deny",
    "forbid",
    "expect",
    "inline",
    "cold",
    "must_use",
    "deprecated",
    "doc",
    "path",
    "macro_export",
    "macro_use",
    "repr",
    "non_exhaustive",
    "track_caller",
    "no_mangle",
    "link",
    "export_name",
    "ignore",
    "should_panic",
    "automatically_derived",
    "rustfmt",
    "clippy",
    "feature",
    "used",
    "proc_macro",
    "proc_macro_derive",
    "proc_macro_attribute",
    "global_allocator",
    "target_feature",
    "unsafe",
    "diagnostic",
];

/// Wrappers a method call reaches through to what they hold.
const DEREF_TO_FIRST: &[&str] = &[
    "Box",
    "Rc",
    "Arc",
    "Ref",
    "RefMut",
    "MutexGuard",
    "RwLockReadGuard",
    "RwLockWriteGuard",
    "Cow",
    "Pin",
    "ManuallyDrop",
];

impl Engine {
    fn new(graph: Arc<Graph>, overlay: Option<Arc<Source>>) -> Engine {
        Engine {
            graph,
            overlay,
            budget: Cell::new(BUDGET),
            roots: RefCell::new(HashMap::new()),
            active: RefCell::new(HashSet::new()),
            checked: RefCell::new(HashMap::new()),
            block: RefCell::new(None),
            files: RefCell::new(HashMap::new()),
        }
    }

    fn spend(&self) -> bool {
        let left = self.budget.get();
        if left == 0 {
            return false;
        }
        self.budget.set(left - 1);
        true
    }

    fn source(&self, path: &Path) -> Option<Arc<Source>> {
        if let Some(overlay) = &self.overlay {
            if overlay.path == path {
                return Some(overlay.clone());
            }
        }
        if let Some(held) = self.files.borrow().get(path) {
            return Some(held.clone());
        }
        let src = load(path)?;
        self.files
            .borrow_mut()
            .insert(path.to_path_buf(), src.clone());
        Some(src)
    }

    // --- crates and modules ---

    fn crate_root(&self, root: &Path, pkg: Option<Arc<Package>>) -> Module {
        if let Some(known) = self.roots.borrow().get(root) {
            return known.clone();
        }
        let module = Module {
            krate: Arc::new(Krate {
                root: root.to_path_buf(),
                pkg,
            }),
            path: Vec::new(),
            file: root.to_path_buf(),
            inline: Vec::new(),
            dir: root.parent().map(Path::to_path_buf).unwrap_or_default(),
        };
        self.roots
            .borrow_mut()
            .insert(root.to_path_buf(), module.clone());
        module
    }

    fn package_root(&self, pkg: &Arc<Package>) -> Option<Module> {
        let root = pkg.lib.clone().or_else(|| pkg.bins.first().cloned())?;
        Some(self.crate_root(&root, Some(pkg.clone())))
    }

    /// The files a package's crates start at, for telling a root from a
    /// module.
    fn roots_of(&self, pkg: &Package) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = pkg.lib.iter().cloned().collect();
        out.extend(pkg.bins.iter().cloned());
        let build = pkg.dir.join("build.rs");
        if build.is_file() {
            out.push(build);
        }
        out
    }

    /// Whether `mod name` is declared at the top of a file, or in it at all.
    fn declares(&self, file: &Path, name: &str) -> bool {
        let Some(src) = self.source(file) else {
            return false;
        };
        let root = src.root();
        named(root).into_iter().any(|item| {
            item.kind() == "mod_item"
                && field(item, "body").is_none()
                && field(item, "name").is_some_and(|n| src.of(n) == name)
        })
    }

    /// The module a file is, worked out upward through the files that
    /// declare it. A file nothing declares is a crate root of its own.
    fn module_of_file(&self, file: &Path) -> Module {
        let pkg = self.graph.package_of(file);
        let roots = pkg
            .as_ref()
            .map(|pkg| self.roots_of(pkg))
            .unwrap_or_default();
        let mut chain: Vec<String> = Vec::new();
        let mut current = file.to_path_buf();
        let is_root = |path: &Path| {
            roots.iter().any(|root| root == path)
                || pkg.as_ref().is_some_and(|pkg| {
                    // `tests/x.rs`, `examples/x.rs`, `benches/x.rs`.
                    path.parent().is_some_and(|dir| {
                        dir.parent() == Some(pkg.dir.as_path())
                            && dir
                                .file_name()
                                .is_some_and(|n| n == "tests" || n == "examples" || n == "benches")
                    })
                })
        };
        for _ in 0..32 {
            if is_root(&current) {
                break;
            }
            let file_name = current
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let (name, dir) = if file_name == "mod.rs" {
                let Some(folder) = current.parent() else {
                    break;
                };
                (
                    folder
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    folder.parent().map(Path::to_path_buf),
                )
            } else {
                (
                    file_name.trim_end_matches(".rs").to_string(),
                    current.parent().map(Path::to_path_buf),
                )
            };
            let Some(dir) = dir else { break };
            let mut candidates: Vec<PathBuf> =
                vec![dir.join("mod.rs"), dir.join("lib.rs"), dir.join("main.rs")];
            if let (Some(up), Some(folder)) = (dir.parent(), dir.file_name()) {
                candidates.push(up.join(format!("{}.rs", folder.to_string_lossy())));
            }
            for root in &roots {
                if root.parent() == Some(dir.as_path()) && !candidates.contains(root) {
                    candidates.push(root.clone());
                }
            }
            let existing: Vec<PathBuf> = candidates
                .into_iter()
                .filter(|c| c.is_file() && *c != current)
                .collect();
            let parent = existing.iter().find(|c| self.declares(c, &name)).cloned();
            let Some(parent) = parent else { break };
            chain.push(name);
            current = parent;
        }
        // Nothing declares it (a file made a moment ago, before its `mod`
        // line): taken as the module its place says, in the crate whose root
        // is above it, the library first.
        if !is_root(&current) {
            if let Some(root) = roots.iter().find(|root| {
                root.parent().is_some_and(|dir| current.starts_with(dir))
                    && root
                        .file_name()
                        .is_some_and(|n| n == "lib.rs" || n == "main.rs")
            }) {
                let dir = root.parent().unwrap_or(root);
                if let Ok(inner) = current.strip_prefix(dir) {
                    let mut parts: Vec<String> = inner
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect();
                    if let Some(last) = parts.pop() {
                        if last != "mod.rs" {
                            parts.push(last.trim_end_matches(".rs").to_string());
                        }
                    }
                    parts.reverse();
                    chain.extend(parts);
                    current = root.clone();
                }
            }
        }
        chain.reverse();
        let mut module = self.crate_root(&current, pkg);
        for name in chain {
            match self.child_module(&module, &name) {
                Some(child) => module = child,
                None => {
                    // Declared where the files say but not found the same way
                    // down: built from the names.
                    let file = if module.dir.join(format!("{name}.rs")).is_file() {
                        module.dir.join(format!("{name}.rs"))
                    } else {
                        module.dir.join(&name).join("mod.rs")
                    };
                    let dir = module.dir.join(&name);
                    let mut path = module.path.clone();
                    path.push(name);
                    module = Module {
                        krate: module.krate.clone(),
                        path,
                        file,
                        inline: Vec::new(),
                        dir,
                    };
                }
            }
        }
        module
    }

    /// The module the code at `byte` of the file is in: its file's module,
    /// and any inline `mod x { }` around the spot.
    fn module_at(&self, src: &Source, byte: usize) -> Module {
        let mut module = self.module_of_file(&src.path);
        let Some(node) = src.root().descendant_for_byte_range(byte, byte) else {
            return module;
        };
        let mut names: Vec<String> = ancestors(node)
            .filter(|n| n.kind() == "mod_item" && field(*n, "body").is_some())
            .filter_map(|n| field(n, "name").map(|name| src.of(name).to_string()))
            .collect();
        names.reverse();
        for name in names {
            module.dir = module.dir.join(&name);
            module.path.push(name.clone());
            module.inline.push(name);
        }
        module
    }

    /// The node that holds a module's items: the file, or a `mod x { }` body.
    fn body<'s>(&self, src: &'s Source, module: &Module) -> Option<Node<'s>> {
        let mut node = src.root();
        for name in &module.inline {
            let found = named(node).into_iter().find(|item| {
                item.kind() == "mod_item"
                    && field(*item, "name").is_some_and(|n| src.of(n) == name)
                    && field(*item, "body").is_some()
            })?;
            node = field(found, "body")?;
        }
        Some(node)
    }

    /// A module's items, the contents of `extern { }` blocks included.
    fn items_of<'s>(&self, src: &'s Source, module: &Module) -> Vec<Node<'s>> {
        let Some(body) = self.body(src, module) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for child in named(body) {
            if child.kind() == "foreign_mod_item" {
                if let Some(list) = field(child, "body") {
                    out.extend(named(list));
                }
            } else {
                out.push(child);
            }
        }
        out
    }

    fn child_module(&self, module: &Module, name: &str) -> Option<Module> {
        let src = self.source(&module.file)?;
        let decl = self.items_of(&src, module).into_iter().find(|item| {
            item.kind() == "mod_item" && field(*item, "name").is_some_and(|n| src.of(n) == name)
        })?;
        self.module_from_decl(module, &src, decl)
    }

    fn module_from_decl(&self, module: &Module, src: &Source, decl: Node) -> Option<Module> {
        let name = src.of(field(decl, "name")?).to_string();
        let mut path = module.path.clone();
        path.push(name.clone());
        if field(decl, "body").is_some() {
            let mut inline = module.inline.clone();
            inline.push(name.clone());
            return Some(Module {
                krate: module.krate.clone(),
                path,
                file: module.file.clone(),
                inline,
                dir: module.dir.join(&name),
            });
        }
        let (file, dir) = if let Some(given) = path_attribute(decl, src) {
            let base = if module.inline.is_empty() {
                module
                    .file
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_default()
            } else {
                module.dir.clone()
            };
            let file = base.join(given);
            let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
            (file, dir)
        } else {
            let flat = module.dir.join(format!("{name}.rs"));
            if flat.is_file() {
                (flat, module.dir.join(&name))
            } else {
                let nested = module.dir.join(&name).join("mod.rs");
                (nested, module.dir.join(&name))
            }
        };
        if !file.is_file() {
            return None;
        }
        let file = file.canonicalize().unwrap_or(file);
        Some(Module {
            krate: module.krate.clone(),
            path,
            file,
            inline: Vec::new(),
            dir,
        })
    }

    fn parent_module(&self, module: &Module) -> Option<Module> {
        if module.path.is_empty() {
            return None;
        }
        let root = self.crate_root(&module.krate.root, module.krate.pkg.clone());
        let mut at = root;
        for name in &module.path[..module.path.len() - 1] {
            at = self.child_module(&at, name)?;
        }
        Some(at)
    }

    fn root_of(&self, module: &Module) -> Module {
        self.crate_root(&module.krate.root, module.krate.pkg.clone())
    }

    /// The crate a dependency name means from inside `module`'s crate.
    fn extern_crate(&self, module: &Module, name: &str) -> Option<Module> {
        let pkg = module.krate.pkg.clone()?;
        let found = self.graph.dependency(&pkg, name)?;
        self.package_root(&found)
    }

    fn sysroot_crate(&self, name: &str) -> Option<Module> {
        let pkg = self.graph.sysroot(name)?;
        self.package_root(&pkg)
    }

    // --- items ---

    fn item_from(
        &self,
        module: &Module,
        src: &Source,
        node: Node,
        owner: Option<Node>,
    ) -> Option<Item> {
        let name_node = match node.kind() {
            "macro_definition"
            | "function_item"
            | "function_signature_item"
            | "struct_item"
            | "enum_item"
            | "union_item"
            | "trait_item"
            | "type_item"
            | "const_item"
            | "static_item"
            | "mod_item"
            | "associated_type"
            | "enum_variant"
            | "field_declaration" => field(node, "name")?,
            _ => return None,
        };
        let mut kind = kind_name(node.kind());
        if owner.is_some() {
            kind = match kind {
                "function" => "method",
                "constant" => "constant",
                other => other,
            };
        }
        Some(Item {
            module: module.clone(),
            kind,
            name: src.of(name_node).to_string(),
            range: (node.start_byte(), node.end_byte()),
            name_range: (name_node.start_byte(), name_node.end_byte()),
            owner: owner.map(|o| (o.start_byte(), o.end_byte())),
        })
    }

    /// What `name` means inside `module`: its items, its `use` lines, its
    /// globs. Not the crates or the prelude.
    fn lookup(&self, module: &Module, name: &str) -> Vec<Def> {
        if !self.spend() {
            return Vec::new();
        }
        let key = (module.file.clone(), module.inline.clone(), name.to_string());
        if !self.active.borrow_mut().insert(key.clone()) {
            return Vec::new();
        }
        let found = self.lookup_inner(module, name);
        self.active.borrow_mut().remove(&key);
        found
    }

    fn lookup_inner(&self, module: &Module, name: &str) -> Vec<Def> {
        let Some(src) = self.source(&module.file) else {
            return Vec::new();
        };
        let items = self.items_of(&src, module);
        let mut out: Vec<Def> = Vec::new();
        let mut globs: Vec<Vec<String>> = Vec::new();
        for item in &items {
            match item.kind() {
                "use_declaration" => {
                    for entry in uses_of(*item, &src) {
                        match &entry.alias {
                            Some(alias) if alias == name => {
                                out.extend(self.resolve_use(module, &entry.path));
                            }
                            None => globs.push(entry.path),
                            _ => {}
                        }
                    }
                }
                "extern_crate_declaration" => {
                    let crate_name = field(*item, "name").map(|n| src.of(n)).unwrap_or("");
                    let alias = field(*item, "alias")
                        .map(|n| src.of(n))
                        .unwrap_or(crate_name);
                    if alias == name {
                        let target = if crate_name == "self" {
                            Some(self.root_of(module))
                        } else {
                            self.extern_crate(module, crate_name)
                                .or_else(|| self.sysroot_crate(crate_name))
                        };
                        out.extend(target.map(Def::Module));
                    }
                }
                "mod_item" if field(*item, "name").is_some_and(|n| src.of(n) == name) => match self
                    .module_from_decl(module, &src, *item)
                {
                    Some(child) => out.push(Def::Module(child)),
                    None => out.extend(self.item_from(module, &src, *item, None).map(Def::Item)),
                },
                "mod_item" => {}
                kind if ITEM_KINDS.contains(&kind)
                    && field(*item, "name").is_some_and(|n| src.of(n) == name) =>
                {
                    out.extend(self.item_from(module, &src, *item, None).map(Def::Item));
                }
                _ => {}
            }
        }
        if !out.is_empty() {
            return out;
        }
        for glob in globs {
            for target in self.resolve_use(module, &glob) {
                out.extend(self.member(&target, name));
            }
            if !out.is_empty() {
                return out;
            }
        }
        // A crate root also holds the macros the crate exports, wherever
        // they are written, and a proc-macro crate its derives by name.
        if module.path.is_empty() {
            if let Some(pkg) = &module.krate.pkg {
                if pkg.proc_macro {
                    out.extend(self.proc_macro_named(module, &src, name).map(Def::Item));
                }
            }
        }
        out
    }

    /// In a proc-macro crate's root: the function behind `#[derive(Name)]`,
    /// `#[name]` or `name!`.
    fn proc_macro_named(&self, module: &Module, src: &Source, name: &str) -> Option<Item> {
        for item in self.items_of(src, module) {
            if item.kind() != "function_item" {
                continue;
            }
            for attribute in leading(item) {
                let text: String = src
                    .of(attribute)
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                let derive = text
                    .strip_prefix("#[proc_macro_derive(")
                    .map(|rest| rest.split([',', ')']).next().unwrap_or(""));
                if derive == Some(name) {
                    return self.item_from(module, src, item, None);
                }
            }
        }
        None
    }

    /// A `use` path, from the module the `use` line is in.
    fn resolve_use(&self, module: &Module, path: &[String]) -> Vec<Def> {
        self.resolve_path(module, path, None)
    }

    /// What a path means from `module`. `self_ty` stands in for `Self`.
    fn resolve_path(&self, module: &Module, path: &[String], self_ty: Option<&Ty>) -> Vec<Def> {
        let Some((first, rest)) = path.split_first() else {
            return Vec::new();
        };
        let mut current: Vec<Def> = match first.as_str() {
            "crate" | "$crate" => vec![Def::Module(self.root_of(module))],
            "self" => vec![Def::Module(module.clone())],
            "super" => self
                .parent_module(module)
                .map(Def::Module)
                .into_iter()
                .collect(),
            "Self" => match self_ty {
                Some(Ty::Item(item, _)) => vec![Def::Item(item.clone())],
                Some(Ty::Traits(traits)) => traits.iter().cloned().map(Def::Item).collect(),
                _ => Vec::new(),
            },
            "" => Vec::new(),
            name => self.scope(module, name),
        };
        for segment in rest {
            if current.is_empty() || !self.spend() {
                return Vec::new();
            }
            let mut next = Vec::new();
            for def in &current {
                if segment == "super" {
                    if let Def::Module(m) = def {
                        next.extend(self.parent_module(m).map(Def::Module));
                    }
                    continue;
                }
                next.extend(self.member(def, segment));
            }
            current = dedupe(next);
        }
        current
    }

    /// A name as code in `module` sees it: the module's own, then the crates
    /// it depends on, then the prelude.
    fn scope(&self, module: &Module, name: &str) -> Vec<Def> {
        let block: Vec<BlockName> = self
            .block
            .borrow()
            .as_ref()
            .filter(|(key, _)| *key == module.key())
            .map(|(_, names)| {
                names
                    .iter()
                    .filter(|(n, _)| n == name)
                    .map(|(_, b)| b.clone())
                    .collect()
            })
            .unwrap_or_default();
        if !block.is_empty() {
            let mut out = Vec::new();
            for one in block {
                match one {
                    BlockName::Item(item) => out.push(Def::Item(item)),
                    BlockName::Use(path) => {
                        // Resolved as the module would, without the block.
                        let held = self.block.borrow_mut().take();
                        out.extend(self.resolve_use(module, &path));
                        *self.block.borrow_mut() = held;
                    }
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
        let own = self.lookup(module, name);
        if !own.is_empty() {
            return own;
        }
        if let Some(found) = self.extern_crate(module, name) {
            return vec![Def::Module(found)];
        }
        if cargo::SYSROOT_CRATES.contains(&name) {
            if let Some(found) = self.sysroot_crate(name) {
                return vec![Def::Module(found)];
            }
        }
        if let Some((_, path)) = PRELUDE.iter().find(|(n, _)| *n == name) {
            return self.std_path(path);
        }
        if PRIMITIVES.contains(&name) {
            return vec![Def::Prim(name.to_string())];
        }
        Vec::new()
    }

    /// A path in the standard library, `core::option::Option`.
    fn std_path(&self, path: &str) -> Vec<Def> {
        let parts: Vec<String> = path.split("::").map(str::to_string).collect();
        let Some(root) = self.sysroot_crate(&parts[0]) else {
            return Vec::new();
        };
        let mut current = vec![Def::Module(root)];
        for segment in &parts[1..] {
            current = dedupe(
                current
                    .iter()
                    .flat_map(|def| self.member(def, segment))
                    .collect(),
            );
        }
        current
    }

    /// `segment` inside what `def` is: a module's item, an enum's variant, a
    /// type's associated function or constant, a trait's method.
    fn member(&self, def: &Def, segment: &str) -> Vec<Def> {
        match def {
            Def::Module(module) => {
                let found = self.lookup(module, segment);
                if !found.is_empty() || !module.path.is_empty() {
                    return found;
                }
                // `serde_json::json!`: exported macros are at the root.
                self.crate_macros(module, segment)
                    .into_iter()
                    .map(Def::Item)
                    .collect()
            }
            Def::Item(item) => {
                if item.kind == "enum" {
                    if let Some(variant) = self.variant(item, segment) {
                        return vec![Def::Item(variant)];
                    }
                }
                if item.kind == "type" {
                    if let Some(Ty::Item(target, _)) = self.alias_target(item) {
                        return self.member(&Def::Item(target), segment);
                    }
                }
                if item.is_type() {
                    let ty = Ty::Item(item.clone(), Vec::new());
                    return self
                        .members_of(&ty, Some(segment))
                        .into_iter()
                        .map(|member| Def::Item(member.item))
                        .collect();
                }
                Vec::new()
            }
            Def::Prim(name) => self
                .members_of(&Ty::Prim(name.clone()), Some(segment))
                .into_iter()
                .map(|member| Def::Item(member.item))
                .collect(),
        }
    }

    fn variant(&self, enum_item: &Item, name: &str) -> Option<Item> {
        let src = self.source(&enum_item.module.file)?;
        let node = src.node_at(enum_item.range)?;
        let body = field(node, "body")?;
        let variant = named(body).into_iter().find(|v| {
            v.kind() == "enum_variant" && field(*v, "name").is_some_and(|n| src.of(n) == name)
        })?;
        let mut item = self.item_from(&enum_item.module, &src, variant, Some(node))?;
        item.kind = "variant";
        Some(item)
    }

    fn variants(&self, enum_item: &Item) -> Vec<Item> {
        let Some(src) = self.source(&enum_item.module.file) else {
            return Vec::new();
        };
        let Some(node) = src.node_at(enum_item.range) else {
            return Vec::new();
        };
        let Some(body) = field(node, "body") else {
            return Vec::new();
        };
        named(body)
            .into_iter()
            .filter(|v| v.kind() == "enum_variant")
            .filter_map(|v| {
                let mut item = self.item_from(&enum_item.module, &src, v, Some(node))?;
                item.kind = "variant";
                Some(item)
            })
            .collect()
    }

    fn fields(&self, struct_item: &Item) -> Vec<Item> {
        let Some(src) = self.source(&struct_item.module.file) else {
            return Vec::new();
        };
        let Some(node) = src.node_at(struct_item.range) else {
            return Vec::new();
        };
        let Some(body) = field(node, "body") else {
            return Vec::new();
        };
        named(body)
            .into_iter()
            .filter(|f| f.kind() == "field_declaration")
            .filter_map(|f| {
                let mut item = self.item_from(&struct_item.module, &src, f, Some(node))?;
                item.kind = "field";
                Some(item)
            })
            .collect()
    }

    // --- crates, read whole ---

    fn crate_index(&self, module: &Module) -> Arc<CrateIndex> {
        let root = module.krate.root.clone();
        if let Some(seen) = self.checked.borrow().get(&root) {
            return seen.clone();
        }
        let local = module.krate.pkg.as_ref().map_or(true, |pkg| pkg.local);
        let held = indexes()
            .lock()
            .ok()
            .and_then(|all| all.get(&root).cloned());
        let index = match held {
            Some(held)
                if !held.local || held.stamps.iter().all(|(path, was)| stamp(path) == *was) =>
            {
                held
            }
            _ => {
                let built = Arc::new(self.build_index(&self.root_of(module), local));
                if let Ok(mut all) = indexes().lock() {
                    // Every crate a long session clicked into adds up: past
                    // a limit the dependencies' go first, then the rest.
                    if all.len() >= MAX_CRATE_INDEXES {
                        all.retain(|_, held| held.local);
                    }
                    if all.len() >= MAX_CRATE_INDEXES {
                        all.clear();
                    }
                    all.insert(root.clone(), built.clone());
                }
                built
            }
        };
        self.checked.borrow_mut().insert(root, index.clone());
        index
    }

    fn build_index(&self, root: &Module, local: bool) -> CrateIndex {
        let mut index = CrateIndex {
            impls: HashMap::new(),
            macros: HashMap::new(),
            stamps: Vec::new(),
            local,
        };
        let mut queue = vec![root.clone()];
        let mut seen: HashSet<(PathBuf, Vec<String>)> = HashSet::new();
        let mut files: HashSet<PathBuf> = HashSet::new();
        while let Some(module) = queue.pop() {
            if !seen.insert(module.key()) || seen.len() > 5000 {
                continue;
            }
            // Read from disk, not the editor's copy: the index is kept.
            let Some(src) = load_once(&module.file) else {
                continue;
            };
            if files.insert(module.file.clone()) {
                index
                    .stamps
                    .push((module.file.clone(), stamp(&module.file)));
            }
            for item in self.items_of(&src, &module) {
                match item.kind() {
                    "mod_item" => {
                        if let Some(child) = self.module_from_decl(&module, &src, item) {
                            queue.push(child);
                        }
                    }
                    "impl_item" => {
                        if let Some(ty) = field(item, "type") {
                            index
                                .impls
                                .entry(type_key(ty, &src))
                                .or_default()
                                .push((module.clone(), (item.start_byte(), item.end_byte())));
                        }
                    }
                    "macro_definition" => {
                        if let Some(found) = self.item_from(&module, &src, item, None) {
                            index
                                .macros
                                .entry(found.name.clone())
                                .or_default()
                                .push(found);
                        }
                    }
                    _ => {}
                }
            }
            // Macros written inside functions and blocks count too.
            collect_nested_macros(&src, &module, self, &mut index);
        }
        index
    }

    /// The macros a crate defines, by name, wherever they are.
    fn crate_macros(&self, module: &Module, name: &str) -> Vec<Item> {
        if !self.spend() {
            return Vec::new();
        }
        self.crate_index(module)
            .macros
            .get(name)
            .cloned()
            .unwrap_or_default()
    }

    // --- impls and members ---

    /// The `impl` blocks of a type: in its own file first, then its crate,
    /// then the workspace's crates (for traits implemented there).
    fn impls_for(&self, item: &Item) -> Vec<(Module, (usize, usize))> {
        if item.range == (0, 0) {
            return Vec::new();
        }
        let mut out: Vec<(Module, (usize, usize))> = Vec::new();
        let mut add = |found: &[(Module, (usize, usize))]| {
            for one in found {
                if !out.iter().any(|(m, r)| m.file == one.0.file && *r == one.1) {
                    out.push(one.clone());
                }
            }
        };
        add(&self.impls_in_file(&item.module, &item.name));
        add(self
            .crate_index(&item.module)
            .impls
            .get(&item.name)
            .map(Vec::as_slice)
            .unwrap_or(&[]));
        for pkg in self.graph.locals().to_vec() {
            if !self.spend() {
                break;
            }
            let Some(root) = self.package_root(&pkg) else {
                continue;
            };
            if root.krate.root == item.module.krate.root {
                continue;
            }
            add(self
                .crate_index(&root)
                .impls
                .get(&item.name)
                .map(Vec::as_slice)
                .unwrap_or(&[]));
        }
        // Only the blocks whose type is this one, where that can be told.
        out.retain(|(module, range)| self.impl_is_for(module, *range, item));
        out
    }

    fn impls_in_file(&self, module: &Module, name: &str) -> Vec<(Module, (usize, usize))> {
        let Some(src) = self.source(&module.file) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // Every module in the file: the top and the inline ones.
        let mut file_module = module.clone();
        while !file_module.inline.is_empty() {
            file_module.inline.pop();
            file_module.path.pop();
            if let Some(dir) = file_module.dir.parent() {
                file_module.dir = dir.to_path_buf();
            }
        }
        let mut queue = vec![file_module];
        while let Some(at) = queue.pop() {
            for item in self.items_of(&src, &at) {
                match item.kind() {
                    "impl_item" => {
                        if field(item, "type").is_some_and(|ty| type_key(ty, &src) == name) {
                            out.push((at.clone(), (item.start_byte(), item.end_byte())));
                        }
                    }
                    "mod_item" if field(item, "body").is_some() => {
                        if let Some(child) = self.module_from_decl(&at, &src, item) {
                            queue.push(child);
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn impl_is_for(&self, module: &Module, range: (usize, usize), item: &Item) -> bool {
        let Some(src) = self.source(&module.file) else {
            return false;
        };
        let Some(node) = src.node_at(range) else {
            return false;
        };
        let Some(ty) = field(node, "type") else {
            return false;
        };
        let mut path = Vec::new();
        path_segments(strip_type(ty), &src, &mut path);
        let found = self.resolve_path(module, &path, None);
        if found.is_empty() {
            return true;
        }
        found
            .iter()
            .any(|def| matches!(def, Def::Item(other) if other.same(item)))
    }

    /// The trait an `impl Trait for T` block implements.
    fn impl_trait(&self, module: &Module, src: &Source, node: Node) -> Option<Item> {
        let trait_node = field(node, "trait")?;
        let mut path = Vec::new();
        path_segments(trait_node, src, &mut path);
        self.resolve_path(module, &path, None)
            .into_iter()
            .find_map(|def| match def {
                Def::Item(item) if item.kind == "trait" => Some(item),
                _ => None,
            })
    }

    /// The methods, associated functions and constants a type has, its own
    /// and from the traits it implements, the nearest first. With `name`,
    /// only those of that name.
    fn members_of(&self, ty: &Ty, name: Option<&str>) -> Vec<Member> {
        let mut out: Vec<Member> = Vec::new();
        self.members_into(ty, name, &mut out, 0);
        out
    }

    fn members_into(&self, ty: &Ty, name: Option<&str>, out: &mut Vec<Member>, depth: u32) {
        if depth > 4 || !self.spend() {
            return;
        }
        match ty {
            Ty::Item(item, args) => {
                if item.kind == "type" {
                    if let Some(target) = self.alias_target(item) {
                        self.members_into(&target, name, out, depth + 1);
                    }
                    return;
                }
                if item.kind == "trait" {
                    self.trait_members(item, name, out, false, depth);
                    return;
                }
                let before = out.len();
                for (module, range) in self.impls_for(item) {
                    let Some(src) = self.source(&module.file) else {
                        continue;
                    };
                    let Some(node) = src.node_at(range) else {
                        continue;
                    };
                    let Some(body) = field(node, "body") else {
                        continue;
                    };
                    let implemented = self.impl_trait(&module, &src, node);
                    let mut own: Vec<String> = Vec::new();
                    for child in named(body) {
                        if !matches!(child.kind(), "function_item" | "const_item" | "type_item") {
                            continue;
                        }
                        let Some(found) = self.item_from(&module, &src, child, Some(node)) else {
                            continue;
                        };
                        own.push(found.name.clone());
                        if name.is_some_and(|n| n != found.name) {
                            continue;
                        }
                        out.push(Member {
                            item: found,
                            from_trait: implemented.clone(),
                            inherited: false,
                        });
                    }
                    // The trait's provided methods the block does not write.
                    if let Some(trait_item) = implemented {
                        let mut provided = Vec::new();
                        self.trait_members(&trait_item, name, &mut provided, true, depth + 1);
                        out.extend(provided.into_iter().filter(|m| !own.contains(&m.item.name)));
                    }
                }
                if out.len() == before {
                    // `Box<T>`, `Arc<T>`, `String`, `Vec<T>`: what they hold.
                    if DEREF_TO_FIRST.contains(&item.name.as_str()) {
                        if let Some(inner) = args.first() {
                            self.members_into(inner, name, out, depth + 1);
                        }
                    } else if item.name == "String" {
                        self.members_into(&Ty::Prim("str".into()), name, out, depth + 1);
                    } else if item.name == "Vec" {
                        self.members_into(&Ty::Prim("[]".into()), name, out, depth + 1);
                    }
                }
            }
            Ty::Traits(traits) => {
                for trait_item in traits {
                    self.trait_members(trait_item, name, out, false, depth);
                }
            }
            Ty::Prim(prim) => {
                let key = if prim.starts_with('[') {
                    "[]"
                } else {
                    prim.as_str()
                };
                let Some(core) = self.sysroot_crate("core") else {
                    return;
                };
                let index = self.crate_index(&core);
                for (module, range) in index.impls.get(key).cloned().unwrap_or_default() {
                    let Some(src) = self.source(&module.file) else {
                        continue;
                    };
                    let Some(node) = src.node_at(range) else {
                        continue;
                    };
                    if field(node, "trait").is_some() {
                        continue;
                    }
                    let Some(body) = field(node, "body") else {
                        continue;
                    };
                    for child in named(body) {
                        if child.kind() != "function_item" {
                            continue;
                        }
                        let Some(found) = self.item_from(&module, &src, child, Some(node)) else {
                            continue;
                        };
                        if name.is_some_and(|n| n != found.name) {
                            continue;
                        }
                        out.push(Member {
                            item: found,
                            from_trait: None,
                            inherited: false,
                        });
                    }
                }
            }
        }
    }

    /// A trait's methods, constants and types, and its supertraits'.
    fn trait_members(
        &self,
        trait_item: &Item,
        name: Option<&str>,
        out: &mut Vec<Member>,
        inherited: bool,
        depth: u32,
    ) {
        if depth > 4 {
            return;
        }
        let Some(src) = self.source(&trait_item.module.file) else {
            return;
        };
        let Some(node) = src.node_at(trait_item.range) else {
            return;
        };
        if let Some(body) = field(node, "body") {
            for child in named(body) {
                if !matches!(
                    child.kind(),
                    "function_item" | "function_signature_item" | "const_item" | "associated_type"
                ) {
                    continue;
                }
                let Some(found) = self.item_from(&trait_item.module, &src, child, Some(node))
                else {
                    continue;
                };
                if name.is_some_and(|n| n != found.name) {
                    continue;
                }
                out.push(Member {
                    item: found,
                    from_trait: Some(trait_item.clone()),
                    inherited,
                });
            }
        }
        if let Some(bounds) = field(node, "bounds") {
            for bound in named(bounds) {
                let mut path = Vec::new();
                path_segments(strip_type(bound), &src, &mut path);
                for def in self.resolve_path(&trait_item.module, &path, None) {
                    if let Def::Item(parent) = def {
                        if parent.kind == "trait" && !parent.same(trait_item) {
                            self.trait_members(&parent, name, out, true, depth + 1);
                        }
                    }
                }
            }
        }
    }

    /// Every `impl` of a trait in the workspace and the trait's own crate,
    /// with the method `name` in it when it writes one.
    fn trait_impls(&self, trait_item: &Item, name: &str) -> Vec<Item> {
        let mut out = Vec::new();
        let mut crates: Vec<Module> = vec![self.root_of(&trait_item.module)];
        for pkg in self.graph.locals().to_vec() {
            if let Some(root) = self.package_root(&pkg) {
                if !crates.iter().any(|c| c.krate.root == root.krate.root) {
                    crates.push(root);
                }
            }
        }
        for root in crates {
            if !self.spend() {
                break;
            }
            let index = self.crate_index(&root);
            for list in index.impls.values() {
                for (module, range) in list {
                    let Some(src) = self.source(&module.file) else {
                        continue;
                    };
                    let Some(node) = src.node_at(*range) else {
                        continue;
                    };
                    let Some(trait_node) = field(node, "trait") else {
                        continue;
                    };
                    if type_key(trait_node, &src) != trait_item.name {
                        continue;
                    }
                    if !self
                        .impl_trait(module, &src, node)
                        .is_some_and(|found| found.same(trait_item))
                    {
                        continue;
                    }
                    let Some(body) = field(node, "body") else {
                        continue;
                    };
                    for child in named(body) {
                        if child.kind() == "function_item"
                            && field(child, "name").is_some_and(|n| src.of(n) == name)
                        {
                            out.extend(self.item_from(module, &src, child, Some(node)));
                        }
                    }
                }
            }
        }
        out
    }

    // --- types ---

    /// What a type alias stands for.
    fn alias_target(&self, item: &Item) -> Option<Ty> {
        let src = self.source(&item.module.file)?;
        let node = src.node_at(item.range)?;
        let ty = field(node, "type")?;
        let scope = self.scope_at(&item.module, &src, node);
        self.type_of(&scope, &src, ty, 0)
    }

    /// The scope a node in `src` sees: its module, `Self`, and the generic
    /// parameters around it with their bounds.
    fn scope_at(&self, module: &Module, src: &Source, node: Node) -> Scope {
        let mut scope = Scope {
            module: module.clone(),
            self_ty: None,
            generics: Vec::new(),
        };
        let mut owners: Vec<Node> = Vec::new();
        let mut at = Some(node);
        while let Some(n) = at {
            match n.kind() {
                "impl_item"
                | "trait_item"
                | "function_item"
                | "function_signature_item"
                | "struct_item"
                | "enum_item"
                | "type_item" => owners.push(n),
                _ => {}
            }
            at = n.parent();
        }
        // Outermost first, so an inner `T` hides an outer one.
        owners.reverse();
        for owner in &owners {
            if let Some(params) = field(*owner, "type_parameters") {
                for param in named(params) {
                    let (name, bounds) = match param.kind() {
                        "type_parameter"
                        | "constrained_type_parameter"
                        | "optional_type_parameter" => {
                            let name = field(param, "name")
                                .or_else(|| field(param, "left"))
                                .or_else(|| {
                                    named(param)
                                        .into_iter()
                                        .find(|n| n.kind() == "type_identifier")
                                });
                            (name.map(|n| src.of(n).to_string()), field(param, "bounds"))
                        }
                        _ => (None, None),
                    };
                    if let Some(name) = name {
                        scope
                            .generics
                            .push((name, bounds.map(|b| (b.start_byte(), b.end_byte()))));
                    }
                }
            }
        }
        // `where T: Trait`.
        for owner in &owners {
            for child in named(*owner) {
                if child.kind() != "where_clause" {
                    continue;
                }
                for predicate in named(child) {
                    let (Some(left), Some(bounds)) =
                        (field(predicate, "left"), field(predicate, "bounds"))
                    else {
                        continue;
                    };
                    let name = src.of(left).to_string();
                    scope
                        .generics
                        .push((name, Some((bounds.start_byte(), bounds.end_byte()))));
                }
            }
        }
        for owner in owners.iter().rev() {
            match owner.kind() {
                "impl_item" => {
                    if let Some(ty) = field(*owner, "type") {
                        let plain = Scope {
                            module: module.clone(),
                            self_ty: None,
                            generics: scope.generics.clone(),
                        };
                        scope.self_ty = self.type_of(&plain, src, ty, 0);
                    }
                    break;
                }
                "trait_item" => {
                    scope.self_ty = self
                        .item_from(module, src, *owner, None)
                        .map(|item| Ty::Traits(vec![item]));
                    break;
                }
                _ => {}
            }
        }
        scope
    }

    /// A type as written, in a scope.
    fn type_of(&self, scope: &Scope, src: &Source, node: Node, depth: u32) -> Option<Ty> {
        if depth > MAX_DEPTH || !self.spend() {
            return None;
        }
        match node.kind() {
            "reference_type" | "pointer_type" => {
                self.type_of(scope, src, field(node, "type")?, depth + 1)
            }
            "primitive_type" => Some(Ty::Prim(src.of(node).to_string())),
            "array_type" | "slice_type" => Some(Ty::Prim("[]".into())),
            "dynamic_type" | "abstract_type" => {
                let traits = self.traits_in(scope, src, field(node, "trait")?);
                (!traits.is_empty()).then_some(Ty::Traits(traits))
            }
            "bounded_type" => {
                let traits: Vec<Item> = named(node)
                    .into_iter()
                    .flat_map(|part| self.traits_in(scope, src, part))
                    .collect();
                (!traits.is_empty()).then_some(Ty::Traits(traits))
            }
            "generic_type" => {
                let base = field(node, "type")?;
                let mut ty = self.type_of(scope, src, base, depth + 1)?;
                if let (Ty::Item(_, args), Some(list)) = (&mut ty, field(node, "type_arguments")) {
                    for arg in named(list) {
                        if arg.kind() == "lifetime" || arg.kind() == "type_binding" {
                            continue;
                        }
                        args.push(
                            self.type_of(scope, src, arg, depth + 1)
                                .unwrap_or(Ty::Prim("_".into())),
                        );
                    }
                }
                Some(ty)
            }
            "type_identifier" | "identifier" => {
                let name = src.of(node);
                if name == "Self" {
                    return scope.self_ty.clone();
                }
                if let Some((_, bounds)) = scope.generics.iter().rev().find(|(n, _)| n == name) {
                    let traits: Vec<Item> = bounds
                        .and_then(|range| {
                            let bound = src.node_at(range)?;
                            Some(
                                named(bound)
                                    .into_iter()
                                    .flat_map(|b| self.traits_in(scope, src, b))
                                    .collect(),
                            )
                        })
                        .unwrap_or_default();
                    return Some(Ty::Traits(traits));
                }
                self.type_from_path(scope, &[name.to_string()])
            }
            "scoped_type_identifier" | "scoped_identifier" => {
                let mut path = Vec::new();
                path_segments(node, src, &mut path);
                self.type_from_path(scope, &path)
            }
            _ => None,
        }
    }

    fn type_from_path(&self, scope: &Scope, path: &[String]) -> Option<Ty> {
        let found = self.resolve_path(&scope.module, path, scope.self_ty.as_ref());
        if found.is_empty() {
            // `Option`, `Result`, `Box`… with no standard library source to
            // read: still a wrapper `?`, `unwrap()` and a method call see through.
            let last = path.last().map(String::as_str).unwrap_or("");
            if matches!(
                last,
                "Option" | "Result" | "Poll" | "Vec" | "VecDeque" | "HashSet" | "BTreeSet"
            ) || DEREF_TO_FIRST.contains(&last)
            {
                return Some(Ty::Item(
                    Item {
                        module: scope.module.clone(),
                        kind: "struct",
                        name: last.to_string(),
                        range: (0, 0),
                        name_range: (0, 0),
                        owner: None,
                    },
                    Vec::new(),
                ));
            }
        }
        for def in found {
            match def {
                Def::Item(item) if item.kind == "type" => {
                    return self
                        .alias_target(&item)
                        .or(Some(Ty::Item(item, Vec::new())));
                }
                Def::Item(item) if item.kind == "trait" => return Some(Ty::Traits(vec![item])),
                Def::Item(item) if item.is_type() => return Some(Ty::Item(item, Vec::new())),
                Def::Prim(name) => return Some(Ty::Prim(name)),
                _ => {}
            }
        }
        None
    }

    fn traits_in(&self, scope: &Scope, src: &Source, node: Node) -> Vec<Item> {
        if node.kind() == "trait_bounds" {
            return named(node)
                .into_iter()
                .flat_map(|b| self.traits_in(scope, src, b))
                .collect();
        }
        if matches!(node.kind(), "lifetime" | "removed_trait_bound") {
            return Vec::new();
        }
        let mut path = Vec::new();
        path_segments(strip_type(node), src, &mut path);
        self.resolve_path(&scope.module, &path, scope.self_ty.as_ref())
            .into_iter()
            .filter_map(|def| match def {
                Def::Item(item) if item.kind == "trait" => Some(item),
                _ => None,
            })
            .collect()
    }

    /// A function's declared return type, as seen from a call on `receiver`.
    fn returns(&self, function: &Item, receiver: Option<&Ty>) -> Option<Ty> {
        let src = self.source(&function.module.file)?;
        let node = src.node_at(function.range)?;
        let ret = field(node, "return_type")?;
        let mut scope = self.scope_at(&function.module, &src, node);
        // `Self` is the type it was called on, `T` what that type holds.
        if let Some(Ty::Item(item, args)) = receiver {
            if !matches!(scope.self_ty, Some(Ty::Traits(_))) || item.kind != "trait" {
                scope.self_ty = Some(Ty::Item(item.clone(), args.clone()));
            }
        }
        let substituted = receiver
            .and_then(|receiver| self.substitute(&function.module, &src, node, ret, receiver));
        substituted.or_else(|| self.type_of(&scope, &src, ret, 0))
    }

    /// `fn unwrap(self) -> T` on an `Option<Database>`: `Database`, by the
    /// place of `T` in the `impl<T> Option<T>` header.
    fn substitute(
        &self,
        _module: &Module,
        src: &Source,
        function: Node,
        ret: Node,
        receiver: &Ty,
    ) -> Option<Ty> {
        let Ty::Item(_, args) = receiver else {
            return None;
        };
        let ret = strip_type(ret);
        if ret.kind() != "type_identifier" {
            return None;
        }
        let wanted = src.of(ret);
        let block = ancestors(function).find(|n| n.kind() == "impl_item")?;
        let self_ty = field(block, "type")?;
        let list = field(self_ty, "type_arguments")?;
        let at = named(list)
            .into_iter()
            .filter(|n| n.kind() != "lifetime")
            .position(|n| src.of(n) == wanted)?;
        args.get(at)
            .cloned()
            .filter(|ty| !matches!(ty, Ty::Prim(p) if p == "_"))
    }

    /// The type of a field on a type.
    fn field_type(&self, owner: &Ty, name: &str) -> Option<(Item, Option<Ty>)> {
        let Ty::Item(item, args) = owner else {
            return None;
        };
        let target = if item.kind == "type" {
            match self.alias_target(item)? {
                Ty::Item(target, _) => target,
                _ => return None,
            }
        } else {
            item.clone()
        };
        let found = self.fields(&target).into_iter().find(|f| f.name == name);
        let Some(found) = found else {
            if DEREF_TO_FIRST.contains(&target.name.as_str()) {
                return self.field_type(args.first()?, name);
            }
            return None;
        };
        let src = self.source(&found.module.file)?;
        let node = src.node_at(found.range)?;
        let ty_node = field(node, "type")?;
        let owner_node = src.node_at(target.range)?;
        let substituted = substitute_struct(&src, owner_node, ty_node, args);
        let ty = substituted.or_else(|| {
            let scope = self.scope_at(&found.module, &src, node);
            self.type_of(&scope, &src, ty_node, 0)
        });
        Some((found, ty))
    }

    /// The method `name` on a type: the nearest one.
    fn method(&self, ty: &Ty, name: &str) -> Vec<Member> {
        self.members_of(ty, Some(name))
            .into_iter()
            .filter(|m| matches!(m.item.kind, "method" | "function"))
            .collect()
    }

    // --- values ---

    /// The type of an expression in the file the question is about.
    fn infer(&self, ctx: &Here, node: Node, depth: u32) -> Option<Ty> {
        if depth > MAX_DEPTH || !self.spend() {
            return None;
        }
        let src = &ctx.src;
        match node.kind() {
            "parenthesized_expression" | "reference_expression" | "unary_expression" => {
                let inner = field(node, "value").or_else(|| named(node).last().copied())?;
                self.infer(ctx, inner, depth + 1)
            }
            "await_expression" => self.infer(ctx, named(node).first().copied()?, depth + 1),
            "self" => ctx.scope.self_ty.clone(),
            "identifier" => {
                let name = src.of(node);
                if let Some(binding) = binding(ctx, node, name) {
                    return self.binding_type(ctx, &binding, depth);
                }
                // A unit struct or a constant.
                let found = self.resolve_path(
                    &ctx.scope.module,
                    &[name.to_string()],
                    ctx.scope.self_ty.as_ref(),
                );
                self.value_type(&found, None)
            }
            "struct_expression" => {
                let name = field(node, "name")?;
                let mut path = Vec::new();
                path_segments(name, src, &mut path);
                let found = self.resolve_path(&ctx.scope.module, &path, ctx.scope.self_ty.as_ref());
                found.into_iter().find_map(|def| match def {
                    Def::Item(item) if item.kind == "variant" => self.enum_of(&item),
                    Def::Item(item) if item.is_type() => Some(Ty::Item(item, Vec::new())),
                    _ => None,
                })
            }
            "try_expression" => {
                let inner = self.infer(ctx, named(node).first().copied()?, depth + 1)?;
                unwrap_once(inner)
            }
            "field_expression" => {
                let value = field(node, "value")?;
                let owner = self.infer(ctx, value, depth + 1)?;
                let name = src.of(field(node, "field")?);
                self.field_type(&owner, name)?.1
            }
            "call_expression" => {
                let function = field(node, "function")?;
                match function.kind() {
                    "field_expression" => {
                        let value = field(function, "value")?;
                        let name = src.of(field(function, "field")?);
                        let receiver = self.infer(ctx, value, depth + 1)?;
                        if matches!(
                            name,
                            "unwrap"
                                | "expect"
                                | "unwrap_or"
                                | "unwrap_or_default"
                                | "unwrap_or_else"
                                | "unwrap_unchecked"
                        ) {
                            if let Some(inner) = unwrap_once(receiver.clone()) {
                                return Some(inner);
                            }
                        }
                        if matches!(
                            name,
                            "clone" | "to_owned" | "as_ref" | "as_mut" | "borrow" | "borrow_mut"
                        ) && !matches!(receiver, Ty::Traits(_))
                        {
                            return Some(receiver);
                        }
                        let method = self.method(&receiver, name).into_iter().next()?;
                        self.returns(&method.item, Some(&receiver))
                    }
                    "generic_function" => {
                        let inner = field(function, "function")?;
                        self.call_type(ctx, inner, depth)
                    }
                    _ => self.call_type(ctx, function, depth),
                }
            }
            "macro_invocation" => {
                let name = src.of(field(node, "macro")?);
                match name {
                    "format" => self.std_type("alloc::string::String"),
                    "vec" => self.std_type("alloc::vec::Vec"),
                    _ => None,
                }
            }
            "string_literal" | "raw_string_literal" => Some(Ty::Prim("str".into())),
            "integer_literal" => Some(Ty::Prim("i32".into())),
            "float_literal" => Some(Ty::Prim("f64".into())),
            "boolean_literal" => Some(Ty::Prim("bool".into())),
            "char_literal" => Some(Ty::Prim("char".into())),
            "type_cast_expression" => {
                let ty = field(node, "type")?;
                self.type_of(&ctx.scope, src, ty, 0)
            }
            "block" | "unsafe_block" | "async_block" => {
                let last = named(node).last().copied()?;
                if last.kind().ends_with("_statement") || last.kind() == "let_declaration" {
                    return None;
                }
                self.infer(ctx, last, depth + 1)
            }
            _ => None,
        }
    }

    fn std_type(&self, path: &str) -> Option<Ty> {
        self.std_path(path).into_iter().find_map(|def| match def {
            Def::Item(item) if item.is_type() => Some(Ty::Item(item, Vec::new())),
            _ => None,
        })
    }

    fn enum_of(&self, variant: &Item) -> Option<Ty> {
        let src = self.source(&variant.module.file)?;
        let owner = src.node_at(variant.owner?)?;
        let item = self.item_from(&variant.module, &src, owner, None)?;
        Some(Ty::Item(item, Vec::new()))
    }

    /// `Type::new(…)`, `make(…)`, `Some(x)`: what a call to a path returns.
    fn call_type(&self, ctx: &Here, function: Node, depth: u32) -> Option<Ty> {
        let src = &ctx.src;
        let mut path = Vec::new();
        path_segments(function, src, &mut path);
        if path.is_empty() {
            return None;
        }
        // A closure in a local: unknown.
        if path.len() == 1 && binding(ctx, function, &path[0]).is_some() {
            return None;
        }
        let found = self.resolve_path(&ctx.scope.module, &path, ctx.scope.self_ty.as_ref());
        // The type the path was reached through, for `-> Self`.
        let receiver = if path.len() > 1 {
            let head = &path[..path.len() - 1];
            self.resolve_path(&ctx.scope.module, head, ctx.scope.self_ty.as_ref())
                .into_iter()
                .find_map(|def| match def {
                    Def::Item(item) if item.is_type() => Some(Ty::Item(item, Vec::new())),
                    _ => None,
                })
        } else {
            None
        };
        // `Some(x)`, `Ok(x)`, `Wrapper(x)`: the type arguments the fields give.
        if let Some(Def::Item(variant)) = found.first() {
            if variant.kind == "variant" {
                let call = function.parent()?;
                let mut ty = self.enum_of(variant)?;
                if let Ty::Item(owner, args) = &mut ty {
                    *args = self.arguments_of(ctx, owner, variant, call, depth);
                }
                return Some(ty);
            }
        }
        self.value_type(&found, receiver.as_ref())
    }

    /// What a tuple variant's fields say its enum's type parameters are,
    /// from the values a call passes.
    fn arguments_of(
        &self,
        ctx: &Here,
        owner: &Item,
        variant: &Item,
        call: Node,
        depth: u32,
    ) -> Vec<Ty> {
        let Some(src) = self.source(&owner.module.file) else {
            return Vec::new();
        };
        let (Some(enum_node), Some(variant_node)) =
            (src.node_at(owner.range), src.node_at(variant.range))
        else {
            return Vec::new();
        };
        let Some(params) = field(enum_node, "type_parameters") else {
            return Vec::new();
        };
        let names: Vec<String> = named(params)
            .into_iter()
            .filter_map(|p| field(p, "name").map(|n| src.of(n).to_string()))
            .collect();
        let mut args: Vec<Ty> = vec![Ty::Prim("_".into()); names.len()];
        let Some(body) = field(variant_node, "body") else {
            return args;
        };
        let values: Vec<Node> = field(call, "arguments").map(named).unwrap_or_default();
        let types: Vec<Node> = named(body)
            .into_iter()
            .filter(|n| n.kind() != "visibility_modifier" && n.kind() != "attribute_item")
            .collect();
        for (ty, value) in types.iter().zip(values.iter()) {
            if let Some(at) = names.iter().position(|n| n == src.of(*ty)) {
                if let Some(found) = self.infer(ctx, *value, depth + 1) {
                    args[at] = found;
                }
            }
        }
        args
    }

    /// The type a resolved value or call has.
    fn value_type(&self, found: &[Def], receiver: Option<&Ty>) -> Option<Ty> {
        for def in found {
            let Def::Item(item) = def else { continue };
            match item.kind {
                "function" | "method" => return self.returns(item, receiver),
                "variant" => return self.enum_of(item),
                "struct" => return Some(Ty::Item(item.clone(), Vec::new())),
                "constant" | "static" => {
                    let src = self.source(&item.module.file)?;
                    let node = src.node_at(item.range)?;
                    let ty = field(node, "type")?;
                    let scope = self.scope_at(&item.module, &src, node);
                    return self.type_of(&scope, &src, ty, 0);
                }
                _ => {}
            }
        }
        None
    }

    fn binding_type(&self, ctx: &Here, binding: &Binding, depth: u32) -> Option<Ty> {
        let src = &ctx.src;
        if let Some(range) = binding.ty {
            let node = src.node_at(range)?;
            return self.type_of(&ctx.scope, src, node, 0);
        }
        if binding.is_self {
            return ctx.scope.self_ty.clone();
        }
        let value = src.node_at(binding.value?)?;
        let ty = self.infer(ctx, value, depth + 1)?;
        match binding.unwrap {
            Unwrap::None => Some(ty),
            Unwrap::Variant => unwrap_once(ty),
            Unwrap::Element => element_of(ty),
        }
    }

    // --- where a thing is ---

    fn jump_to_item(&self, item: &Item) -> Option<Jump> {
        let src = self.source(&item.module.file)?;
        let (line, column) = src.position(item.name_range.0);
        let path = self.graph.window_path(&item.module.file)?;
        Some(Jump {
            text: src.line_text(line),
            dependency: cargo::is_virtual(&path) || crate::files::in_dependency(&path),
            path,
            line,
            column,
            kind: item.kind,
            note: None,
        })
    }

    fn jump_to_module(&self, module: &Module) -> Option<Jump> {
        let path = self.graph.window_path(&module.file)?;
        let src = self.source(&module.file)?;
        if !module.inline.is_empty() {
            let parent = Module {
                inline: module.inline[..module.inline.len() - 1].to_vec(),
                ..module.clone()
            };
            let decl = self.items_of(&src, &parent).into_iter().find(|item| {
                item.kind() == "mod_item"
                    && field(*item, "name").is_some_and(|n| {
                        Some(src.of(n)) == module.inline.last().map(String::as_str)
                    })
            })?;
            let name = field(decl, "name")?;
            let (line, column) = src.position(name.start_byte());
            return Some(Jump {
                text: src.line_text(line),
                dependency: cargo::is_virtual(&path),
                path,
                line,
                column,
                kind: "module",
                note: None,
            });
        }
        Some(Jump {
            text: src.line_text(1),
            dependency: cargo::is_virtual(&path) || crate::files::in_dependency(&path),
            path,
            line: 1,
            column: 0,
            kind: "module",
            note: None,
        })
    }

    fn jump(&self, def: &Def) -> Option<Jump> {
        match def {
            Def::Module(module) => self.jump_to_module(module),
            Def::Item(item) => self.jump_to_item(item),
            Def::Prim(_) => None,
        }
    }
}

/// The name an `impl` block's type is filed under: `Foo` for `Foo<T>`,
/// `a::Foo`, `&Foo`; `str`, `[]` for primitives and slices.
fn type_key(node: Node, src: &Source) -> String {
    let node = strip_type(node);
    match node.kind() {
        "scoped_type_identifier" | "scoped_identifier" => field(node, "name")
            .map(|n| src.of(n).to_string())
            .unwrap_or_default(),
        "array_type" | "slice_type" => "[]".into(),
        _ => src.of(node).to_string(),
    }
}

/// A type without its references and type arguments.
fn strip_type(node: Node) -> Node {
    match node.kind() {
        "reference_type" | "pointer_type" => field(node, "type").map(strip_type).unwrap_or(node),
        "generic_type" => field(node, "type").unwrap_or(node),
        _ => node,
    }
}

/// `field: T` on a `Wrapper<Database>`: `Database`.
fn substitute_struct(src: &Source, owner: Node, ty: Node, args: &[Ty]) -> Option<Ty> {
    let ty = strip_type(ty);
    if ty.kind() != "type_identifier" {
        return None;
    }
    let params = field(owner, "type_parameters")?;
    let wanted = src.of(ty);
    let at = named(params)
        .into_iter()
        .filter(|n| n.kind() != "lifetime_parameter" && n.kind() != "lifetime")
        .position(|n| {
            let name = field(n, "name")
                .or_else(|| named(n).into_iter().find(|c| c.kind() == "type_identifier"));
            name.is_some_and(|name| src.of(name) == wanted) || src.of(n) == wanted
        })?;
    args.get(at).cloned()
}

/// `Option<T>` and `Result<T, E>` give `T`.
fn unwrap_once(ty: Ty) -> Option<Ty> {
    match ty {
        Ty::Item(item, args) if matches!(item.name.as_str(), "Option" | "Result" | "Poll") => args
            .into_iter()
            .next()
            .filter(|ty| !matches!(ty, Ty::Prim(p) if p == "_")),
        _ => None,
    }
}

/// What iterating over a value gives, for `for x in &items`.
fn element_of(ty: Ty) -> Option<Ty> {
    match ty {
        Ty::Item(item, args)
            if matches!(
                item.name.as_str(),
                "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "Option"
            ) =>
        {
            args.into_iter().next()
        }
        _ => None,
    }
}

fn dedupe(defs: Vec<Def>) -> Vec<Def> {
    let mut out: Vec<Def> = Vec::new();
    for def in defs {
        let seen = out.iter().any(|other| match (other, &def) {
            (Def::Module(a), Def::Module(b)) => a.same(b),
            (Def::Item(a), Def::Item(b)) => a.same(b),
            (Def::Prim(a), Def::Prim(b)) => a == b,
            _ => false,
        });
        if !seen {
            out.push(def);
        }
    }
    out
}

fn collect_nested_macros(src: &Source, module: &Module, engine: &Engine, index: &mut CrateIndex) {
    // Only from the file's own top: inline modules are read as modules, and
    // the macros at a module's top come from `items_of`.
    if !module.inline.is_empty() {
        return;
    }
    let mut stack = vec![src.root()];
    while let Some(node) = stack.pop() {
        for child in named(node) {
            if child.kind() == "macro_definition" {
                let at_top = node.kind() == "source_file"
                    || (node.kind() == "declaration_list"
                        && node.parent().is_some_and(|p| p.kind() == "mod_item"));
                if !at_top {
                    if let Some(found) = engine.item_from(module, src, child, None) {
                        index
                            .macros
                            .entry(found.name.clone())
                            .or_default()
                            .push(found);
                    }
                }
            } else if matches!(
                child.kind(),
                "function_item"
                    | "block"
                    | "impl_item"
                    | "trait_item"
                    | "declaration_list"
                    | "expression_statement"
            ) && !(child.kind() == "declaration_list" && node.kind() == "mod_item")
            {
                stack.push(child);
            }
        }
    }
}

const PRIMITIVES: &[&str] = &[
    "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64",
    "i128", "isize", "f32", "f64",
];

/// The scope types are read in: a module, what `Self` is, and the generic
/// parameters with the range of their bounds.
#[derive(Clone)]
struct Scope {
    module: Module,
    self_ty: Option<Ty>,
    generics: Vec<(String, Option<(usize, usize)>)>,
}

/// The file a question is about, and the scope at the spot.
struct Here {
    src: Arc<Source>,
    scope: Scope,
}

/// A method or associated item found on a type.
#[derive(Clone, Debug)]
struct Member {
    item: Item,
    /// The trait it is declared by, for a trait method.
    from_trait: Option<Item>,
    /// Provided by a trait rather than written in the type's own block.
    inherited: bool,
}

#[derive(Clone, Copy, Debug)]
enum Unwrap {
    None,
    /// `Some(x)`, `Ok(x)`: what the `Option` or `Result` holds.
    Variant,
    /// `for x in items`.
    Element,
}

/// Where a local or a parameter is bound, and what says its type.
#[derive(Clone, Debug)]
struct Binding {
    /// The name in its pattern.
    at: (usize, usize),
    /// A declared type.
    ty: Option<(usize, usize)>,
    /// A value to infer the type from.
    value: Option<(usize, usize)>,
    unwrap: Unwrap,
    is_self: bool,
}

/// The identifier in a pattern that binds `name`, if any.
fn binds<'t>(pattern: Node<'t>, name: &str, src: &Source) -> Option<Node<'t>> {
    let mut stack = vec![pattern];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "identifier" | "shorthand_field_identifier" => {
                let parent = node.parent();
                let is_path = parent.is_some_and(|p| {
                    matches!(
                        p.kind(),
                        "scoped_identifier" | "tuple_struct_pattern" | "struct_pattern"
                    ) && field(p, "type").is_some_and(|t| t.id() == node.id())
                        || p.kind() == "scoped_identifier"
                });
                if src.of(node) == name && !is_path {
                    return Some(node);
                }
            }
            "self" if name == "self" => return Some(node),
            _ => stack.extend(named(node)),
        }
    }
    None
}

/// The pattern binds through `Some(…)`/`Ok(…)`: what the value holds.
fn through_variant(pattern: Node, src: &Source) -> bool {
    pattern.kind() == "tuple_struct_pattern"
        && field(pattern, "type")
            .is_some_and(|t| matches!(src.of(t), "Some" | "Ok" | "Err" | "Ready"))
}

/// The binding a name used at `node` refers to: a `let`, a parameter, a
/// closure's parameter, a `match` arm, `if let`, `for`.
fn binding(ctx: &Here, node: Node, name: &str) -> Option<Binding> {
    let src = &ctx.src;
    let mut child = node;
    for parent in ancestors(node) {
        match parent.kind() {
            "block" | "source_file" | "declaration_list" => {
                let mut found: Option<Binding> = None;
                for statement in named(parent) {
                    if statement.start_byte() >= child.start_byte() {
                        break;
                    }
                    if statement.kind() != "let_declaration" || statement.id() == child.id() {
                        continue;
                    }
                    let Some(pattern) = field(statement, "pattern") else {
                        continue;
                    };
                    if let Some(at) = binds(pattern, name, src) {
                        let plain = at.id() == pattern.id()
                            || (pattern.kind() == "mut_pattern"
                                && named(pattern).first().is_some_and(|n| n.id() == at.id()));
                        found = Some(Binding {
                            at: (at.start_byte(), at.end_byte()),
                            ty: if plain {
                                field(statement, "type").map(|t| (t.start_byte(), t.end_byte()))
                            } else {
                                None
                            },
                            value: field(statement, "value")
                                .filter(|_| plain || through_variant(pattern, src))
                                .map(|v| (v.start_byte(), v.end_byte())),
                            unwrap: if plain { Unwrap::None } else { Unwrap::Variant },
                            is_self: false,
                        });
                    }
                }
                if found.is_some() {
                    return found;
                }
            }
            "function_item" | "closure_expression" => {
                let params = field(parent, "parameters")?;
                for param in named(params) {
                    if param.kind() == "self_parameter" && name == "self" {
                        return Some(Binding {
                            at: (param.start_byte(), param.end_byte()),
                            ty: None,
                            value: None,
                            unwrap: Unwrap::None,
                            is_self: true,
                        });
                    }
                    let pattern = if param.kind() == "parameter" {
                        field(param, "pattern")
                    } else {
                        Some(param)
                    };
                    let Some(pattern) = pattern else { continue };
                    if let Some(at) = binds(pattern, name, src) {
                        let plain = at.id() == pattern.id();
                        return Some(Binding {
                            at: (at.start_byte(), at.end_byte()),
                            ty: if plain && param.kind() == "parameter" {
                                field(param, "type").map(|t| (t.start_byte(), t.end_byte()))
                            } else {
                                None
                            },
                            value: None,
                            unwrap: Unwrap::None,
                            is_self: false,
                        });
                    }
                }
                if parent.kind() == "function_item" {
                    return None;
                }
            }
            "match_arm" => {
                if let Some(pattern) = field(parent, "pattern") {
                    if pattern.id() != child.id() {
                        let shape = named(pattern).first().copied().unwrap_or(pattern);
                        if let Some(at) = binds(pattern, name, src) {
                            let value = parent
                                .parent()
                                .and_then(|block| block.parent())
                                .and_then(|m| field(m, "value"))
                                .filter(|_| through_variant(shape, src));
                            return Some(Binding {
                                at: (at.start_byte(), at.end_byte()),
                                ty: None,
                                value: value.map(|v| (v.start_byte(), v.end_byte())),
                                unwrap: Unwrap::Variant,
                                is_self: false,
                            });
                        }
                    }
                }
            }
            "if_expression" | "while_expression" => {
                let in_body = field(parent, "consequence")
                    .or_else(|| field(parent, "body"))
                    .is_some_and(|body| body.id() == child.id());
                if in_body {
                    if let Some(condition) = field(parent, "condition") {
                        let lets: Vec<Node> = if condition.kind() == "let_condition" {
                            vec![condition]
                        } else {
                            named(condition)
                                .into_iter()
                                .filter(|n| n.kind() == "let_condition")
                                .collect()
                        };
                        for one in lets {
                            let Some(pattern) = field(one, "pattern") else {
                                continue;
                            };
                            if let Some(at) = binds(pattern, name, src) {
                                let plain = at.id() == pattern.id();
                                return Some(Binding {
                                    at: (at.start_byte(), at.end_byte()),
                                    ty: None,
                                    value: field(one, "value")
                                        .filter(|_| plain || through_variant(pattern, src))
                                        .map(|v| (v.start_byte(), v.end_byte())),
                                    unwrap: if plain { Unwrap::None } else { Unwrap::Variant },
                                    is_self: false,
                                });
                            }
                        }
                    }
                }
            }
            "for_expression" => {
                let in_body = field(parent, "body").is_some_and(|body| body.id() == child.id());
                if in_body {
                    if let Some(pattern) = field(parent, "pattern") {
                        if let Some(at) = binds(pattern, name, src) {
                            let plain = at.id() == pattern.id();
                            return Some(Binding {
                                at: (at.start_byte(), at.end_byte()),
                                ty: None,
                                value: field(parent, "value")
                                    .filter(|_| plain)
                                    .map(|v| (v.start_byte(), v.end_byte())),
                                unwrap: Unwrap::Element,
                                is_self: false,
                            });
                        }
                    }
                }
            }
            "impl_item" | "trait_item" | "mod_item" => return None,
            _ => {}
        }
        child = parent;
    }
    None
}

/// The file asked about: its real path, and the editor's copy parsed.
fn open(root: &Path, path: &str, text: Option<&str>) -> Option<(Arc<Graph>, Arc<Source>)> {
    if !path.to_ascii_lowercase().ends_with(".rs") {
        return None;
    }
    let real = crate::files::resolve(root, path, true).ok()?;
    let graph = cargo::graph(root);
    let source = match text {
        Some(text) => Arc::new(Source::new(real, text.to_string())?),
        None => load(&real)?,
    };
    Some((graph, source))
}

// --- ⌘-click -----------------------------------------------------------------------

/// Where ⌘-click on a Rust name goes.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Answer {
    pub targets: Vec<Jump>,
    /// For a list: `Implementations of handle()`.
    pub title: Option<String>,
    /// Something to say: a crate whose source is not on this machine.
    pub note: Option<String>,
}

/// What the name at `offset` (UTF-16) is defined as. `None` leaves it to
/// the index (a definition's own name, or anything this cannot follow).
pub fn definition(root: &Path, path: &str, offset: u32, text: Option<&str>) -> Option<Answer> {
    let (graph, src) = open(root, path, text)?;
    let byte = byte_at_utf16(&src.text, offset);
    let engine = Engine::new(graph, Some(src.clone()));
    let found = engine.what_is(&src, byte)?;
    let answer = engine.answer(found);
    // Nothing found and nothing to say: the index by name may know.
    (!answer.targets.is_empty() || answer.note.is_some()).then_some(answer)
}

/// What a name resolved to.
enum Found {
    Defs(Vec<Def>, Option<Ty>),
    /// A local or a parameter, in this file.
    Local(Binding, Option<Ty>),
    /// A trait's method, and the blocks that implement it.
    TraitMethod(Item, Vec<Item>),
    /// A crate this machine does not have the source of.
    Missing(String),
}

impl Engine {
    fn here(&self, src: &Arc<Source>, node: Node) -> Here {
        let module = self.module_at(src, node.start_byte());
        // What the blocks around the spot bring in: `use` lines inside a
        // function, structs written in one.
        let mut names: Vec<(String, BlockName)> = Vec::new();
        for block in ancestors(node).filter(|n| n.kind() == "block") {
            for child in named(block) {
                if child.kind() == "use_declaration" {
                    for entry in uses_of(child, src) {
                        if let Some(alias) = entry.alias {
                            names.push((alias, BlockName::Use(entry.path)));
                        }
                    }
                } else if ITEM_KINDS.contains(&child.kind()) && child.kind() != "mod_item" {
                    if let Some(item) = self.item_from(&module, src, child, None) {
                        names.push((item.name.clone(), BlockName::Item(item)));
                    }
                }
            }
        }
        *self.block.borrow_mut() = (!names.is_empty()).then(|| (module.key(), names));
        let scope = self.scope_at(&module, src, node);
        Here {
            src: src.clone(),
            scope,
        }
    }

    /// What the name at `byte` is.
    fn what_is(&self, src: &Arc<Source>, byte: usize) -> Option<Found> {
        let root = src.root();
        let mut node = root.descendant_for_byte_range(byte, byte)?;
        // The caret right after a name.
        if !is_name(node) && byte > 0 {
            if let Some(before) = root.descendant_for_byte_range(byte - 1, byte - 1) {
                if is_name(before) {
                    node = before;
                }
            }
        }
        if !is_name(node) {
            return None;
        }
        let parent = node.parent()?;
        let ctx = self.here(src, node);
        let text = src.of(node).to_string();

        // `mod foo;` goes to its file.
        if parent.kind() == "mod_item" && field(parent, "name").is_some_and(|n| n.id() == node.id())
        {
            if field(parent, "body").is_some() {
                return None;
            }
            return self
                .module_from_decl(&self.module_at(src, parent.start_byte()), src, parent)
                .map(|m| Found::Defs(vec![Def::Module(m)], None));
        }
        // Any other definition's own name: the usages, from the index.
        if is_definition_name(node, parent) {
            return None;
        }

        // Inside an attribute: `#[name]`, `#[a::name]`, `#[derive(Name)]`.
        if let Some(attribute) = ancestors(node).find(|n| n.kind() == "attribute") {
            return self.in_attribute(&ctx, attribute, node);
        }
        // A macro's name.
        if let Some(invocation) = ancestors(node).find(|n| n.kind() == "macro_invocation") {
            let name_node = field(invocation, "macro")?;
            if name_node.start_byte() <= node.start_byte()
                && node.end_byte() <= name_node.end_byte()
            {
                return self.macro_named(&ctx, name_node, node);
            }
            // Inside the tokens: read as a plain name, as far as that goes.
        }
        // A `use` line.
        if ancestors(node).any(|n| n.kind() == "use_declaration") {
            let path = use_prefix_at(node, src)?;
            let path: Vec<String> = if path.last().is_some_and(|l| l == "self") && path.len() > 1 {
                path[..path.len() - 1].to_vec()
            } else {
                path
            };
            return Some(self.defs_or_missing(&ctx, &path, Vec::new()));
        }
        match parent.kind() {
            // `value.field` and `value.method()`.
            "field_expression" if field(parent, "field").is_some_and(|f| f.id() == node.id()) => {
                let value = field(parent, "value")?;
                let receiver = self.infer(&ctx, value, 0)?;
                let called = parent.parent().is_some_and(|p| {
                    p.kind() == "call_expression"
                        && field(p, "function").is_some_and(|f| f.id() == parent.id())
                }) || parent
                    .parent()
                    .is_some_and(|p| p.kind() == "generic_function");
                if !called {
                    if let Some((found, ty)) = self.field_type(&receiver, &text) {
                        return Some(Found::Defs(vec![Def::Item(found)], ty));
                    }
                }
                let methods = self.method(&receiver, &text);
                return self.methods_found(methods, &text);
            }
            // `Struct { field: value }`.
            "field_initializer"
            | "field_pattern"
            | "shorthand_field_initializer"
            | "base_field_initializer"
                if node.kind() == "field_identifier"
                    || node.kind() == "shorthand_field_identifier"
                    || parent.kind() == "shorthand_field_initializer" =>
            {
                if parent.kind() == "shorthand_field_initializer" {
                    if let Some(binding) = binding(&ctx, node, &text) {
                        let ty = self.binding_type(&ctx, &binding, 0);
                        return Some(Found::Local(binding, ty));
                    }
                }
                let structure = ancestors(node)
                    .find(|n| matches!(n.kind(), "struct_expression" | "struct_pattern"))?;
                let name = field(structure, "name").or_else(|| field(structure, "type"))?;
                let mut path = Vec::new();
                path_segments(name, src, &mut path);
                let owner = self
                    .resolve_path(&ctx.scope.module, &path, ctx.scope.self_ty.as_ref())
                    .into_iter()
                    .find_map(|def| match def {
                        Def::Item(item) if item.kind == "struct" || item.kind == "union" => {
                            Some(Ty::Item(item, Vec::new()))
                        }
                        Def::Item(item) if item.kind == "type" => self.alias_target(&item),
                        Def::Item(item) if item.kind == "variant" => {
                            Some(Ty::Item(item, Vec::new()))
                        }
                        _ => None,
                    })?;
                if let Ty::Item(variant, _) = &owner {
                    if variant.kind == "variant" {
                        let fields = self.variant_fields(variant);
                        return fields
                            .into_iter()
                            .find(|f| f.name == text)
                            .map(|f| Found::Defs(vec![Def::Item(f)], None));
                    }
                }
                let (found, ty) = self.field_type(&owner, &text)?;
                return Some(Found::Defs(vec![Def::Item(found)], ty));
            }
            _ => {}
        }
        // A segment of a path: `a::b::C`, `Type::new`.
        if let Some(path) = path_up_to(node, src) {
            if path.len() > 1
                || matches!(
                    parent.kind(),
                    "scoped_identifier" | "scoped_type_identifier"
                )
            {
                return Some(self.defs_or_missing(&ctx, &path, Vec::new()));
            }
        }
        // A plain name: a local first, then what the module sees.
        if node.kind() == "identifier" || node.kind() == "self" {
            if let Some(binding) = binding(&ctx, node, &text) {
                // The binding's own name: its usages, as before.
                if binding.at == (node.start_byte(), node.end_byte()) {
                    return None;
                }
                let ty = self.binding_type(&ctx, &binding, 0);
                return Some(Found::Local(binding, ty));
            }
        }
        if node.kind() == "type_identifier" {
            if text == "Self" {
                return match &ctx.scope.self_ty {
                    Some(Ty::Item(item, _)) => {
                        Some(Found::Defs(vec![Def::Item(item.clone())], None))
                    }
                    Some(Ty::Traits(traits)) => Some(Found::Defs(
                        traits.iter().cloned().map(Def::Item).collect(),
                        None,
                    )),
                    _ => None,
                };
            }
            if let Some((_, _)) = ctx.scope.generics.iter().rev().find(|(n, _)| *n == text) {
                return self
                    .generic_param(src, node, &text)
                    .map(|b| Found::Local(b, None));
            }
        }
        let path = vec![text.clone()];
        let block_items = self.block_items(&ctx, node, &text);
        if !block_items.is_empty() {
            return Some(Found::Defs(block_items, None));
        }
        let found = self.resolve_path(&ctx.scope.module, &path, ctx.scope.self_ty.as_ref());
        if found.is_empty() {
            return None;
        }
        Some(Found::Defs(found, None))
    }

    fn variant_fields(&self, variant: &Item) -> Vec<Item> {
        let Some(src) = self.source(&variant.module.file) else {
            return Vec::new();
        };
        let Some(node) = src.node_at(variant.range) else {
            return Vec::new();
        };
        let Some(body) = field(node, "body") else {
            return Vec::new();
        };
        named(body)
            .into_iter()
            .filter(|f| f.kind() == "field_declaration")
            .filter_map(|f| {
                let mut item = self.item_from(&variant.module, &src, f, Some(node))?;
                item.kind = "field";
                Some(item)
            })
            .collect()
    }

    /// Items declared inside the function or block around `node`.
    fn block_items(&self, ctx: &Here, node: Node, name: &str) -> Vec<Def> {
        let src = &ctx.src;
        let mut out = Vec::new();
        for block in ancestors(node).filter(|n| n.kind() == "block") {
            for child in named(block) {
                if ITEM_KINDS.contains(&child.kind())
                    && child.kind() != "mod_item"
                    && field(child, "name").is_some_and(|n| src.of(n) == name)
                {
                    out.extend(
                        self.item_from(&ctx.scope.module, src, child, None)
                            .map(Def::Item),
                    );
                }
                if child.kind() == "use_declaration" {
                    for entry in uses_of(child, src) {
                        if entry.alias.as_deref() == Some(name) {
                            out.extend(self.resolve_use(&ctx.scope.module, &entry.path));
                        }
                    }
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        out
    }

    fn generic_param(&self, src: &Source, node: Node, name: &str) -> Option<Binding> {
        for owner in ancestors(node) {
            let Some(params) = field(owner, "type_parameters") else {
                continue;
            };
            for param in named(params) {
                let id = field(param, "name").or_else(|| {
                    named(param)
                        .into_iter()
                        .find(|n| n.kind() == "type_identifier")
                });
                if let Some(id) = id {
                    if src.of(id) == name {
                        return Some(Binding {
                            at: (id.start_byte(), id.end_byte()),
                            ty: None,
                            value: None,
                            unwrap: Unwrap::None,
                            is_self: false,
                        });
                    }
                }
            }
        }
        None
    }

    /// A path's definitions, or a note that its crate is not on this machine.
    fn defs_or_missing(&self, ctx: &Here, path: &[String], _extra: Vec<Def>) -> Found {
        let found = self.resolve_path(&ctx.scope.module, path, ctx.scope.self_ty.as_ref());
        if !found.is_empty() {
            return Found::Defs(found, None);
        }
        // Brought in by a `use` from a crate that is not on this machine.
        let mut path = path.to_vec();
        if let Some(first) = path.first().cloned() {
            if let Some(src) = self.source(&ctx.scope.module.file) {
                for item in self.items_of(&src, &ctx.scope.module) {
                    if item.kind() != "use_declaration" {
                        continue;
                    }
                    if let Some(entry) = uses_of(item, &src)
                        .into_iter()
                        .find(|e| e.alias.as_deref() == Some(first.as_str()))
                    {
                        path = entry.path;
                        break;
                    }
                }
            }
        }
        if let Some(first) = path.first() {
            let declared = ctx
                .scope
                .module
                .krate
                .pkg
                .as_ref()
                .is_some_and(|pkg| pkg.deps.iter().any(|dep| &dep.alias == first));
            if declared && self.extern_crate(&ctx.scope.module, first).is_none() {
                return Found::Missing(first.clone());
            }
            if cargo::SYSROOT_CRATES.contains(&first.as_str())
                && self.sysroot_crate(first).is_none()
            {
                return Found::Missing(first.clone());
            }
        }
        Found::Defs(Vec::new(), None)
    }

    fn methods_found(&self, methods: Vec<Member>, name: &str) -> Option<Found> {
        let first = methods.first()?.clone();
        // A trait's own declaration: the trait, and who implements it.
        let in_trait = first.from_trait.as_ref().is_some_and(|t| {
            first.item.owner == Some(t.range) && first.item.module.file == t.module.file
        });
        if in_trait {
            let trait_item = first.from_trait.clone()?;
            let impls = self.trait_impls(&trait_item, name);
            return Some(Found::TraitMethod(first.item, impls));
        }
        Some(Found::Defs(vec![Def::Item(first.item)], None))
    }

    fn in_attribute(&self, ctx: &Here, attribute: Node, node: Node) -> Option<Found> {
        let src = &ctx.src;
        let path_node = named(attribute).into_iter().next()?;
        if path_node.start_byte() <= node.start_byte() && node.end_byte() <= path_node.end_byte() {
            let mut path = Vec::new();
            path_segments(path_node, src, &mut path);
            // Up to the clicked segment.
            let upto = path_up_to(node, src).unwrap_or_else(|| path.clone());
            if upto.len() == 1 && BUILTIN_ATTRIBUTES.contains(&upto[0].as_str()) {
                return None;
            }
            return Some(self.defs_or_missing(ctx, &upto, Vec::new()));
        }
        // Inside `derive(...)`: a derive macro, or the trait of that name.
        let head = src.of(path_node);
        if head == "derive" || head.ends_with("::derive") {
            let name = src.of(node).to_string();
            let mut path = Vec::new();
            // `serde::Serialize` written in full.
            if let Some(prev) = node.prev_sibling() {
                if src.of(prev) == "::" {
                    let tokens = src.text[..node.start_byte()]
                        .rsplit([',', '('])
                        .next()
                        .unwrap_or("");
                    path.extend(
                        tokens
                            .split("::")
                            .map(|p| p.trim().to_string())
                            .filter(|p| !p.is_empty()),
                    );
                }
            }
            path.push(name.clone());
            let found = self.resolve_path(&ctx.scope.module, &path, None);
            // The derive macro first, then a trait of the same name.
            let mut ranked: Vec<Def> = found
                .iter()
                .filter(|def| matches!(def, Def::Item(item) if item.kind == "function" || item.kind == "macro"))
                .cloned()
                .collect();
            ranked.extend(found.into_iter().filter(|def| !matches!(def, Def::Item(item) if item.kind == "function" || item.kind == "macro")));
            return Some(Found::Defs(dedupe(ranked), None));
        }
        None
    }

    fn macro_named(&self, ctx: &Here, name_node: Node, clicked: Node) -> Option<Found> {
        let src = &ctx.src;
        let mut path = Vec::new();
        path_segments(name_node, src, &mut path);
        let upto = path_up_to(clicked, src).unwrap_or_else(|| path.clone());
        if upto.len() > 1 || path.len() > 1 {
            return Some(self.defs_or_missing(ctx, &upto, Vec::new()));
        }
        let name = path.first()?.clone();
        // In this file, then this crate, then imported, then the standard
        // library's.
        let mut found: Vec<Def> = Vec::new();
        let mut stack = vec![src.root()];
        while let Some(node) = stack.pop() {
            for child in named(node) {
                if child.kind() == "macro_definition" {
                    if field(child, "name").is_some_and(|n| src.of(n) == name) {
                        found.extend(
                            self.item_from(&ctx.scope.module, src, child, None)
                                .map(Def::Item),
                        );
                    }
                } else if child.child_count() > 0
                    && !matches!(child.kind(), "token_tree" | "string_literal")
                {
                    stack.push(child);
                }
            }
        }
        if found.is_empty() {
            found.extend(
                self.crate_macros(&ctx.scope.module, &name)
                    .into_iter()
                    .map(Def::Item),
            );
        }
        if found.is_empty() {
            found.extend(
                self.resolve_path(&ctx.scope.module, std::slice::from_ref(&name), None)
                    .into_iter()
                    .filter(|def| matches!(def, Def::Item(item) if item.kind == "macro" || item.kind == "function")),
            );
        }
        if found.is_empty() {
            found.extend(self.std_macro(&name).into_iter().map(Def::Item));
        }
        if found.is_empty()
            && self.graph.sysroot("std").is_none()
            && STD_MACROS.contains(&name.as_str())
        {
            return Some(Found::Missing("std".into()));
        }
        Some(Found::Defs(found, None))
    }

    fn std_macro(&self, name: &str) -> Vec<Item> {
        let mut out = Vec::new();
        for (krate, file) in STD_MACRO_FILES {
            let Some(pkg) = self.graph.sysroot(krate) else {
                continue;
            };
            let Some(root) = self.package_root(&pkg) else {
                continue;
            };
            let path = pkg.dir.join(file);
            let Some(src) = self.source(&path) else {
                continue;
            };
            let module = Module {
                file: path.clone(),
                dir: path.parent().map(Path::to_path_buf).unwrap_or_default(),
                path: vec!["macros".into()],
                ..root
            };
            let mut stack = vec![src.root()];
            while let Some(node) = stack.pop() {
                for child in named(node) {
                    if child.kind() == "macro_definition" {
                        if field(child, "name").is_some_and(|n| src.of(n) == name) {
                            out.extend(self.item_from(&module, &src, child, None));
                        }
                    } else if matches!(
                        child.kind(),
                        "mod_item" | "declaration_list" | "attribute_item"
                    ) {
                        stack.push(child);
                    }
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        out
    }

    fn answer(&self, found: Found) -> Answer {
        match found {
            Found::Defs(defs, _) => {
                let targets: Vec<Jump> = defs.iter().filter_map(|def| self.jump(def)).collect();
                Answer {
                    targets,
                    ..Answer::default()
                }
            }
            Found::Local(binding, _) => {
                let Some(src) = &self.overlay else {
                    return Answer::default();
                };
                let (line, column) = src.position(binding.at.0);
                let path = self.graph.window_path(&src.path).unwrap_or_default();
                Answer {
                    targets: vec![Jump {
                        text: src.line_text(line),
                        dependency: cargo::is_virtual(&path),
                        path,
                        line,
                        column,
                        kind: "variable",
                        note: None,
                    }],
                    ..Answer::default()
                }
            }
            Found::TraitMethod(declared, impls) => {
                let mut targets: Vec<Jump> = self.jump_to_item(&declared).into_iter().collect();
                targets.extend(impls.iter().filter_map(|item| self.jump_to_item(item)));
                let title = (targets.len() > 1).then(|| {
                    format!(
                        "{}() · the trait's and {} implementation{}",
                        declared.name,
                        impls.len(),
                        if impls.len() == 1 { "" } else { "s" }
                    )
                });
                Answer {
                    targets,
                    title,
                    note: None,
                }
            }
            Found::Missing(name) => Answer {
                targets: Vec::new(),
                title: None,
                note: Some(if cargo::SYSROOT_CRATES.contains(&name.as_str()) {
                    format!("The source of {name} is not on this machine: `rustup component add rust-src` installs it")
                } else {
                    format!("The source of the {name} crate is not on this machine yet: a `cargo build` or `cargo fetch` downloads it")
                }),
            },
        }
    }
}

fn is_name(node: Node) -> bool {
    matches!(
        node.kind(),
        "identifier"
            | "type_identifier"
            | "field_identifier"
            | "shorthand_field_identifier"
            | "primitive_type"
            | "self"
            | "super"
            | "crate"
    )
}

/// The name of something being defined here, not used.
fn is_definition_name(node: Node, parent: Node) -> bool {
    let named_here = field(parent, "name").is_some_and(|n| n.id() == node.id());
    named_here
        && matches!(
            parent.kind(),
            "function_item"
                | "function_signature_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "trait_item"
                | "type_item"
                | "const_item"
                | "static_item"
                | "macro_definition"
                | "enum_variant"
                | "field_declaration"
                | "associated_type"
        )
}

/// The path a node is the last segment of, written in the code: `a::b` for
/// a click on `b` in `a::b::c`.
fn path_up_to(node: Node, src: &Source) -> Option<Vec<String>> {
    let parent = node.parent()?;
    match parent.kind() {
        "scoped_identifier" | "scoped_type_identifier" => {
            if field(parent, "name").is_some_and(|n| n.id() == node.id()) {
                let mut out = Vec::new();
                path_segments(parent, src, &mut out);
                // A click on the last segment of a longer path: its own path.
                Some(out)
            } else {
                // A click on the path part: the path is the whole path child.
                let mut out = Vec::new();
                path_segments(node, src, &mut out);
                Some(out)
            }
        }
        "generic_type" => path_up_to(parent, src).or_else(|| Some(vec![src.of(node).to_string()])),
        _ => Some(vec![src.of(node).to_string()]),
    }
}

// --- the hover ---------------------------------------------------------------------

/// What the hover shows for a Rust name.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Info {
    pub name: String,
    pub kind: &'static str,
    pub path: String,
    pub line: u32,
    pub signature: String,
    pub doc: String,
    /// Where it lives: `laravel::config::database`.
    pub container: String,
    pub count: u32,
}

/// The hover for the name at `offset` (UTF-16).
pub fn quick_info(root: &Path, path: &str, offset: u32, text: Option<&str>) -> Option<Info> {
    let (graph, src) = open(root, path, text)?;
    let byte = byte_at_utf16(&src.text, offset);
    let engine = Engine::new(graph, Some(src.clone()));
    // The definition's own name: what it is, from here.
    let node = src.root().descendant_for_byte_range(byte, byte)?;
    if let Some(parent) = node.parent() {
        if is_definition_name(node, parent) {
            let module = engine.module_at(&src, byte);
            let owner = ancestors(parent).find(|n| {
                matches!(
                    n.kind(),
                    "impl_item" | "trait_item" | "enum_item" | "struct_item" | "union_item"
                )
            });
            if let Some(item) = engine.item_from(&module, &src, parent, owner) {
                return engine.info_for_item(&item, 1);
            }
        }
    }
    // A `let`, a parameter or a pattern's own name: the variable and its
    // type, as on any of its uses.
    let own_binding = || -> Option<Found> {
        let mut at = node;
        if !is_name(at) && byte > 0 {
            at = src.root().descendant_for_byte_range(byte - 1, byte - 1)?;
        }
        if at.kind() != "identifier" {
            return None;
        }
        // A `let` is only seen from after it: ask from what follows it.
        let from = ancestors(at)
            .find(|n| n.kind() == "let_declaration")
            .and_then(|statement| statement.next_sibling())
            .unwrap_or(at);
        let ctx = engine.here(&src, from);
        let binding = binding(&ctx, from, src.of(at))?;
        if binding.at != (at.start_byte(), at.end_byte()) {
            return None;
        }
        let ty = engine.binding_type(&ctx, &binding, 0);
        Some(Found::Local(binding, ty))
    };
    match engine.what_is(&src, byte).or_else(own_binding)? {
        Found::Defs(defs, ty) => {
            let count = defs.len() as u32;
            let def = defs.into_iter().next()?;
            match def {
                Def::Item(item) => {
                    let mut info = engine.info_for_item(&item, count)?;
                    if item.kind == "field" {
                        if let Some(ty) = ty {
                            info.signature = format!("{}\n// {}", info.signature, ty.name())
                                .trim()
                                .to_string();
                            info.signature =
                                info.signature.lines().next().unwrap_or("").to_string();
                        }
                    }
                    Some(info)
                }
                Def::Module(module) => engine.info_for_module(&module),
                Def::Prim(_) => None,
            }
        }
        Found::TraitMethod(item, impls) => {
            let mut info = engine.info_for_item(&item, 1 + impls.len() as u32)?;
            info.count = 1 + impls.len() as u32;
            Some(info)
        }
        Found::Local(binding, ty) => {
            let pattern = src.node_at(binding.at)?;
            let declaration = ancestors(pattern).find(|n| {
                matches!(
                    n.kind(),
                    "let_declaration"
                        | "parameter"
                        | "self_parameter"
                        | "let_condition"
                        | "for_expression"
                        | "match_arm"
                        | "closure_parameters"
                        | "type_parameters"
                )
            });
            let (line, _) = src.position(binding.at.0);
            let name = src.of(pattern).to_string();
            let signature = match declaration.map(|d| d.kind()) {
                Some("parameter") | Some("self_parameter") => {
                    let d = declaration?;
                    src.of(d).to_string()
                }
                Some("type_parameters") => {
                    let param = ancestors(pattern).next().unwrap_or(pattern);
                    src.of(param).to_string()
                }
                _ => {
                    let mutable = declaration
                        .filter(|d| d.kind() == "let_declaration")
                        .is_some_and(|d| named(d).iter().any(|n| n.kind() == "mutable_specifier"))
                        || pattern.parent().is_some_and(|p| p.kind() == "mut_pattern");
                    let ty = ty.map(|t| format!(": {}", t.name())).unwrap_or_default();
                    format!("let {}{name}{ty}", if mutable { "mut " } else { "" })
                }
            };
            Some(Info {
                name,
                kind: "variable",
                path: engine.graph.window_path(&src.path).unwrap_or_default(),
                line,
                signature,
                doc: String::new(),
                container: String::new(),
                count: 1,
            })
        }
        Found::Missing(_) => None,
    }
}

impl Engine {
    fn info_for_module(&self, module: &Module) -> Option<Info> {
        let src = self.source(&module.file)?;
        let path = self.graph.window_path(&module.file)?;
        // `//!` lines at the top of the file.
        let doc = if module.inline.is_empty() {
            inner_docs(&src)
        } else {
            String::new()
        };
        Some(Info {
            name: module
                .path
                .last()
                .cloned()
                .unwrap_or_else(|| module.krate.name()),
            kind: "module",
            path,
            line: 1,
            signature: if module.path.is_empty() {
                format!("crate {}", module.krate.name())
            } else {
                format!("mod {}", module.path.last().cloned().unwrap_or_default())
            },
            doc,
            container: {
                let mut parts = vec![module.krate.name()];
                parts.extend(
                    module.path[..module.path.len().saturating_sub(1)]
                        .iter()
                        .cloned(),
                );
                parts.join("::")
            },
            count: 1,
        })
    }

    fn info_for_item(&self, item: &Item, count: u32) -> Option<Info> {
        let src = self.source(&item.module.file)?;
        let node = src.node_at(item.range)?;
        let path = self.graph.window_path(&item.module.file)?;
        let (line, _) = src.position(item.name_range.0);
        let mut signature = signature_of(&src, node);
        let mut container = item.module.display();
        if let Some(owner) = item.owner.and_then(|range| src.node_at(range)) {
            match owner.kind() {
                "impl_item" | "trait_item" => {
                    let head = header_of(&src, owner);
                    signature = format!("{head}\n{signature}");
                }
                "enum_item" | "struct_item" | "union_item" => {
                    let owner_name = field(owner, "name").map(|n| src.of(n)).unwrap_or("");
                    container = format!("{container}::{owner_name}");
                    if item.kind == "variant" {
                        signature = format!("{owner_name}::{signature}");
                    }
                }
                _ => {}
            }
        }
        Some(Info {
            name: item.name.clone(),
            kind: item.kind,
            path,
            line,
            signature,
            doc: docs_of(&src, node),
            container,
            count,
        })
    }
}

/// An item's header as written, up to its body, the indentation its lines
/// share taken off. A constant keeps a short value.
fn signature_of(src: &Source, node: Node) -> String {
    let start = node.start_byte();
    let end = match node.kind() {
        "function_item" | "impl_item" | "trait_item" | "struct_item" | "enum_item"
        | "union_item" | "mod_item" => field(node, "body")
            .map(|b| b.start_byte())
            .unwrap_or(node.end_byte()),
        "const_item" | "static_item" => match field(node, "value") {
            Some(value) if value.end_byte() - value.start_byte() <= 40 => node.end_byte(),
            Some(value) => value.start_byte(),
            None => node.end_byte(),
        },
        "macro_definition" => {
            return format!(
                "macro_rules! {}",
                field(node, "name").map(|n| src.of(n)).unwrap_or("")
            );
        }
        "enum_variant" | "field_declaration" => node.end_byte(),
        _ => node.end_byte(),
    };
    let text = src.text[start..end.max(start)].trim_end();
    let text = text
        .trim_end_matches('=')
        .trim_end()
        .trim_end_matches(';')
        .trim_end();
    let lines: Vec<&str> = text.lines().take(16).collect();
    // The first line starts at the node, so its indentation is the line's.
    let line_start = src.text[..start].rfind('\n').map(|at| at + 1).unwrap_or(0);
    let lead = src.text[line_start..start].len();
    let mut out: Vec<String> = Vec::new();
    for (at, one) in lines.iter().enumerate() {
        if at == 0 {
            out.push(one.to_string());
        } else {
            let cut = one.len() - one.trim_start().len();
            out.push(one[cut.min(lead)..].to_string());
        }
    }
    out.join("\n")
}

/// `impl<T> Display for Wrapper<T>`, `trait Store: Send`.
fn header_of(src: &Source, node: Node) -> String {
    let end = field(node, "body")
        .map(|b| b.start_byte())
        .unwrap_or(node.end_byte());
    let text = src.text[node.start_byte()..end].trim();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The `///` and `/** */` comments over an item, markers off, and any
/// `#[doc = "…"]`.
fn docs_of(src: &Source, node: Node) -> String {
    let mut lines: Vec<String> = Vec::new();
    for one in leading(node) {
        let text = src.of(one);
        match one.kind() {
            "line_comment" => {
                let Some(rest) = text.strip_prefix("///") else {
                    continue;
                };
                if rest.starts_with('/') {
                    continue;
                }
                lines.push(
                    rest.strip_prefix(' ')
                        .unwrap_or(rest)
                        .trim_end()
                        .to_string(),
                );
            }
            "block_comment" if text.starts_with("/**") && !text.starts_with("/***") => {
                let body = text.trim_start_matches("/**").trim_end_matches("*/");
                let mut block: Vec<String> = body
                    .lines()
                    .map(|line| {
                        let line = line.trim_start();
                        let line = line.strip_prefix('*').unwrap_or(line);
                        line.strip_prefix(' ')
                            .unwrap_or(line)
                            .trim_end()
                            .to_string()
                    })
                    .collect();
                block.reverse();
                lines.extend(block);
            }
            "attribute_item" => {
                let squeezed = text.trim();
                if let Some(rest) = squeezed.strip_prefix("#[doc") {
                    if let Some(open) = rest.find('"') {
                        let value = &rest[open + 1..];
                        if let Some(close) = value.rfind('"') {
                            lines.push(value[..close].replace("\\n", "\n").trim().to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    lines.reverse();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.truncate(80);
    lines.join("\n")
}

/// `//!` lines at the top of a file: the module's own documentation.
fn inner_docs(src: &Source) -> String {
    let mut lines: Vec<String> = Vec::new();
    for child in named(src.root()) {
        let text = src.of(child);
        if child.kind() == "line_comment" {
            if let Some(rest) = text.strip_prefix("//!") {
                lines.push(
                    rest.strip_prefix(' ')
                        .unwrap_or(rest)
                        .trim_end()
                        .to_string(),
                );
                continue;
            }
            continue;
        }
        if child.kind() == "inner_attribute_item" {
            continue;
        }
        break;
    }
    lines.truncate(80);
    lines.join("\n")
}

// --- autocomplete --------------------------------------------------------------------

/// One name the list offers after `.` or `::`.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct MemberItem {
    pub name: String,
    /// `method`, `property`, `constant`, `case`, `function`, `class`,
    /// `enum`, `trait`, `type`, `namespace` or `macro`.
    pub kind: &'static str,
    #[serde(rename = "static")]
    pub is_static: bool,
    pub visibility: &'static str,
    pub signature: Option<String>,
    pub summary: Option<String>,
    pub class: String,
    pub inherited: bool,
}

/// What can follow the `.` or `::` before the caret: `(receiver, access, items)`.
pub fn members(
    root: &Path,
    path: &str,
    offset: u32,
    text: &str,
) -> Option<(String, &'static str, u32, Vec<MemberItem>)> {
    let byte = byte_at_utf16(text, offset);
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
    let before = &text[..start];
    let dotted = before.ends_with('.') && !before.ends_with("..");
    let scoped = before.ends_with("::");
    if !dotted && !scoped {
        return None;
    }
    let from = utf16_at(text, start);
    // A name in the gap, so the line parses as an access.
    const HOLE: &str = "__gn_hole";
    let patched = format!("{}{}{}", &text[..start], HOLE, &text[end..]);
    let (graph, _) = open(root, path, Some(text))?;
    let real = crate::files::resolve(root, path, true).ok()?;
    let src = Arc::new(Source::new(real, patched)?);
    let engine = Engine::new(graph, Some(src.clone()));
    let hole = src
        .root()
        .descendant_for_byte_range(start, start + HOLE.len())?;
    let parent = hole.parent()?;
    let ctx = engine.here(&src, hole);
    if dotted && parent.kind() == "field_expression" {
        let value = field(parent, "value")?;
        let receiver = engine.infer(&ctx, value, 0)?;
        let mut items: Vec<MemberItem> = Vec::new();
        if let Ty::Item(item, _) = &receiver {
            let target = if item.kind == "type" {
                match engine.alias_target(item) {
                    Some(Ty::Item(t, _)) => t,
                    _ => item.clone(),
                }
            } else {
                item.clone()
            };
            for found in engine.fields(&target) {
                if !engine.visible(&ctx.scope.module, &found) {
                    continue;
                }
                items.push(engine.member_item(&found, "property", &target.name, false));
            }
        }
        let mut seen: HashSet<String> = items.iter().map(|i| i.name.clone()).collect();
        for member in engine.members_of(&receiver, None) {
            if !matches!(member.item.kind, "method" | "function")
                || !engine.visible(&ctx.scope.module, &member.item)
            {
                continue;
            }
            if !seen.insert(member.item.name.clone()) {
                continue;
            }
            let class = member
                .from_trait
                .as_ref()
                .filter(|_| member.inherited)
                .map(|t| t.name.clone())
                .unwrap_or_else(|| receiver_name(&receiver));
            let mut row = engine.member_item(&member.item, "method", &class, member.inherited);
            if row.is_static {
                continue;
            }
            row.inherited = member.inherited || member.from_trait.is_some();
            if let Some(t) = &member.from_trait {
                row.class = t.name.clone();
            }
            items.push(row);
        }
        return Some((receiver_name(&receiver), "instance", from, items));
    }
    if scoped {
        // `a::b::` before the hole.
        let path_node = if matches!(
            parent.kind(),
            "scoped_identifier" | "scoped_type_identifier"
        ) {
            field(parent, "path")?
        } else {
            return None;
        };
        let mut path = Vec::new();
        path_segments(path_node, &src, &mut path);
        let found = engine.resolve_path(&ctx.scope.module, &path, ctx.scope.self_ty.as_ref());
        let def = found.into_iter().next()?;
        let mut items: Vec<MemberItem> = Vec::new();
        let receiver = match &def {
            Def::Module(module) => {
                items.extend(engine.module_items(module, &ctx.scope.module));
                module
                    .path
                    .last()
                    .cloned()
                    .unwrap_or_else(|| module.krate.name())
            }
            Def::Item(item) => {
                if item.kind == "enum" {
                    for variant in engine.variants(item) {
                        items.push(engine.member_item(&variant, "case", &item.name, false));
                    }
                }
                let ty = if item.kind == "trait" {
                    Ty::Traits(vec![item.clone()])
                } else {
                    Ty::Item(item.clone(), Vec::new())
                };
                let mut seen: HashSet<String> = items.iter().map(|i| i.name.clone()).collect();
                for member in engine.members_of(&ty, None) {
                    if !engine.visible(&ctx.scope.module, &member.item)
                        || !seen.insert(member.item.name.clone())
                    {
                        continue;
                    }
                    let kind = match member.item.kind {
                        "method" | "function" => "method",
                        "constant" => "constant",
                        _ => "type",
                    };
                    let class = member
                        .from_trait
                        .as_ref()
                        .map(|t| t.name.clone())
                        .unwrap_or_else(|| item.name.clone());
                    let mut row = engine.member_item(&member.item, kind, &class, member.inherited);
                    row.inherited = member.inherited || member.from_trait.is_some();
                    items.push(row);
                }
                item.name.clone()
            }
            Def::Prim(name) => {
                for member in engine.members_of(&Ty::Prim(name.clone()), None) {
                    items.push(engine.member_item(&member.item, "method", name, false));
                }
                name.clone()
            }
        };
        return Some((receiver, "static", from, items));
    }
    None
}

fn receiver_name(ty: &Ty) -> String {
    match ty {
        Ty::Item(item, _) => item.name.clone(),
        Ty::Traits(traits) => traits.first().map(|t| t.name.clone()).unwrap_or_default(),
        Ty::Prim(name) => name.clone(),
    }
}

impl Engine {
    /// Public: `pub`, a trait's own item, a trait impl's, an enum variant.
    fn is_public(&self, item: &Item) -> bool {
        let Some(src) = self.source(&item.module.file) else {
            return true;
        };
        let Some(node) = src.node_at(item.range) else {
            return true;
        };
        if node.kind() == "enum_variant"
            || named(node)
                .iter()
                .any(|n| n.kind() == "visibility_modifier")
        {
            return true;
        }
        item.owner
            .and_then(|range| src.node_at(range))
            .is_some_and(|owner| {
                owner.kind() == "trait_item"
                    || (owner.kind() == "impl_item" && field(owner, "trait").is_some())
            })
    }

    /// Whether code in `here` can name `item`: it is public, or `here` is
    /// inside the module that holds it.
    fn visible(&self, here: &Module, item: &Item) -> bool {
        self.is_public(item)
            || (here.krate.root == item.module.krate.root
                && here.path.starts_with(&item.module.path))
    }

    fn member_item(
        &self,
        item: &Item,
        kind: &'static str,
        class: &str,
        inherited: bool,
    ) -> MemberItem {
        let (signature, summary, is_static, public) = self
            .source(&item.module.file)
            .and_then(|src| {
                let node = src.node_at(item.range)?;
                let public = self.is_public(item);
                let (signature, is_static) = match node.kind() {
                    "function_item" | "function_signature_item" => {
                        let params = field(node, "parameters").map(|p| src.of(p)).unwrap_or("()");
                        let ret = field(node, "return_type")
                            .map(|r| format!(" -> {}", src.of(r)))
                            .unwrap_or_default();
                        let has_self = field(node, "parameters")
                            .is_some_and(|p| named(p).iter().any(|n| n.kind() == "self_parameter"));
                        (Some(squash(&format!("{params}{ret}"))), !has_self)
                    }
                    "field_declaration" | "const_item" | "static_item" => (
                        field(node, "type").map(|t| squash(src.of(t))),
                        node.kind() != "field_declaration",
                    ),
                    "enum_variant" => (field(node, "body").map(|b| squash(src.of(b))), true),
                    _ => (None, true),
                };
                let doc = docs_of(&src, node);
                let summary = doc
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .map(|l| l.trim().to_string());
                Some((signature, summary, is_static, public))
            })
            .unwrap_or((None, None, true, true));
        MemberItem {
            name: item.name.clone(),
            kind,
            is_static,
            visibility: if public { "public" } else { "private" },
            signature,
            summary,
            class: class.to_string(),
            inherited,
        }
    }

    /// Everything a module offers after `module::`: its items and what its
    /// `use` lines bring in (only what is public, outside the crate).
    fn module_items(&self, module: &Module, here: &Module) -> Vec<MemberItem> {
        let Some(src) = self.source(&module.file) else {
            return Vec::new();
        };
        // Inside the module (or below it), its private items are in reach.
        let inside = here.krate.root == module.krate.root && here.path.starts_with(&module.path);
        let mut out: Vec<MemberItem> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let class = module
            .path
            .last()
            .cloned()
            .unwrap_or_else(|| module.krate.name());
        for node in self.items_of(&src, module) {
            let public = named(node)
                .iter()
                .any(|n| n.kind() == "visibility_modifier");
            match node.kind() {
                "use_declaration" if public || inside => {
                    for entry in uses_of(node, &src) {
                        let Some(alias) = entry.alias else { continue };
                        if !seen.insert(alias.clone()) {
                            continue;
                        }
                        let kind = if alias.chars().next().is_some_and(char::is_uppercase) {
                            "class"
                        } else {
                            "namespace"
                        };
                        out.push(MemberItem {
                            name: alias,
                            kind,
                            is_static: true,
                            visibility: "public",
                            signature: Some(entry.path.join("::")),
                            summary: None,
                            class: class.clone(),
                            inherited: false,
                        });
                    }
                }
                kind if ITEM_KINDS.contains(&kind) => {
                    // `macro_rules!` has no `pub`: exported or local, it is offered.
                    if !public && !inside && kind != "macro_definition" {
                        continue;
                    }
                    let Some(item) = self.item_from(module, &src, node, None) else {
                        continue;
                    };
                    if !seen.insert(item.name.clone()) {
                        continue;
                    }
                    let row_kind = match item.kind {
                        "function" => "function",
                        "struct" | "union" => "class",
                        "enum" => "enum",
                        "trait" => "trait",
                        "type" => "type",
                        "constant" | "static" => "constant",
                        "module" => "namespace",
                        "macro" => "macro",
                        _ => "property",
                    };
                    let mut row = self.member_item(&item, row_kind, &class, false);
                    if item.kind == "macro" {
                        row.name = format!("{}!", item.name);
                    }
                    out.push(row);
                }
                _ => {}
            }
        }
        out
    }
}

fn squash(text: &str) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let one = one.replace("( ", "(").replace(" )", ")");
    if one.chars().count() > 90 {
        format!("{}…", one.chars().take(89).collect::<String>())
    } else {
        one
    }
}

/// A name the list offers while a word is typed.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct NameItem {
    pub name: String,
    /// `variable`, `function`, `class`, `enum`, `trait`, `type`,
    /// `constant`, `namespace`, `macro` or `case`.
    pub kind: &'static str,
    /// Where it is defined, for the list's right column.
    pub detail: String,
}

/// The names in scope at `offset`: locals and parameters, the module's
/// items and imports, the crates it can name, and the prelude.
pub fn names(root: &Path, path: &str, offset: u32, text: &str) -> Vec<NameItem> {
    let Some((graph, src)) = open(root, path, Some(text)) else {
        return Vec::new();
    };
    let byte = byte_at_utf16(&src.text, offset);
    let engine = Engine::new(graph, Some(src.clone()));
    let mut out: Vec<NameItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |out: &mut Vec<NameItem>, name: String, kind: &'static str, detail: String| {
        if !name.is_empty() && seen.insert(name.clone()) {
            out.push(NameItem { name, kind, detail });
        }
    };
    let Some(node) = src
        .root()
        .descendant_for_byte_range(byte.saturating_sub(1), byte.saturating_sub(1))
    else {
        return out;
    };
    // Locals and parameters, nearest first.
    let mut child = node;
    for parent in ancestors(node) {
        match parent.kind() {
            "block" => {
                for statement in named(parent).into_iter().rev() {
                    if statement.start_byte() >= child.start_byte()
                        || statement.kind() != "let_declaration"
                    {
                        continue;
                    }
                    if let Some(pattern) = field(statement, "pattern") {
                        for name in pattern_names(pattern, &src) {
                            push(&mut out, name, "variable", "local".into());
                        }
                    }
                }
            }
            "function_item" | "closure_expression" => {
                if let Some(params) = field(parent, "parameters") {
                    for param in named(params) {
                        if param.kind() == "self_parameter" {
                            push(&mut out, "self".into(), "variable", "parameter".into());
                            continue;
                        }
                        let pattern = if param.kind() == "parameter" {
                            field(param, "pattern")
                        } else {
                            Some(param)
                        };
                        if let Some(pattern) = pattern {
                            for name in pattern_names(pattern, &src) {
                                push(&mut out, name, "variable", "parameter".into());
                            }
                        }
                    }
                }
            }
            "match_arm" | "for_expression" | "if_expression" | "while_expression" => {
                let pattern = field(parent, "pattern").or_else(|| {
                    field(parent, "condition").and_then(|c| {
                        if c.kind() == "let_condition" {
                            field(c, "pattern")
                        } else {
                            None
                        }
                    })
                });
                if let Some(pattern) = pattern {
                    if pattern.end_byte() <= byte {
                        for name in pattern_names(pattern, &src) {
                            push(&mut out, name, "variable", "local".into());
                        }
                    }
                }
            }
            _ => {}
        }
        child = parent;
    }
    // The module's own items and imports.
    let module = engine.module_at(&src, byte);
    for item in engine.items_of(&src, &module) {
        match item.kind() {
            "use_declaration" => {
                for entry in uses_of(item, &src) {
                    if let Some(alias) = entry.alias {
                        let kind = if alias.chars().next().is_some_and(char::is_uppercase) {
                            "class"
                        } else {
                            "namespace"
                        };
                        push(&mut out, alias, kind, entry.path.join("::"));
                    }
                }
            }
            kind if ITEM_KINDS.contains(&kind) => {
                if let Some(found) = engine.item_from(&module, &src, item, None) {
                    let row = match found.kind {
                        "function" => "function",
                        "struct" | "union" => "class",
                        "enum" => "enum",
                        "trait" => "trait",
                        "type" => "type",
                        "constant" | "static" => "constant",
                        "module" => "namespace",
                        "macro" => "macro",
                        _ => continue,
                    };
                    let name = if found.kind == "macro" {
                        format!("{}!", found.name)
                    } else {
                        found.name
                    };
                    push(&mut out, name, row, module.display());
                }
            }
            _ => {}
        }
    }
    // The crates it can name.
    if let Some(pkg) = &module.krate.pkg {
        for dep in &pkg.deps {
            push(
                &mut out,
                dep.alias.clone(),
                "namespace",
                format!("crate {}", dep.package),
            );
        }
    }
    for name in ["crate", "self", "super", "std", "core", "alloc"] {
        push(&mut out, name.to_string(), "namespace", String::new());
    }
    for (name, path) in PRELUDE {
        let kind = match *name {
            "Some" | "None" | "Ok" | "Err" => "case",
            "drop" => "function",
            _ if path.contains("Option")
                || path.contains("Result")
                || path.contains("vec")
                || path.contains("string::String")
                || path.contains("boxed") =>
            {
                "class"
            }
            _ => "trait",
        };
        push(&mut out, name.to_string(), kind, "prelude".into());
    }
    out
}

fn pattern_names(pattern: Node, src: &Source) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![pattern];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "identifier" | "shorthand_field_identifier" => {
                let parent = node.parent();
                let is_path = parent.is_some_and(|p| {
                    p.kind() == "scoped_identifier"
                        || (matches!(p.kind(), "tuple_struct_pattern" | "struct_pattern")
                            && field(p, "type").is_some_and(|t| t.id() == node.id()))
                });
                let name = src.of(node);
                if !is_path && !name.chars().next().is_some_and(char::is_uppercase) {
                    out.push(name.to_string());
                }
            }
            _ => stack.extend(named(node)),
        }
    }
    out
}

/// The `use` line a name picked from the list needs: `use crate::a::Name;`
/// for a definition in `def_path`, put among the file's `use` lines. `None`
/// when the name is in scope already, or its module cannot be worked out.
pub fn import(
    root: &Path,
    path: &str,
    text: &str,
    def_path: &str,
    name: &str,
) -> Option<(u32, String)> {
    if !def_path.to_ascii_lowercase().ends_with(".rs") {
        return None;
    }
    let (graph, src) = open(root, path, Some(text))?;
    let engine = Engine::new(graph, Some(src.clone()));
    let here = engine.module_of_file(&src.path);
    // In scope already: defined here, imported, or through a glob.
    if !engine.lookup(&here, name).is_empty() {
        return None;
    }
    let def_real = crate::files::resolve(root, def_path, true).ok()?;
    let def_src = engine.source(&def_real)?;
    let def_module = engine.module_of_file(&def_real);
    // The item, at the file's top or in an inline module.
    let mut inline: Vec<String> = Vec::new();
    let mut found = false;
    let mut stack: Vec<(Node, Vec<String>)> = vec![(def_src.root(), Vec::new())];
    while let Some((node, at)) = stack.pop() {
        for child in named(node) {
            if child.kind() == "mod_item" {
                if let (Some(body), Some(n)) = (field(child, "body"), field(child, "name")) {
                    let mut deeper = at.clone();
                    deeper.push(def_src.of(n).to_string());
                    stack.push((body, deeper));
                }
            } else if ITEM_KINDS.contains(&child.kind())
                && field(child, "name").is_some_and(|n| def_src.of(n) == name)
            {
                inline = at.clone();
                found = true;
            }
        }
        if found {
            break;
        }
    }
    if !found {
        return None;
    }
    let mut module_path = def_module.path.clone();
    module_path.extend(inline.iter().cloned());
    let same_crate = def_module.krate.root == here.krate.root;
    if same_crate && module_path == here.path {
        return None;
    }
    let head = if same_crate {
        "crate".to_string()
    } else {
        let pkg = def_module.krate.pkg.as_ref()?;
        if !pkg.local {
            return None;
        }
        pkg.crate_name()
    };
    let mut parts = vec![head];
    parts.extend(module_path);
    parts.push(name.to_string());
    let line = format!("use {};", parts.join("::"));
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    // Among the top `use` lines, in order; else after the file's inner
    // docs and attributes; else at the top.
    let top: Vec<Node> = named(src.root());
    let uses: Vec<Node> = top
        .iter()
        .copied()
        .filter(|n| n.kind() == "use_declaration")
        .collect();
    let key = |t: &str| {
        t.trim()
            .trim_start_matches("pub ")
            .trim_start_matches("use ")
            .trim_end_matches(';')
            .to_string()
    };
    if let Some(after) = uses.iter().find(|u| key(src.of(**u)) > key(&line)) {
        let line_start = src.text[..after.start_byte()]
            .rfind('\n')
            .map(|at| at + 1)
            .unwrap_or(0);
        return Some((utf16_at(&src.text, line_start), format!("{line}{eol}")));
    }
    if let Some(last) = uses.last() {
        return Some((utf16_at(&src.text, last.end_byte()), format!("{eol}{line}")));
    }
    let lead = top
        .iter()
        .take_while(|n| {
            n.kind() == "inner_attribute_item"
                || (n.kind() == "line_comment" && src.of(**n).starts_with("//!"))
        })
        .last();
    match lead {
        Some(node) => Some((
            utf16_at(&src.text, node.end_byte()),
            format!("{eol}{eol}{line}"),
        )),
        None => Some((0, format!("{line}{eol}{eol}"))),
    }
}

// --- impl owners for the symbol index -------------------------------------------------

/// The type an `impl` block is for, by its last name: what the symbol search
/// shows a method under (`Database::from_env`).
pub fn impl_owner(node: Node, source: &str) -> Option<String> {
    let block = ancestors(node).find(|n| matches!(n.kind(), "impl_item" | "trait_item"))?;
    let ty = if block.kind() == "impl_item" {
        field(block, "type")?
    } else {
        field(block, "name")?
    };
    let ty = strip_type(ty);
    let ty = match ty.kind() {
        "scoped_type_identifier" => field(ty, "name")?,
        _ => ty,
    };
    source.get(ty.byte_range()).map(str::to_string)
}

/// Drops every crate index and parsed file kept for crates in the work tree,
/// for a project that was closed.
pub fn forget(root: &Path) {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if let Ok(mut all) = indexes().lock() {
        all.retain(|path, _| !path.starts_with(&root));
    }
    if let Ok(mut all) = cache().lock() {
        all.forget_under(&root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_files_stay_under_the_budget_and_the_newest_stay() {
        let mut kept: Kept<u32> = Kept::new(100);
        let stamp: Stamp = (1, None);
        for at in 0..50u32 {
            kept.put(PathBuf::from(format!("/a/{at}.rs")), stamp, Arc::new(at), 10);
            // Asking for one keeps it in.
            assert!(kept.get(Path::new("/a/0.rs"), &stamp).is_some());
            assert!(kept.total() <= 100);
        }
        assert!(kept.get(Path::new("/a/49.rs"), &stamp).is_some());
        assert!(kept.get(Path::new("/a/1.rs"), &stamp).is_none());
        // A changed file is not handed out.
        assert!(kept.get(Path::new("/a/49.rs"), &(2, None)).is_none());
        // Too big to keep at all.
        kept.put(PathBuf::from("/a/big.rs"), stamp, Arc::new(0), 60);
        assert!(kept.get(Path::new("/a/big.rs"), &stamp).is_none());
        kept.forget_under(Path::new("/a"));
        assert_eq!(kept.total(), 0);
    }
}
