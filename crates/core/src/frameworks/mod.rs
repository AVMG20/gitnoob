//! Framework support: what a framework wires together through config files
//! and strings, which the language alone cannot follow.
//!
//! A framework is a [`Provider`]. Each one has a `detect` function that looks
//! at a work tree with a few `stat` calls and at most a small file read; the
//! first one that says yes is kept for the work tree until a file detection
//! reads changes. Support is on whenever a framework is detected. A provider
//! answers:
//!
//! - [`Provider::links_at`]: ⌘-click on a token (a class name in XML, a
//!   template or view name in a string), answered with the places it leads to.
//! - [`Provider::extra_references`]: config files that name a class, added to
//!   its usage count and keeping it from being marked unused.
//!
//! Magento and Laravel are the providers, both kept basic on purpose.

pub mod laravel;
pub mod magento;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use serde::Serialize;

use crate::state::AppState;

/// What the title bar says about a detected framework.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct FrameworkInfo {
    /// `magento`, `laravel`.
    pub id: &'static str,
    /// `Magento`, `Laravel`.
    pub name: &'static str,
    /// `2.4.7`, when a lock file says.
    pub version: Option<String>,
    /// How it was recognised: `bin/magento`, `composer.json`, `module`, `artisan`.
    pub how: &'static str,
}

/// A place a framework link leads to.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Target {
    pub path: String,
    /// From 1.
    pub line: u32,
    pub column: u32,
    /// `class`, `method`, `template`, `layout`, `config`, `route`, `env`,
    /// `translation`.
    pub kind: &'static str,
    /// The line, trimmed, as the usages list shows one.
    pub text: String,
    /// In `vendor/`: opened read-only.
    pub dependency: bool,
    /// A short tag beside it: `adminhtml · module`, `nl`.
    pub label: Option<String>,
}

/// What a ⌘-click on a framework token found.
#[derive(Serialize, Clone, Debug, PartialEq, Default)]
pub struct Links {
    /// The token, in UTF-16 offsets, for the underline.
    pub from: u32,
    pub to: u32,
    /// The popup's title when there are several.
    pub title: String,
    /// Something to say, such as "OrderFactory is generated; opened Order",
    /// or why nothing was found.
    pub note: Option<String>,
    pub targets: Vec<Target>,
}

/// One framework, for one work tree. Every method but `info` has a default
/// that does nothing.
pub trait Provider: Send + Sync {
    fn info(&self) -> FrameworkInfo;

    /// Where the token at `byte` in `text` (the file `path`, relative) leads.
    /// `None` when there is no framework token there, so ⌘-click goes on to
    /// the language's own rules. Offsets in the answer are bytes; the caller
    /// turns them into UTF-16.
    fn links_at(&self, _root: &Path, _path: &str, _text: &str, _byte: usize) -> Option<Links> {
        None
    }

    /// Config files that name a class, by its fully qualified name.
    fn extra_references(&self, _root: &Path, _fqn: &str) -> Vec<Target> {
        Vec::new()
    }

    /// How many [`Provider::extra_references`] there are, when that is all
    /// that is wanted (the usage counts, on every keystroke's refresh).
    fn extra_reference_count(&self, root: &Path, fqn: &str) -> usize {
        self.extra_references(root, fqn).len()
    }

    /// What the group of [`Provider::extra_references`] is called.
    fn references_label(&self) -> &'static str {
        "Config"
    }

    /// A file changed (relative path): drop what it makes stale.
    fn touched(&self, _relative: &str) {}

    /// Drop everything worked out so far.
    fn forget(&self) {}
}

type Detector = fn(&Path) -> Option<Arc<dyn Provider>>;

/// Every framework, asked in order.
const DETECTORS: &[Detector] = &[magento::detect, laravel::detect];

/// The files detection reads, whose change means asking again. A provider
/// is made afresh then, so what it kept goes with the old one.
const DETECTION_FILES: &[&str] = &[
    "composer.json",
    "composer.lock",
    "vendor/composer/installed.json",
    "bin/magento",
    "app/etc/di.xml",
    "app/etc/env.php",
    "registration.php",
    "artisan",
];

/// How many work trees' answers are kept. A closed repository's falls out
/// once others are asked about.
const KEPT: usize = 4;

type Stamp = Vec<Option<SystemTime>>;

struct Detected {
    root: PathBuf,
    stamp: Stamp,
    provider: Option<Arc<dyn Provider>>,
}

/// Most recently asked last.
fn detected() -> &'static Mutex<Vec<Detected>> {
    static DETECTED: OnceLock<Mutex<Vec<Detected>>> = OnceLock::new();
    DETECTED.get_or_init(|| Mutex::new(Vec::new()))
}

fn key(root: &Path) -> PathBuf {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

fn stamp_of(root: &Path) -> Stamp {
    DETECTION_FILES
        .iter()
        .map(|file| {
            std::fs::metadata(root.join(file))
                .and_then(|meta| meta.modified())
                .ok()
        })
        .collect()
}

/// The framework a work tree uses, if any: a few `stat` calls once the
/// answer is cached.
pub fn detect(root: &Path) -> Option<Arc<dyn Provider>> {
    let root = key(root);
    let stamp = stamp_of(&root);
    if let Ok(mut cache) = detected().lock() {
        if let Some(at) = cache.iter().position(|one| one.root == root) {
            let one = cache.remove(at);
            if one.stamp == stamp {
                let found = one.provider.clone();
                cache.push(one);
                return found;
            }
        }
    }
    let provider = DETECTORS.iter().find_map(|detector| detector(&root));
    if let Ok(mut cache) = detected().lock() {
        cache.retain(|one| one.root != root);
        if cache.len() >= KEPT {
            cache.remove(0);
        }
        cache.push(Detected {
            root,
            stamp,
            provider: provider.clone(),
        });
    }
    provider
}

/// The framework of the open repository. The old `frameworks` setting is no
/// longer read: support is on whenever a framework is detected.
pub fn active(state: &AppState) -> Option<(PathBuf, Arc<dyn Provider>)> {
    let root = key(&state.path().ok()?);
    let provider = detect(&root)?;
    Some((root, provider))
}

/// What the title bar shows.
pub fn info(state: &AppState) -> Option<FrameworkInfo> {
    Some(active(state)?.1.info())
}

/// Where a ⌘-click on a framework token leads, in `text` or the file on disk.
pub fn links_at(
    state: &AppState,
    path: &str,
    offset: u32,
    text: Option<&str>,
) -> Result<Option<Links>, String> {
    let Some((root, provider)) = active(state) else {
        return Ok(None);
    };
    let text = match text {
        Some(text) => text.to_string(),
        None => crate::deps::read(&root, path).ok_or_else(|| format!("Could not read {path}"))?,
    };
    let byte = crate::deps::byte_at_utf16(&text, offset);
    Ok(provider.links_at(&root, path, &text, byte).map(|mut links| {
        links.from = utf16_at(&text, links.from as usize);
        links.to = utf16_at(&text, links.to as usize);
        links
    }))
}

/// Config files that name the class `fqn`, with the label of their group.
pub fn extra_references(state: &AppState, fqn: &str) -> Option<(&'static str, Vec<Target>)> {
    let (root, provider) = active(state)?;
    Some((
        provider.references_label(),
        provider.extra_references(&root, fqn),
    ))
}

/// How many config files name the class `fqn`; `None` without a framework.
pub fn extra_reference_count(state: &AppState, fqn: &str) -> Option<usize> {
    let (root, provider) = active(state)?;
    Some(provider.extra_reference_count(&root, fqn))
}

fn cached(root: &Path) -> Option<Arc<dyn Provider>> {
    let cache = detected().lock().ok()?;
    cache
        .iter()
        .find(|one| one.root == root)
        .and_then(|one| one.provider.clone())
}

/// The watcher's news: files changed under `root`.
pub fn touched(root: &Path, paths: &HashSet<PathBuf>) {
    let root = key(root);
    let Some(provider) = cached(&root) else {
        return;
    };
    for path in paths {
        let relative = path
            .strip_prefix(&root)
            .map(crate::files::slashed)
            .unwrap_or_else(|_| crate::files::slashed(path));
        provider.touched(&relative);
    }
}

/// Forgets what was detected and worked out for a work tree.
pub fn forget(root: &Path) {
    let root = key(root);
    let gone = match detected().lock() {
        Ok(mut cache) => cache
            .iter()
            .position(|one| one.root == root)
            .map(|at| cache.remove(at)),
        Err(_) => None,
    };
    if let Some(provider) = gone.and_then(|one| one.provider) {
        provider.forget();
    }
}

// --- helpers the providers share ----------------------------------------------------

/// A target from a place in a file: the line's text, and whether it is in a
/// dependency.
pub fn target(
    root: &Path,
    path: &str,
    line: u32,
    column: u32,
    kind: &'static str,
    label: Option<String>,
) -> Target {
    Target {
        text: crate::deps::line_of(root, path, line),
        dependency: path.starts_with("vendor/") || crate::deps::is_dependency(root, path),
        path: path.to_string(),
        line,
        column,
        kind,
        label,
    }
}

/// A UTF-16 offset for a byte offset.
pub fn utf16_at(text: &str, byte: usize) -> u32 {
    text.get(..byte.min(text.len()))
        .map_or(0, |before| before.encode_utf16().count() as u32)
}

/// A file's text when it is inside the work tree and no larger than `max`.
pub(crate) fn read_capped(root: &Path, relative: &str, max: u64) -> Option<String> {
    let real = crate::files::resolve(root, relative, true).ok()?;
    let meta = std::fs::metadata(&real).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    let bytes = std::fs::read(real).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// A file that is there and, once links are followed, inside the work tree.
pub(crate) fn is_file(root: &Path, relative: &str) -> bool {
    crate::files::resolve(root, relative, true).is_ok_and(|real| real.is_file())
}

/// The names in a folder, `(name, is_dir)`, sorted, without hidden ones.
/// Empty when it is not there or leads out of the work tree.
pub(crate) fn list(root: &Path, dir: &str) -> Vec<(String, bool)> {
    let Ok(real) = crate::files::resolve(root, if dir.is_empty() { "." } else { dir }, true) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(real) else {
        return Vec::new();
    };
    let mut out: Vec<(String, bool)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let dir = entry.path().is_dir();
            (!name.starts_with('.')).then_some((name, dir))
        })
        .collect();
    out.sort();
    out
}

/// Whether `composer.json` requires a package `wanted` says yes to.
pub(crate) fn requires(root: &Path, wanted: impl Fn(&str) -> bool) -> bool {
    let Some(json) = read_capped(root, "composer.json", 1 << 20)
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    else {
        return false;
    };
    ["require", "require-dev"].iter().any(|section| {
        json[section]
            .as_object()
            .is_some_and(|map| map.keys().any(|name| wanted(name)))
    })
}

/// The version `composer.lock` pins for the first package whose name starts
/// with one of `names`, tried in order. Read as text: the lock is large and
/// only these strings matter.
pub(crate) fn lock_version(root: &Path, names: &[&str]) -> Option<String> {
    let lock = read_capped(root, "composer.lock", 32 << 20)?;
    let find = |name_starts: &str| -> Option<String> {
        let mut rest = lock.as_str();
        while let Some(at) = rest.find("\"name\"") {
            let after = &rest[at + 6..];
            rest = after;
            // `"name"` can also be a word in a list of keywords: not a key then.
            let Some(value) = after
                .trim_start()
                .strip_prefix(':')
                .and_then(|value| value.trim_start().strip_prefix('"'))
            else {
                continue;
            };
            let name = &value[..value.find('"')?];
            if !name.starts_with(name_starts) {
                continue;
            }
            // The version is the next one in the same package.
            let at = rest.find("\"version\"")?;
            let value = rest[at + 9..]
                .trim_start()
                .strip_prefix(':')?
                .trim_start()
                .strip_prefix('"')?;
            return Some(value[..value.find('"')?].trim_start_matches('v').to_string());
        }
        None
    };
    names.iter().find_map(|name| find(name))
}

/// The quoted string around `byte` on its line, and where its inside is.
pub(crate) fn string_at(text: &str, byte: usize) -> Option<(&str, usize, usize)> {
    let byte = byte.min(text.len());
    let line_start = text[..byte].rfind('\n').map_or(0, |at| at + 1);
    let line_end = text[byte..].find('\n').map_or(text.len(), |at| byte + at);
    let line = &text[line_start..line_end];
    let at = byte - line_start;
    let mut open: Option<(usize, u8)> = None;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match open {
            None if c == b'\'' || c == b'"' => open = Some((i, c)),
            Some(_) if c == b'\\' => i += 1,
            Some((from, quote)) if c == quote => {
                if from < at && at <= i {
                    return Some((&line[from + 1..i], line_start + from + 1, line_start + i));
                }
                open = None;
            }
            _ => {}
        }
        i += 1;
    }
    // Pairing quotes from the start of the line goes wrong after a lone
    // apostrophe (`Don't` in a template's HTML). The nearest quote on either
    // side of the caret, with no space or quote between, is still a string.
    for quote in ['\'', '"'] {
        let (Some(open), Some(close)) = (line[..at].rfind(quote), line[at..].find(quote)) else {
            continue;
        };
        let close = at + close;
        let inside = &line[open + 1..close];
        if !inside.is_empty() && !inside.contains(|c: char| c.is_whitespace() || c == '\'' || c == '"') {
            return Some((inside, line_start + open + 1, line_start + close));
        }
    }
    None
}

/// 1-based line and column of a byte offset.
pub(crate) fn line_col(text: &str, byte: usize) -> (u32, u32) {
    let before = &text[..byte.min(text.len())];
    let line = before.matches('\n').count() as u32 + 1;
    let column = before.rfind('\n').map_or(before.len(), |at| before.len() - at - 1) as u32 + 1;
    (line, column)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_string_under_the_caret() {
        let text = "protected $_template = 'A_B::x.phtml';";
        let at = text.find("x.phtml").unwrap();
        let (value, from, to) = string_at(text, at).unwrap();
        assert_eq!(value, "A_B::x.phtml");
        assert_eq!(&text[from..to], "A_B::x.phtml");
        assert!(string_at(text, 3).is_none());
        // After a lone apostrophe in HTML.
        let text = "<p>Don't</p> <?= $block->getChildHtml('x.y') ?>";
        let (value, ..) = string_at(text, text.find("x.y").unwrap() + 1).unwrap();
        assert_eq!(value, "x.y");
    }

    #[test]
    fn counts_lines_and_columns_from_one() {
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
        assert_eq!(line_col("ab", 0), (1, 1));
    }

    #[test]
    fn keeps_a_few_work_trees_only() {
        let base = std::env::temp_dir().join(format!("gitnoob-fw-kept-{}", std::process::id()));
        for i in 0..KEPT + 3 {
            let dir = base.join(i.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            detect(&dir);
        }
        let held = detected()
            .lock()
            .unwrap()
            .iter()
            .filter(|one| one.root.starts_with(key(&base)))
            .count();
        assert!(held <= KEPT, "{held}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
