//! The crates a Rust file can name, and where their source is.
//!
//! The work tree's own packages are every `Cargo.toml` with a `[package]` in
//! it, whether they sit in a `[workspace]` or not. What they depend on is
//! found where cargo put it, without running cargo:
//!
//! - Registry crates in `$CARGO_HOME/registry/src/<index>/<name>-<version>/`,
//!   the version taken from the `Cargo.lock` next to the workspace (the one
//!   the depending package's lock entry names when there are several), else
//!   the newest one unpacked there.
//! - Git dependencies in `$CARGO_HOME/git/checkouts/<repo>-<hash>/<rev>/`,
//!   by the revision the lock file pins.
//! - Path dependencies where their `path =` says.
//! - `std`, `core`, `alloc` and `proc_macro` in the `rust-src` component,
//!   `$RUST_SRC_PATH`, a rustup toolchain's `lib/rustlib/src/rust/library`, or
//!   what `rustc --print sysroot` says (with a timeout).
//!
//! Anything missing is left out quietly: a click then lands nowhere rather
//! than failing. Nothing here runs cargo or touches the network.
//!
//! Sources outside the work tree get a path the window can hold:
//! `~cargo/<label>/src/lib.rs`, where the label is `serde-1.0.219`,
//! `tokio-abc1234` for a git checkout, `foo-path` for a path dependency
//! outside the tree, or `rust-std`. [`resolve_virtual`] turns that back into
//! a real path, and only for a package this work tree's lock files or
//! manifests lead to, so the window cannot read anything else through it.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::files;

/// The first part of a path that is a crate's source outside the work tree.
pub const VIRTUAL: &str = "~cargo";

/// How long a graph is trusted before its manifests are looked at again.
const RECHECK: Duration = Duration::from_secs(2);

/// How many files of one dependency the file finder is given, and of all.
const MAX_FILES_PER_CRATE: usize = 20_000;

/// Whether a window path is a crate's source outside the work tree.
pub fn is_virtual(path: &str) -> bool {
    path.strip_prefix(VIRTUAL)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// One package: a crate's manifest and where its targets start.
#[derive(Debug, Clone)]
pub struct Package {
    /// As the manifest spells it: `laravel-macros`.
    pub name: String,
    pub version: String,
    /// The folder with its `Cargo.toml`, canonical.
    pub dir: PathBuf,
    /// How the window spells its folder when it is outside the work tree.
    pub label: Option<String>,
    /// The library's root file, absolute.
    pub lib: Option<PathBuf>,
    /// `src/main.rs` and `src/bin/*`, absolute.
    pub bins: Vec<PathBuf>,
    pub proc_macro: bool,
    pub deps: Vec<Dep>,
    /// In the work tree: the project's own.
    pub local: bool,
}

impl Package {
    /// The name code uses for it: hyphens are underscores.
    pub fn crate_name(&self) -> String {
        self.name.replace('-', "_")
    }
}

/// One dependency of a package, by the name its code uses.
#[derive(Debug, Clone)]
pub struct Dep {
    /// `serde_json`, or the name it was renamed to.
    pub alias: String,
    /// The package's own name: `serde-json`.
    pub package: String,
    pub path: Option<PathBuf>,
    pub git: bool,
}

#[derive(Debug, Clone)]
struct LockPkg {
    name: String,
    version: String,
    source: Option<String>,
    deps: Vec<String>,
}

/// Where cargo keeps what it downloads, and where the standard library's
/// source is, for one work tree. Set only by tests and left alone otherwise.
#[derive(Clone, Debug, Default)]
pub struct Homes {
    pub cargo_home: Option<PathBuf>,
    pub rust_src: Option<PathBuf>,
}

fn homes_override() -> &'static Mutex<HashMap<PathBuf, Homes>> {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Homes>>> = OnceLock::new();
    ALL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Points one work tree at another cargo home and standard library source.
/// For tests, which cannot touch the machine's own.
pub fn set_homes(root: &Path, homes: Homes) {
    let key = canonical(root);
    if let Ok(mut all) = homes_override().lock() {
        all.insert(key.clone(), homes);
    }
    if let Ok(mut all) = graphs().lock() {
        all.remove(&key);
    }
}

/// Whether a test set this work tree's homes itself.
fn homes_set_given(root: &Path) -> bool {
    homes_override()
        .lock()
        .map(|all| all.contains_key(root))
        .unwrap_or(false)
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn default_cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".cargo")))
        .filter(|dir| dir.is_dir())
}

/// The standard library's source: `library/` with `std`, `core`, `alloc`.
fn default_rust_src() -> Option<PathBuf> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let has_core = |dir: &Path| dir.join("core/src/lib.rs").is_file();
            if let Some(dir) = std::env::var_os("RUST_SRC_PATH").map(PathBuf::from) {
                if has_core(&dir) {
                    return Some(dir);
                }
            }
            // rustup's toolchains, the stable one first: no process to run.
            let rustup = std::env::var_os("RUSTUP_HOME")
                .map(PathBuf::from)
                .or_else(|| home_dir().map(|home| home.join(".rustup")));
            if let Some(toolchains) = rustup.map(|dir| dir.join("toolchains")) {
                let mut names: Vec<PathBuf> = std::fs::read_dir(&toolchains)
                    .map(|list| list.filter_map(Result::ok).map(|e| e.path()).collect())
                    .unwrap_or_default();
                names.sort_by_key(|dir| {
                    let name = dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    (!name.starts_with("stable"), name)
                });
                for dir in names {
                    let library = dir.join("lib/rustlib/src/rust/library");
                    if has_core(&library) {
                        return Some(library);
                    }
                }
            }
            let sysroot = rustc_sysroot()?;
            let library = sysroot.join("lib/rustlib/src/rust/library");
            has_core(&library).then_some(library)
        })
        .clone()
}

/// `rustc --print sysroot`, given two seconds.
fn rustc_sysroot() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![PathBuf::from("rustc")];
    if let Some(home) = default_cargo_home() {
        candidates.push(home.join("bin").join("rustc"));
    }
    for program in candidates {
        let Ok(mut child) = std::process::Command::new(&program)
            .args(["--print", "sysroot"])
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
                    let mut out = String::new();
                    if let Some(mut stdout) = child.stdout.take() {
                        use std::io::Read;
                        let _ = stdout.read_to_string(&mut out);
                    }
                    let dir = PathBuf::from(out.trim());
                    if dir.is_dir() {
                        return Some(dir);
                    }
                    break;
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
    None
}

/// The standard library's own crates, by the name code uses.
pub const SYSROOT_CRATES: [&str; 5] = ["std", "core", "alloc", "proc_macro", "test"];

/// Every package one work tree's code can reach.
pub struct Graph {
    root: PathBuf,
    locals: Vec<Arc<Package>>,
    lock: Vec<LockPkg>,
    homes: Homes,
    /// Packages outside the work tree, by label, read when first asked for.
    externals: Mutex<HashMap<String, Option<Arc<Package>>>>,
    /// The manifests and lock files read, to tell when to read them again.
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
    manifests: Vec<String>,
    checked: Mutex<Instant>,
}

fn graphs() -> &'static Mutex<HashMap<PathBuf, Arc<Graph>>> {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<Graph>>>> = OnceLock::new();
    ALL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
}

/// The `Cargo.toml` files of the work tree, relative.
fn manifests_in(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = files::all_files(root)
        .map(|all| {
            all.iter()
                .filter(|path| path.rsplit('/').next() == Some("Cargo.toml"))
                .filter(|path| !path.split('/').any(|part| part == "target"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// The package graph for a work tree, read again when a manifest or lock
/// file changed.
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

/// Drops what was read for a work tree: its project was closed.
pub fn forget(root: &Path) {
    if let Ok(mut all) = graphs().lock() {
        all.remove(&canonical(root));
    }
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
            && manifests_in(&self.root) == self.manifests;
        if same {
            *checked = Instant::now();
        }
        same
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn locals(&self) -> &[Arc<Package>] {
        &self.locals
    }

    /// The package a file belongs to: the deepest one whose folder holds it.
    pub fn package_of(&self, file: &Path) -> Option<Arc<Package>> {
        let mut best: Option<Arc<Package>> = None;
        let mut consider = |pkg: &Arc<Package>| {
            if file.starts_with(&pkg.dir)
                && best.as_ref().map_or(true, |b| {
                    pkg.dir.components().count() > b.dir.components().count()
                })
            {
                best = Some(pkg.clone());
            }
        };
        for pkg in &self.locals {
            consider(pkg);
        }
        if let Ok(all) = self.externals.lock() {
            for pkg in all.values().flatten() {
                consider(pkg);
            }
        }
        if best.is_none() {
            // A crate of the standard library not asked for yet.
            if let Some(src) = &self.homes.rust_src {
                if let Ok(inner) = file.strip_prefix(canonical(src)) {
                    let first = inner
                        .components()
                        .next()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())?;
                    return self.sysroot(&first);
                }
            }
        }
        best
    }

    /// A crate of the standard library: `std`, `core`, `alloc`.
    pub fn sysroot(&self, name: &str) -> Option<Arc<Package>> {
        if !SYSROOT_CRATES.contains(&name) {
            return None;
        }
        let label = format!("rust-{name}");
        self.external(&label, || {
            let library = canonical(self.homes.rust_src.as_ref()?);
            let dir = library.join(name);
            let lib = dir.join("src/lib.rs");
            if !lib.is_file() {
                return None;
            }
            let deps = match name {
                "std" => vec!["core", "alloc"],
                "alloc" => vec!["core"],
                "proc_macro" | "test" => vec!["core", "std"],
                _ => vec![],
            };
            Some(Package {
                name: name.to_string(),
                version: String::new(),
                dir,
                label: Some(label.clone()),
                lib: Some(lib),
                bins: Vec::new(),
                proc_macro: false,
                deps: deps
                    .into_iter()
                    .map(|dep| Dep {
                        alias: dep.to_string(),
                        package: dep.to_string(),
                        path: None,
                        git: false,
                    })
                    .collect(),
                local: false,
            })
        })
    }

    fn external(
        &self,
        label: &str,
        make: impl FnOnce() -> Option<Package>,
    ) -> Option<Arc<Package>> {
        if let Some(known) = self.externals.lock().ok()?.get(label) {
            return known.clone();
        }
        let made = make().map(Arc::new);
        // One that is not on disk is looked for again next time: a `cargo
        // fetch` may have put it there without touching the lock file.
        if let (Some(found), Ok(mut all)) = (&made, self.externals.lock()) {
            all.insert(label.to_string(), Some(found.clone()));
        }
        made
    }

    /// The package a dependency name means in `from`'s code: `serde`,
    /// `laravel`, `std`, or a sibling crate of the workspace.
    pub fn dependency(&self, from: &Package, alias: &str) -> Option<Arc<Package>> {
        if SYSROOT_CRATES.contains(&alias) && !from.deps.iter().any(|dep| dep.alias == alias) {
            return self.sysroot(alias);
        }
        if let Some(dep) = from.deps.iter().find(|dep| dep.alias == alias) {
            if let Some(path) = &dep.path {
                let dir = canonical(path);
                if let Some(local) = self.locals.iter().find(|pkg| pkg.dir == dir) {
                    return Some(local.clone());
                }
                let label = format!("{}-path", dep.package);
                return self.external(&label, || read_package(&dir, Some(label.clone()), false));
            }
            if let Some(local) = self
                .locals
                .iter()
                .find(|pkg| pkg.name == dep.package && !dep.git)
            {
                // A workspace member named without a path (`workspace = true`).
                if from.local {
                    return Some(local.clone());
                }
            }
            let entry = self.locked(from, &dep.package);
            return match entry {
                Some(entry) => self.package_from_lock(&entry),
                None => self.newest_in_registry(&dep.package),
            };
        }
        // Its own library, from a binary, a test or an example.
        if from.crate_name() == alias && from.lib.is_some() {
            return self
                .locals
                .iter()
                .find(|pkg| pkg.dir == from.dir)
                .cloned()
                .or_else(|| {
                    from.label
                        .as_ref()
                        .and_then(|label| self.externals.lock().ok()?.get(label).cloned().flatten())
                });
        }
        // A sibling in the workspace, even when the manifest could not say.
        if from.local {
            if let Some(local) = self.locals.iter().find(|pkg| pkg.crate_name() == alias) {
                return Some(local.clone());
            }
        }
        None
    }

    /// The lock entry for `name` as `from` depends on it.
    fn locked(&self, from: &Package, name: &str) -> Option<LockPkg> {
        let candidates: Vec<&LockPkg> = self.lock.iter().filter(|one| one.name == name).collect();
        if candidates.len() <= 1 {
            return candidates.first().map(|one| (*one).clone());
        }
        let own = self
            .lock
            .iter()
            .find(|one| one.name == from.name && one.version == from.version);
        if let Some(own) = own {
            for dep in &own.deps {
                let mut parts = dep.split_whitespace();
                if parts.next() != Some(name) {
                    continue;
                }
                if let Some(version) = parts.next() {
                    if let Some(found) = candidates.iter().find(|one| one.version == version) {
                        return Some((*found).clone());
                    }
                }
            }
        }
        candidates
            .into_iter()
            .max_by(|a, b| compare_versions(&a.version, &b.version))
            .cloned()
    }

    fn package_from_lock(&self, entry: &LockPkg) -> Option<Arc<Package>> {
        let source = entry.source.as_deref().unwrap_or("");
        if let Some(git) = source.strip_prefix("git+") {
            let rev = git.rsplit_once('#').map(|(_, rev)| rev).unwrap_or("");
            let short: String = rev.chars().take(7).collect();
            if short.is_empty() {
                return None;
            }
            let label = format!("{}-{short}", entry.name);
            return self.external(&label, || {
                let dir = self.git_checkout(&entry.name, &short)?;
                read_package(&dir, Some(label.clone()), false)
            });
        }
        if source.starts_with("registry+") || source.starts_with("sparse+") {
            let label = format!("{}-{}", entry.name, entry.version);
            return self.external(&label, || {
                let dir = self.registry_dir(&label)?;
                read_package(&dir, Some(label.clone()), false)
            });
        }
        // A path dependency of some other package: the locals have it.
        self.locals
            .iter()
            .find(|pkg| pkg.name == entry.name)
            .cloned()
    }

    fn registry_roots(&self) -> Vec<PathBuf> {
        let Some(home) = &self.homes.cargo_home else {
            return Vec::new();
        };
        let mut roots: Vec<PathBuf> = std::fs::read_dir(home.join("registry/src"))
            .map(|list| list.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default();
        roots.sort();
        roots
    }

    fn registry_dir(&self, label: &str) -> Option<PathBuf> {
        self.registry_roots()
            .into_iter()
            .map(|root| root.join(label))
            .find(|dir| dir.join("Cargo.toml").is_file())
            .map(|dir| canonical(&dir))
    }

    /// With no lock file: the newest copy of a crate unpacked in the registry.
    fn newest_in_registry(&self, name: &str) -> Option<Arc<Package>> {
        let prefix = format!("{name}-");
        let mut best: Option<String> = None;
        for root in self.registry_roots() {
            let Ok(list) = std::fs::read_dir(&root) else {
                continue;
            };
            for entry in list.filter_map(Result::ok) {
                let file = entry.file_name().to_string_lossy().into_owned();
                let Some(version) = file.strip_prefix(&prefix) else {
                    continue;
                };
                if !version.starts_with(|c: char| c.is_ascii_digit()) {
                    continue;
                }
                if best
                    .as_deref()
                    .map_or(true, |b| compare_versions(version, b).is_gt())
                {
                    best = Some(version.to_string());
                }
            }
        }
        let version = best?;
        let label = format!("{name}-{version}");
        self.external(&label, || {
            let dir = self.registry_dir(&label)?;
            read_package(&dir, Some(label.clone()), false)
        })
    }

    fn git_checkout(&self, name: &str, short: &str) -> Option<PathBuf> {
        let home = self.homes.cargo_home.as_ref()?;
        let checkouts = std::fs::read_dir(home.join("git/checkouts")).ok()?;
        for repo in checkouts.filter_map(Result::ok) {
            let at = repo.path().join(short);
            if !at.is_dir() {
                continue;
            }
            if let Some(dir) = find_manifest(&at, name, 3) {
                return Some(canonical(&dir));
            }
        }
        None
    }

    /// A package by its label, as a window path names it.
    pub fn by_label(&self, label: &str) -> Option<Arc<Package>> {
        if let Some(known) = self.externals.lock().ok()?.get(label) {
            return known.clone();
        }
        if let Some(name) = label.strip_prefix("rust-") {
            if let Some(found) = self.sysroot(name) {
                return Some(found);
            }
        }
        if let Some(name) = label.strip_suffix("-path") {
            // Path dependencies are only known by asking the packages that
            // name them.
            for pkg in &self.locals {
                if pkg
                    .deps
                    .iter()
                    .any(|dep| dep.package == name && dep.path.is_some())
                {
                    let alias = pkg
                        .deps
                        .iter()
                        .find(|dep| dep.package == name)
                        .map(|dep| dep.alias.clone())
                        .unwrap_or_default();
                    return self.dependency(pkg, &alias);
                }
            }
        }
        for entry in &self.lock {
            let source = entry.source.as_deref().unwrap_or("");
            let mine = if source.starts_with("git+") {
                label
                    .strip_prefix(&format!("{}-", entry.name))
                    .is_some_and(|rest| {
                        source
                            .rsplit_once('#')
                            .is_some_and(|(_, rev)| rev.starts_with(rest) && rest.len() == 7)
                    })
            } else {
                label == format!("{}-{}", entry.name, entry.version)
            };
            if mine {
                return self.package_from_lock(entry);
            }
        }
        // A crate with no lock file around it, taken from the registry.
        let (name, version) = split_label(label)?;
        if self.lock.is_empty() || !self.lock.iter().any(|one| one.name == name) {
            let dir = self.registry_dir(label)?;
            let _ = version;
            return self.external(label, || read_package(&dir, Some(label.to_string()), false));
        }
        None
    }

    /// Every dependency the lock files list, read from where cargo put it.
    pub fn externals_all(&self) -> Vec<Arc<Package>> {
        let mut out: Vec<Arc<Package>> = Vec::new();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for entry in &self.lock {
            if entry.source.is_none() {
                continue;
            }
            if let Some(pkg) = self.package_from_lock(entry) {
                if seen.insert(pkg.dir.clone()) {
                    out.push(pkg);
                }
            }
        }
        for pkg in &self.locals {
            for dep in &pkg.deps {
                if dep.path.is_some() {
                    if let Some(found) = self.dependency(pkg, &dep.alias) {
                        if !found.local && seen.insert(found.dir.clone()) {
                            out.push(found);
                        }
                    }
                }
            }
        }
        if !self.locals.is_empty() {
            for name in ["std", "core", "alloc", "proc_macro"] {
                if let Some(pkg) = self.sysroot(name) {
                    if seen.insert(pkg.dir.clone()) {
                        out.push(pkg);
                    }
                }
            }
        }
        out
    }

    /// The path the window uses for a file: relative to the work tree, or
    /// `~cargo/<label>/…` for a dependency's. `None` for anything else.
    pub fn window_path(&self, file: &Path) -> Option<String> {
        if let Ok(inner) = file.strip_prefix(&self.root) {
            return Some(files::slashed(inner));
        }
        let pkg = self.package_of(file)?;
        let label = pkg.label.as_ref()?;
        let inner = file.strip_prefix(&pkg.dir).ok()?;
        Some(format!("{VIRTUAL}/{label}/{}", files::slashed(inner)))
    }
}

fn split_label(label: &str) -> Option<(&str, &str)> {
    // `serde_json-1.0.140`: the version starts at the last `-` before a digit.
    let at = label
        .char_indices()
        .rev()
        .find(|(at, c)| *c == '-' && label[at + 1..].starts_with(|d: char| d.is_ascii_digit()))
        .map(|(at, _)| at)?;
    Some((&label[..at], &label[at + 1..]))
}

/// Compares two versions the way people read them: `1.10.0` after `1.9.3`.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |v: &str| -> Vec<u64> {
        v.split(['.', '-', '+'])
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    parts(a).cmp(&parts(b))
}

/// The folder under `dir`, at most `depth` deep, whose manifest is the
/// package `name`.
fn find_manifest(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let manifest = dir.join("Cargo.toml");
    if let Ok(text) = std::fs::read_to_string(&manifest) {
        if let Ok(value) = text.parse::<toml::Table>() {
            let own = value
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str());
            if own == Some(name) {
                return Some(dir.to_path_buf());
            }
        }
    }
    if depth == 0 {
        return None;
    }
    let list = std::fs::read_dir(dir).ok()?;
    for entry in list.filter_map(Result::ok) {
        let path = entry.path();
        let file = entry.file_name();
        if !path.is_dir() || file == ".git" || file == "target" {
            continue;
        }
        if let Some(found) = find_manifest(&path, name, depth - 1) {
            return Some(found);
        }
    }
    None
}

fn build(root: &Path) -> Graph {
    let homes_set = homes_override()
        .lock()
        .ok()
        .and_then(|all| all.get(root).cloned());
    let homes = match homes_set {
        Some(set) => Homes {
            cargo_home: set.cargo_home.filter(|dir| dir.is_dir()),
            rust_src: set
                .rust_src
                .filter(|dir| dir.join("core/src/lib.rs").is_file()),
        },
        // The standard library's source is looked for once a package is
        // found: a work tree with no Rust in it never asks `rustc`.
        None => Homes {
            cargo_home: default_cargo_home(),
            rust_src: None,
        },
    };
    let mut homes = homes;
    let asked_for = homes_set_given(root);
    let manifests = manifests_in(root);
    let mut stamps: Vec<(PathBuf, Option<SystemTime>)> = Vec::new();
    let mut locals: Vec<Arc<Package>> = Vec::new();
    let mut lock_files: HashSet<PathBuf> = HashSet::new();
    // `[workspace.dependencies]`, by the folder of the workspace's manifest.
    let mut workspaces: HashMap<PathBuf, toml::Table> = HashMap::new();
    for relative in &manifests {
        let path = root.join(relative);
        stamps.push((path.clone(), modified(&path)));
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(table) = text.parse::<toml::Table>() else {
            continue;
        };
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        if let Some(deps) = table
            .get("workspace")
            .and_then(|w| w.get("dependencies"))
            .and_then(|d| d.as_table())
        {
            workspaces.insert(dir.clone(), deps.clone());
        }
    }
    for relative in &manifests {
        let path = root.join(relative);
        let dir = canonical(path.parent().unwrap_or(root));
        let Some(mut pkg) = read_package(&dir, None, true) else {
            continue;
        };
        // `foo = { workspace = true }`: the workspace's entry says where.
        for dep in pkg.deps.iter_mut() {
            if dep.path.is_some() || dep.git {
                continue;
            }
            let mut up = dir.as_path();
            loop {
                if let Some(table) = workspaces.get(up) {
                    if let Some(entry) = table.get(&dep.package).or_else(|| table.get(&dep.alias)) {
                        if let Some(rel) = entry.get("path").and_then(|p| p.as_str()) {
                            dep.path = Some(up.join(rel));
                        }
                        if entry.get("git").is_some() {
                            dep.git = true;
                        }
                        if let Some(real) = entry.get("package").and_then(|p| p.as_str()) {
                            dep.package = real.to_string();
                        }
                    }
                    break;
                }
                match up.parent() {
                    Some(parent) if parent.starts_with(root) => up = parent,
                    _ => break,
                }
            }
        }
        // The lock file of the workspace it is in: the nearest one up.
        let mut up = Some(dir.as_path());
        while let Some(at) = up {
            let lock = at.join("Cargo.lock");
            if lock.is_file() {
                lock_files.insert(lock);
                break;
            }
            if at == root {
                break;
            }
            up = at.parent();
        }
        locals.push(Arc::new(pkg));
    }
    let mut lock: Vec<LockPkg> = Vec::new();
    let mut sorted: Vec<PathBuf> = lock_files.into_iter().collect();
    sorted.sort();
    for path in sorted {
        stamps.push((path.clone(), modified(&path)));
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(table) = text.parse::<toml::Table>() else {
            continue;
        };
        let Some(list) = table.get("package").and_then(|p| p.as_array()) else {
            continue;
        };
        for entry in list {
            let get = |key: &str| entry.get(key).and_then(|v| v.as_str()).map(str::to_string);
            let (Some(name), Some(version)) = (get("name"), get("version")) else {
                continue;
            };
            let source = get("source");
            if lock
                .iter()
                .any(|one| one.name == name && one.version == version && one.source == source)
            {
                continue;
            }
            let deps = entry
                .get("dependencies")
                .and_then(|d| d.as_array())
                .map(|all| {
                    all.iter()
                        .filter_map(|d| d.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            lock.push(LockPkg {
                name,
                version,
                source,
                deps,
            });
        }
    }
    if !asked_for && !locals.is_empty() {
        homes.rust_src = default_rust_src();
    }
    Graph {
        root: root.to_path_buf(),
        locals,
        lock,
        homes,
        externals: Mutex::new(HashMap::new()),
        stamps,
        manifests,
        checked: Mutex::new(Instant::now()),
    }
}

/// A package's manifest, read: its name, targets and dependencies.
fn read_package(dir: &Path, label: Option<String>, local: bool) -> Option<Package> {
    let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    let table = text.parse::<toml::Table>().ok()?;
    let package = table.get("package")?;
    let name = package.get("name")?.as_str()?.to_string();
    let version = package
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let lib_table = table.get("lib");
    let lib = lib_table
        .and_then(|l| l.get("path"))
        .and_then(|p| p.as_str())
        .map(|p| dir.join(p))
        .or_else(|| Some(dir.join("src/lib.rs")))
        .filter(|p| p.is_file());
    let proc_macro = lib_table
        .and_then(|l| l.get("proc-macro").or_else(|| l.get("proc_macro")))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut bins: Vec<PathBuf> = Vec::new();
    if let Some(list) = table.get("bin").and_then(|b| b.as_array()) {
        for bin in list {
            if let Some(path) = bin.get("path").and_then(|p| p.as_str()) {
                bins.push(dir.join(path));
            }
        }
    }
    let main = dir.join("src/main.rs");
    if main.is_file() && !bins.contains(&main) {
        bins.push(main);
    }
    if let Ok(list) = std::fs::read_dir(dir.join("src/bin")) {
        for entry in list.filter_map(Result::ok) {
            let path = entry.path();
            let file = if path.is_dir() {
                path.join("main.rs")
            } else {
                path
            };
            if file.extension().is_some_and(|ext| ext == "rs")
                && file.is_file()
                && !bins.contains(&file)
            {
                bins.push(file);
            }
        }
    }
    let mut deps: Vec<Dep> = Vec::new();
    let mut add = |deps_table: &toml::Table| {
        for (key, value) in deps_table {
            let real = value
                .get("package")
                .and_then(|p| p.as_str())
                .unwrap_or(key)
                .to_string();
            let alias = key.replace('-', "_");
            if deps.iter().any(|dep: &Dep| dep.alias == alias) {
                continue;
            }
            let path = value
                .get("path")
                .and_then(|p| p.as_str())
                .map(|p| dir.join(p));
            deps.push(Dep {
                alias,
                package: real,
                path,
                git: value.get("git").is_some(),
            });
        }
    };
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(found) = table.get(section).and_then(|d| d.as_table()) {
            add(found);
        }
    }
    if let Some(targets) = table.get("target").and_then(|t| t.as_table()) {
        for target in targets.values() {
            for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(found) = target.get(section).and_then(|d| d.as_table()) {
                    add(found);
                }
            }
        }
    }
    Some(Package {
        name,
        version,
        dir: canonical(dir),
        label,
        lib: lib.map(|p| canonical(&p)),
        bins: bins.into_iter().map(|p| canonical(&p)).collect(),
        proc_macro,
        deps,
        local,
    })
}

/// Turns a window path under `~cargo/` into the file it names, for
/// [`files::resolve`]. `None` when the path is not one of these; an error
/// when it is one that leads nowhere or out of its package.
pub fn resolve_virtual(root: &Path, relative: &str) -> Option<Result<PathBuf, String>> {
    if !is_virtual(relative) {
        return None;
    }
    let rest = &relative[VIRTUAL.len() + 1..];
    let (label, inner) = rest.split_once('/').unwrap_or((rest, ""));
    Some((|| {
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
            return Err(format!("{relative} is not inside its crate"));
        }
        let graph = graph(root);
        let pkg = graph
            .by_label(label)
            .ok_or_else(|| format!("{relative}: no such crate here"))?;
        let joined = if inner.is_empty() {
            pkg.dir.clone()
        } else {
            pkg.dir.join(inner)
        };
        let real = joined
            .canonicalize()
            .map_err(|_| format!("{relative} is not there any more"))?;
        if !real.starts_with(&pkg.dir) {
            return Err(format!("{relative} is not inside its crate"));
        }
        Ok(real)
    })())
}

/// The source files of every dependency, as window paths, for the file
/// finder's and the search's dependencies toggle. At most `room`.
pub fn dependency_sources(root: &Path, room: usize) -> Vec<String> {
    let graph = graph(root);
    if graph.locals.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for pkg in graph.externals_all() {
        let Some(label) = &pkg.label else { continue };
        if out.len() >= room {
            break;
        }
        let walk = ignore::WalkBuilder::new(&pkg.dir)
            .standard_filters(false)
            .follow_links(false)
            .filter_entry(|entry| entry.file_name() != ".git" && entry.file_name() != "target")
            .build();
        let mut taken = 0;
        for entry in walk.filter_map(Result::ok) {
            if taken >= MAX_FILES_PER_CRATE || out.len() >= room {
                break;
            }
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let Ok(inner) = entry.path().strip_prefix(&pkg.dir) else {
                continue;
            };
            let inner = files::slashed(inner);
            // Cargo's own bookkeeping in every unpacked crate.
            if inner.starts_with(".cargo") || inner == "Cargo.toml.orig" {
                continue;
            }
            out.push(format!("{VIRTUAL}/{label}/{inner}"));
            taken += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_a_crate_path_from_a_project_path() {
        assert!(is_virtual("~cargo/serde-1.0.0/src/lib.rs"));
        assert!(!is_virtual("~cargofoo/x.rs"));
        assert!(!is_virtual("src/lib.rs"));
    }

    #[test]
    fn orders_versions_by_number() {
        assert!(compare_versions("1.10.0", "1.9.3").is_gt());
        assert!(compare_versions("0.3.0", "0.3.0").is_eq());
        assert_eq!(
            split_label("serde_json-1.0.140"),
            Some(("serde_json", "1.0.140"))
        );
        assert_eq!(
            split_label("tower-http-0.6.2"),
            Some(("tower-http", "0.6.2"))
        );
    }
}
