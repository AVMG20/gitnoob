//! Which Go modules a work tree has, and where the source of the packages
//! they import is on this machine: the module's own folders, a `replace`
//! to a local folder, the module cache for everything `require`d, and the
//! standard library under `GOROOT`.
//!
//! Nothing here runs `go` or reaches the network, except asking `go env`
//! for `GOROOT` and `GOMODCACHE` once, with a two-second limit, when the
//! environment does not say.
//!
//! - `go.mod`: every one in the work tree is a module (`module`, `require`
//!   in both forms, `replace` with a version or a path). A `go.work` only
//!   adds what its `use` lines name, which are `go.mod` files here anyway.
//! - The module cache: `$GOMODCACHE`, else `$GOPATH/pkg/mod` (the first
//!   entry), else `~/go/pkg/mod`; a module is `<path>@<version>` with its
//!   capitals written `!c`, as the go command does.
//! - The standard library: `$GOROOT/src`, else `go env GOROOT`, else the
//!   usual places an installer puts it.
//!
//! A package outside the work tree opens in the window as
//! `~go/<module>@<version>/<file>` (`~go/std/<file>` for the standard
//! library); [`resolve_virtual`] only accepts a module the work tree's
//! `go.mod` files require.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::files;

/// How the window spells a path outside the work tree.
pub const VIRTUAL: &str = "~go";

/// How long a graph is trusted before its `go.mod` files are looked at again.
const RECHECK: Duration = Duration::from_secs(2);

/// How many files of one module the file finder is given.
const MAX_FILES_PER_MODULE: usize = 20_000;

/// Whether a window path is a Go package's source outside the work tree.
pub fn is_virtual(path: &str) -> bool {
    path.strip_prefix(VIRTUAL)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// One `go.mod`.
#[derive(Debug, Clone, Default)]
pub struct Module {
    /// `github.com/acme/app`.
    pub path: String,
    /// The folder with the `go.mod`, canonical.
    pub dir: PathBuf,
    /// `(module, version)`.
    pub requires: Vec<(String, String)>,
    pub replaces: Vec<Replace>,
}

#[derive(Debug, Clone)]
pub struct Replace {
    pub old: String,
    pub old_version: Option<String>,
    /// A module path, or a folder (`./shared`, `../lib`).
    pub new: String,
    pub new_version: Option<String>,
}

/// Where an import path's source is.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// A folder, and how the window spells it.
    Dir { dir: PathBuf, window: String },
    /// A module this work tree requires that is not in the module cache.
    Missing(String),
    /// The standard library, without a `GOROOT` on this machine.
    NoStd,
}

pub struct Graph {
    root: PathBuf,
    pub modules: Vec<Arc<Module>>,
    modcache: Option<PathBuf>,
    goroot: Option<PathBuf>,
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
    listed: Vec<String>,
    checked: Mutex<Instant>,
}

fn graphs() -> &'static Mutex<HashMap<PathBuf, Arc<Graph>>> {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<Graph>>>> = OnceLock::new();
    ALL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// The `go.mod` files of the work tree, relative.
fn manifests_in(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = files::all_files(root)
        .map(|all| {
            all.iter()
                .filter(|path| path.rsplit('/').next() == Some("go.mod"))
                .filter(|path| {
                    !path.split('/').any(|part| {
                        part == "vendor" || part == "testdata" || part == "node_modules"
                    })
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// The module graph for a work tree, read again when a `go.mod` changed.
pub fn graph(root: &Path) -> Arc<Graph> {
    let key = canonical(root);
    let existing = graphs().lock().ok().and_then(|all| all.get(&key).cloned());
    if let Some(graph) = existing {
        if graph.fresh() {
            return graph;
        }
    }
    let built = Arc::new(build(&key));
    if let Ok(mut all) = graphs().lock() {
        all.insert(key, built.clone());
    }
    built
}

/// Where one work tree finds the module cache and the standard library,
/// set by a test, which cannot touch the machine's own.
#[derive(Debug, Clone, Default)]
pub struct Homes {
    pub modcache: Option<PathBuf>,
    pub goroot: Option<PathBuf>,
}

fn homes_override() -> &'static Mutex<HashMap<PathBuf, Homes>> {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Homes>>> = OnceLock::new();
    ALL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Points one work tree at another module cache and `GOROOT`. For tests.
pub fn set_homes(root: &Path, homes: Homes) {
    let key = canonical(root);
    if let Ok(mut all) = homes_override().lock() {
        all.insert(key.clone(), homes);
    }
    if let Ok(mut all) = graphs().lock() {
        all.remove(&key);
    }
}

/// Drops what was read for a work tree: its project was closed.
pub fn forget(root: &Path) {
    if let Ok(mut all) = graphs().lock() {
        all.remove(&canonical(root));
    }
}

fn build(root: &Path) -> Graph {
    let listed = manifests_in(root);
    let mut modules = Vec::new();
    let mut stamps = Vec::new();
    for relative in &listed {
        let file = root.join(relative);
        stamps.push((file.clone(), modified(&file)));
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let mut module = parse_go_mod(&text);
        module.dir = canonical(file.parent().unwrap_or(root));
        if !module.path.is_empty() {
            modules.push(Arc::new(module));
        }
    }
    // The deepest first, so a file finds the module nearest to it.
    modules.sort_by_key(|module| std::cmp::Reverse(module.dir.components().count()));
    let given = homes_override()
        .lock()
        .ok()
        .and_then(|all| all.get(root).cloned());
    let (modcache, goroot) = match given {
        Some(homes) => (
            homes.modcache.map(|dir| canonical(&dir)),
            homes.goroot.map(|dir| canonical(&dir)),
        ),
        None => homes().clone(),
    };
    Graph {
        root: root.to_path_buf(),
        modules,
        modcache,
        goroot,
        stamps,
        listed,
        checked: Mutex::new(Instant::now()),
    }
}

/// `(GOMODCACHE, GOROOT)`, worked out once.
fn homes() -> &'static (Option<PathBuf>, Option<PathBuf>) {
    static HOMES: OnceLock<(Option<PathBuf>, Option<PathBuf>)> = OnceLock::new();
    HOMES.get_or_init(|| {
        let env = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|dir| !dir.as_os_str().is_empty())
        };
        let mut modcache = env("GOMODCACHE").or_else(|| {
            let gopath = std::env::var_os("GOPATH")?;
            std::env::split_paths(&gopath)
                .next()
                .map(|first| first.join("pkg").join("mod"))
        });
        let mut goroot = env("GOROOT").filter(|dir| dir.join("src").is_dir());
        if modcache.is_none() || goroot.is_none() {
            let asked = go_env();
            if goroot.is_none() {
                goroot = asked
                    .get("GOROOT")
                    .map(PathBuf::from)
                    .filter(|dir| dir.join("src").is_dir());
            }
            if modcache.is_none() {
                modcache = asked.get("GOMODCACHE").map(PathBuf::from);
            }
        }
        if modcache.is_none() {
            modcache = home_dir().map(|home| home.join("go").join("pkg").join("mod"));
        }
        if goroot.is_none() {
            let mut guesses: Vec<PathBuf> = vec![
                PathBuf::from("/usr/local/go"),
                PathBuf::from("/opt/homebrew/opt/go/libexec"),
                PathBuf::from("/usr/local/opt/go/libexec"),
                PathBuf::from("/usr/lib/go"),
                PathBuf::from("C:\\Program Files\\Go"),
            ];
            if let Some(home) = home_dir() {
                // `go install golang.org/dl/go1.x` and toolchains the go command fetched.
                for dir in [home.join("sdk"), home.join("go/pkg/mod/golang.org")] {
                    if let Ok(entries) = std::fs::read_dir(&dir) {
                        let mut found: Vec<PathBuf> =
                            entries.flatten().map(|entry| entry.path()).collect();
                        found.sort();
                        guesses.extend(found.into_iter().rev());
                    }
                }
            }
            goroot = guesses.into_iter().find(|dir| dir.join("src/fmt").is_dir());
        }
        (
            modcache.map(|dir| canonical(&dir)),
            goroot.map(|dir| canonical(&dir)),
        )
    })
}

/// `go env GOROOT GOMODCACHE`, given two seconds.
fn go_env() -> HashMap<&'static str, String> {
    let mut out = HashMap::new();
    let mut candidates: Vec<PathBuf> = vec![PathBuf::from("go")];
    for dir in [
        "/usr/local/go/bin/go",
        "/opt/homebrew/bin/go",
        "/usr/local/bin/go",
    ] {
        candidates.push(PathBuf::from(dir));
    }
    for program in candidates {
        let Ok(mut child) = std::process::Command::new(&program)
            .args(["env", "GOROOT", "GOMODCACHE"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            continue;
        };
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => {
                    let mut text = String::new();
                    if let Some(mut stdout) = child.stdout.take() {
                        use std::io::Read;
                        let _ = stdout.read_to_string(&mut text);
                    }
                    let mut lines = text.lines().map(str::trim);
                    if let Some(root) = lines.next().filter(|line| !line.is_empty()) {
                        out.insert("GOROOT", root.to_string());
                    }
                    if let Some(cache) = lines.next().filter(|line| !line.is_empty()) {
                        out.insert("GOMODCACHE", cache.to_string());
                    }
                    return out;
                }
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if started.elapsed() > Duration::from_secs(2) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
    out
}

/// A `go.mod`'s `module`, `require` and `replace` lines, in either form.
pub fn parse_go_mod(text: &str) -> Module {
    let mut module = Module::default();
    let mut block: Option<&str> = None;
    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(open) = block {
            if line == ")" {
                block = None;
                continue;
            }
            take(&mut module, open, line);
            continue;
        }
        let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        match verb {
            "module" => module.path = unquote(rest).to_string(),
            "require" | "replace" if rest == "(" => {
                block = Some(if verb == "require" {
                    "require"
                } else {
                    "replace"
                })
            }
            "require" | "replace" => take(
                &mut module,
                if verb == "require" {
                    "require"
                } else {
                    "replace"
                },
                rest,
            ),
            _ if rest == "(" => block = Some("other"),
            _ => {}
        }
    }
    module
}

fn unquote(text: &str) -> &str {
    text.trim().trim_matches('"').trim_matches('`')
}

fn take(module: &mut Module, verb: &str, line: &str) {
    match verb {
        "require" => {
            let mut parts = line.split_whitespace();
            if let (Some(path), Some(version)) = (parts.next(), parts.next()) {
                module
                    .requires
                    .push((unquote(path).to_string(), version.to_string()));
            }
        }
        "replace" => {
            let Some((old, new)) = line.split_once("=>") else {
                return;
            };
            let mut old = old.split_whitespace();
            let mut new = new.split_whitespace();
            let (Some(old_path), Some(new_path)) = (old.next(), new.next()) else {
                return;
            };
            module.replaces.push(Replace {
                old: unquote(old_path).to_string(),
                old_version: old.next().map(str::to_string),
                new: unquote(new_path).to_string(),
                new_version: new.next().map(str::to_string),
            });
        }
        _ => {}
    }
}

/// A module path as the module cache spells it: `!` before a lower-cased capital.
pub fn escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_ascii_uppercase() {
            out.push('!');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether an import path is the standard library's: no dot in its first element.
pub fn is_std(import: &str) -> bool {
    let first = import.split('/').next().unwrap_or("");
    !first.contains('.') && !first.is_empty()
}

/// Whether `path` is `module` or a package inside it.
fn under(path: &str, module: &str) -> Option<String> {
    if path == module {
        return Some(String::new());
    }
    path.strip_prefix(module)
        .and_then(|rest| rest.strip_prefix('/'))
        .map(str::to_string)
}

impl Graph {
    fn fresh(&self) -> bool {
        let Ok(mut checked) = self.checked.lock() else {
            return false;
        };
        if checked.elapsed() < RECHECK {
            return true;
        }
        let same = self
            .stamps
            .iter()
            .all(|(path, stamp)| modified(path) == *stamp)
            && manifests_in(&self.root) == self.listed;
        if same {
            *checked = Instant::now();
        }
        same
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn goroot(&self) -> Option<&Path> {
        self.goroot.as_deref()
    }

    /// The module a file or folder is in: a local one, or the one in the
    /// module cache its path is under.
    pub fn module_of(&self, file: &Path) -> Option<Arc<Module>> {
        if let Some(local) = self
            .modules
            .iter()
            .find(|module| file.starts_with(&module.dir))
        {
            return Some(local.clone());
        }
        // A dependency: its own `go.mod` says what it requires.
        let mut dir = file.parent();
        while let Some(at) = dir {
            if !at.starts_with(self.modcache.as_deref()?) {
                break;
            }
            let manifest = at.join("go.mod");
            if manifest.is_file() {
                let mut module = parse_go_mod(&std::fs::read_to_string(&manifest).ok()?);
                module.dir = at.to_path_buf();
                return Some(Arc::new(module));
            }
            dir = at.parent();
        }
        None
    }

    /// How the window spells a folder: relative inside the work tree, `~go/…` outside it.
    pub fn window_path(&self, real: &Path) -> Option<String> {
        if let Ok(inside) = real.strip_prefix(&self.root) {
            return Some(files::slashed(inside));
        }
        if let Some(goroot) = &self.goroot {
            if let Ok(inner) = real.strip_prefix(goroot.join("src")) {
                return Some(join_window(
                    &format!("{VIRTUAL}/std"),
                    &files::slashed(inner),
                ));
            }
        }
        if let Some(cache) = &self.modcache {
            if let Ok(inner) = real.strip_prefix(cache) {
                // `github.com/!burnt!sushi/toml@v1.3.2/decode.go`: unescape the label.
                let inner = files::slashed(inner);
                let at = inner.find('@')?;
                let end = inner[at..]
                    .find('/')
                    .map(|cut| at + cut)
                    .unwrap_or(inner.len());
                let label = unescape(&inner[..end]);
                return Some(join_window(
                    &format!("{VIRTUAL}/{label}"),
                    inner[end..].trim_start_matches('/'),
                ));
            }
        }
        // A `replace` to a folder outside the work tree.
        for module in &self.modules {
            for replace in &module.replaces {
                if !is_local_path(&replace.new) {
                    continue;
                }
                let dir = canonical(&module.dir.join(&replace.new));
                if dir.starts_with(&self.root) {
                    continue;
                }
                if let Ok(inner) = real.strip_prefix(&dir) {
                    return Some(join_window(
                        &format!("{VIRTUAL}/{}@local", replace.old),
                        &files::slashed(inner),
                    ));
                }
            }
        }
        None
    }

    /// Where the package `import` is, seen from the module `from`.
    pub fn locate(&self, from: Option<&Module>, import: &str) -> Option<Place> {
        let import = import.trim();
        if import.is_empty() {
            return None;
        }
        // This module's own packages, then the work tree's other modules
        // (a `go.work`, or a module that names its sibling).
        let mut locals: Vec<&Module> = from.into_iter().collect();
        locals.extend(self.modules.iter().map(|module| module.as_ref()));
        for module in &locals {
            if let Some(rest) = under(import, &module.path) {
                let dir = module.dir.join(&rest);
                if dir.is_dir() {
                    return self.place(&dir);
                }
            }
        }
        if let Some(module) = from {
            // `replace old => ./folder` or `=> other/module v1.2.3`.
            for replace in &module.replaces {
                let Some(rest) = under(import, &replace.old) else {
                    continue;
                };
                if is_local_path(&replace.new) {
                    let dir = canonical(&module.dir.join(&replace.new)).join(&rest);
                    if dir.is_dir() {
                        return self.place(&dir);
                    }
                } else if let Some(version) = &replace.new_version {
                    if let Some(found) = self.in_cache(&replace.new, version, &rest) {
                        return Some(found);
                    }
                }
            }
            // A vendored copy.
            let vendored = module.dir.join("vendor").join(import);
            if vendored.is_dir() {
                return self.place(&vendored);
            }
        }
        if is_std(import) {
            let Some(goroot) = &self.goroot else {
                return Some(Place::NoStd);
            };
            let dir = goroot.join("src").join(import);
            return if dir.is_dir() { self.place(&dir) } else { None };
        }
        // The longest module path that holds the import, from what is required.
        let mut best: Option<(&str, &str)> = None;
        let requires = from
            .into_iter()
            .flat_map(|module| module.requires.iter())
            .chain(
                self.modules
                    .iter()
                    .flat_map(|module| module.requires.iter()),
            );
        for (path, version) in requires {
            if under(import, path).is_some()
                && best.map_or(true, |(held, _)| path.len() > held.len())
            {
                best = Some((path, version));
            }
        }
        let (path, version) = best?;
        let rest = under(import, path).unwrap_or_default();
        self.in_cache(path, version, &rest)
            .or_else(|| Some(Place::Missing(path.to_string())))
    }

    fn in_cache(&self, module: &str, version: &str, rest: &str) -> Option<Place> {
        let cache = self.modcache.as_ref()?;
        let dir = cache.join(format!("{}@{}", escape(module), escape(version)));
        let dir = if rest.is_empty() { dir } else { dir.join(rest) };
        if dir.is_dir() {
            self.place(&dir)
        } else {
            None
        }
    }

    fn place(&self, dir: &Path) -> Option<Place> {
        let dir = canonical(dir);
        let window = self.window_path(&dir)?;
        Some(Place::Dir { dir, window })
    }

    /// The folder a `~go/<label>` names, if this work tree's modules lead to it.
    fn label_dir(&self, label: &str) -> Option<PathBuf> {
        if label == "std" {
            return self.goroot.as_ref().map(|goroot| goroot.join("src"));
        }
        let (module, version) = label.rsplit_once('@')?;
        if version == "local" {
            for local in &self.modules {
                for replace in &local.replaces {
                    if replace.old == module && is_local_path(&replace.new) {
                        return Some(canonical(&local.dir.join(&replace.new)));
                    }
                }
            }
            return None;
        }
        let known = self.modules.iter().any(|local| {
            local
                .requires
                .iter()
                .any(|(path, held)| path == module && held == version)
                || local.replaces.iter().any(|replace| {
                    replace.new == module && replace.new_version.as_deref() == Some(version)
                })
        });
        let cache = self.modcache.as_ref()?;
        let dir = cache.join(format!("{}@{}", escape(module), escape(version)));
        // A module only a dependency requires is still in the module cache,
        // and nothing outside the cache can be named this way.
        (known || dir.is_dir()).then_some(dir)
    }
}

fn join_window(label: &str, inner: &str) -> String {
    if inner.is_empty() {
        label.to_string()
    } else {
        format!("{label}/{inner}")
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut upper = false;
    for c in text.chars() {
        if c == '!' {
            upper = true;
            continue;
        }
        out.push(if upper { c.to_ascii_uppercase() } else { c });
        upper = false;
    }
    out
}

fn is_local_path(path: &str) -> bool {
    path.starts_with("./")
        || path.starts_with("../")
        || path.starts_with('/')
        || path == "."
        || path == ".."
}

/// Splits `~go/github.com/a/b@v1.2.3/x/y.go` into the label and the path inside it.
fn split_virtual(relative: &str) -> Option<(&str, &str)> {
    let rest = relative.strip_prefix(VIRTUAL)?.strip_prefix('/')?;
    if let Some(inner) = rest.strip_prefix("std") {
        if inner.is_empty() || inner.starts_with('/') {
            return Some(("std", inner.trim_start_matches('/')));
        }
    }
    let at = rest.find('@')?;
    let end = rest[at..]
        .find('/')
        .map(|cut| at + cut)
        .unwrap_or(rest.len());
    Some((&rest[..end], rest[end..].trim_start_matches('/')))
}

/// A `~go/…` path made real: only for a module the work tree's `go.mod`
/// files lead to, and only a file inside it. `None` for any other path.
pub fn resolve_virtual(root: &Path, relative: &str) -> Option<Result<PathBuf, String>> {
    if !is_virtual(relative) {
        return None;
    }
    Some((|| {
        let (label, inner) =
            split_virtual(relative).ok_or_else(|| format!("{relative}: no such module here"))?;
        if inner
            .split('/')
            .any(|part| part == ".." || part.eq_ignore_ascii_case(".git"))
            || Path::new(inner).components().any(|part| {
                matches!(
                    part,
                    Component::Prefix(_) | Component::RootDir | Component::ParentDir
                )
            })
        {
            return Err(format!("{relative} is not inside its module"));
        }
        let graph = graph(root);
        let dir = graph
            .label_dir(label)
            .ok_or_else(|| format!("{relative}: no such module here"))?;
        let dir = dir
            .canonicalize()
            .map_err(|_| format!("{relative}: not on this machine"))?;
        let joined = if inner.is_empty() {
            dir.clone()
        } else {
            dir.join(inner)
        };
        let real = joined
            .canonicalize()
            .map_err(|_| format!("{relative} is not there any more"))?;
        if !real.starts_with(&dir) {
            return Err(format!("{relative} is not inside its module"));
        }
        Ok(real)
    })())
}

/// The `.go` files of every module the work tree requires that is in the
/// module cache, as `~go/…` paths, for the file finder's dependencies toggle.
pub fn dependency_sources(root: &Path, room: usize) -> Vec<String> {
    let graph = graph(root);
    if graph.modules.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for module in &graph.modules {
        for (path, version) in &module.requires {
            if out.len() >= room || !seen.insert((path.clone(), version.clone())) {
                continue;
            }
            let label = format!("{path}@{version}");
            let Some(dir) = graph.label_dir(&label) else {
                continue;
            };
            if !dir.is_dir() {
                continue;
            }
            let mut stack = vec![dir.clone()];
            let mut count = 0;
            while let Some(at) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&at) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    let path = entry.path();
                    if kind.is_dir() {
                        let name = entry.file_name();
                        let name = name.to_string_lossy();
                        if !name.starts_with('.') && name != "testdata" {
                            stack.push(path);
                        }
                    } else if kind.is_file()
                        && path
                            .extension()
                            .is_some_and(|ext| ext == "go" || ext == "mod")
                    {
                        if count >= MAX_FILES_PER_MODULE || out.len() >= room {
                            break;
                        }
                        if let Ok(inner) = path.strip_prefix(&dir) {
                            out.push(format!("{VIRTUAL}/{label}/{}", files::slashed(inner)));
                            count += 1;
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_forms_of_require_and_replace() {
        let module = parse_go_mod(
            "module github.com/acme/app // the app\n\ngo 1.22\n\nrequire github.com/a/b v1.0.0\n\nrequire (\n\tgithub.com/BurntSushi/toml v1.3.2\n\tgolang.org/x/text v0.14.0 // indirect\n)\n\nreplace github.com/a/b => ../b\nreplace (\n\tgolang.org/x/text v0.14.0 => golang.org/x/text v0.15.0\n)\n",
        );
        assert_eq!(module.path, "github.com/acme/app");
        assert_eq!(
            module.requires,
            vec![
                ("github.com/a/b".to_string(), "v1.0.0".to_string()),
                (
                    "github.com/BurntSushi/toml".to_string(),
                    "v1.3.2".to_string()
                ),
                ("golang.org/x/text".to_string(), "v0.14.0".to_string()),
            ]
        );
        assert_eq!(module.replaces.len(), 2);
        assert_eq!(module.replaces[0].new, "../b");
        assert_eq!(module.replaces[1].new_version.as_deref(), Some("v0.15.0"));
    }

    #[test]
    fn escapes_capitals_as_the_module_cache_does() {
        assert_eq!(
            escape("github.com/BurntSushi/toml"),
            "github.com/!burnt!sushi/toml"
        );
        assert_eq!(
            unescape("github.com/!burnt!sushi/toml@v1.3.2"),
            "github.com/BurntSushi/toml@v1.3.2"
        );
        assert!(is_std("net/http"));
        assert!(!is_std("github.com/a/b"));
    }

    #[test]
    fn splits_a_window_path() {
        assert_eq!(
            split_virtual("~go/github.com/a/b@v1.0.0/sub/x.go"),
            Some(("github.com/a/b@v1.0.0", "sub/x.go"))
        );
        assert_eq!(
            split_virtual("~go/std/net/http/server.go"),
            Some(("std", "net/http/server.go"))
        );
        assert_eq!(split_virtual("~go/nothing/here.go"), None);
    }
}
