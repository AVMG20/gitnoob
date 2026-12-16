//! Magento 2, the basics:
//!
//! - ⌘-click a class in XML config (`di.xml`, `events.xml`, layouts,
//!   `webapi.xml`, `system.xml`...) opens it; `Foo\Bar::baz` and a `method=`
//!   next to `instance=`/`class=` open the method; a generated `FooFactory`,
//!   `Foo\Proxy` or `Foo\Interceptor` opens `Foo`.
//! - ⌘-click `Vendor_Module::path.phtml` (in XML, PHP or a template) opens the
//!   module's template for the area and any theme's override.
//! - ⌘-click `<update handle="x"/>` lists the layout files called `x.xml`.
//! - Classes the project's own XML names count as used.
//!
//! Which module and theme lives where comes from `app/code/*/*`,
//! `app/design/<area>/*/*`, a `registration.php` at the root and the packages
//! in `vendor/composer/installed.json`. vendor/ is never walked. The module
//! list and the index of class names in the project's XML are made on first
//! use and kept in the provider: the watcher drops the list when a
//! `registration.php` changes and the index when config XML does, and a
//! changed `composer.lock` or `installed.json` makes a new provider.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use super::{is_file, list, read_capped, string_at, target, FrameworkInfo, Links, Provider, Target};
use crate::deps;

pub struct Magento {
    version: Option<String>,
    how: &'static str,
    registry: Mutex<Option<Arc<Registry>>>,
    refs: Mutex<Option<Arc<Refs>>>,
}

/// A Magento 2 project, a Magento checkout, or one Magento module: `bin/magento`
/// with `app/etc/di.xml` or `app/etc/env.php`, a `composer.json` that requires
/// a `magento/*` package, or a `registration.php` that registers a component
/// next to `etc/module.xml`.
pub fn detect(root: &Path) -> Option<Arc<dyn Provider>> {
    let how = if is_file(root, "bin/magento")
        && (is_file(root, "app/etc/di.xml") || is_file(root, "app/etc/env.php"))
    {
        "bin/magento"
    } else if super::requires(root, |name| name.starts_with("magento/")) {
        "composer.json"
    } else if is_file(root, "etc/module.xml")
        && read_capped(root, "registration.php", MAX_SMALL)
            .is_some_and(|text| text.contains("ComponentRegistrar::register"))
    {
        "module"
    } else {
        return None;
    };
    Some(Arc::new(Magento {
        version: super::lock_version(root, &["magento/product-", "magento/framework"]),
        how,
        registry: Mutex::new(None),
        refs: Mutex::new(None),
    }))
}

impl Magento {
    fn registry(&self, root: &Path) -> Arc<Registry> {
        let mut kept = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        kept.get_or_insert_with(|| Arc::new(Registry::build(root))).clone()
    }

    fn refs(&self, root: &Path) -> Arc<Refs> {
        let mut kept = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        kept.get_or_insert_with(|| Arc::new(config_refs(root, &self.registry(root))))
            .clone()
    }
}

impl Provider for Magento {
    fn info(&self) -> FrameworkInfo {
        FrameworkInfo {
            id: "magento",
            name: "Magento",
            version: self.version.clone(),
            how: self.how,
        }
    }

    fn links_at(&self, root: &Path, path: &str, text: &str, byte: usize) -> Option<Links> {
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".xml") {
            xml_links(root, &self.registry(root), path, text, byte)
        } else if lower.ends_with(".php") || lower.ends_with(".phtml") {
            let (value, from, to) = string_at(text, byte)?;
            template_link(root, &self.registry(root), path, value, from, to)
        } else {
            None
        }
    }

    fn extra_references(&self, root: &Path, fqn: &str) -> Vec<Target> {
        let refs = self.refs(root);
        refs.get(&ref_key(fqn))
            .into_iter()
            .flatten()
            .map(|place| target(root, &place.path, place.line, place.column, "config", None))
            .collect()
    }

    /// Only the number, for the usage counts: no file is read for its lines.
    fn extra_reference_count(&self, root: &Path, fqn: &str) -> usize {
        self.refs(root).get(&ref_key(fqn)).map_or(0, Vec::len)
    }

    fn references_label(&self) -> &'static str {
        "Magento config"
    }

    fn touched(&self, relative: &str) {
        let first = relative.split('/').next().unwrap_or("");
        if matches!(
            first,
            ".idea" | ".vscode" | ".git" | "var" | "generated" | "pub" | "node_modules" | "vendor"
        ) {
            return;
        }
        if relative.ends_with("registration.php") {
            self.forget();
        } else if config_xml(relative) {
            *self.refs.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    fn forget(&self) {
        *self.registry.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.refs.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Whether a path is XML in a folder config is read from.
fn config_xml(relative: &str) -> bool {
    let parts: Vec<&str> = relative.split('/').collect();
    relative.ends_with(".xml")
        && parts[..parts.len() - 1]
            .iter()
            .any(|part| matches!(*part, "etc" | "layout" | "ui_component"))
}

// --- modules and themes ---------------------------------------------------------

/// `registration.php` and the like are a few lines.
const MAX_SMALL: u64 = 256 * 1024;
/// The most of a config file that is read: nothing anyone wrote by hand is
/// near this.
const MAX_CONFIG: u64 = 4 * 1024 * 1024;
/// `vendor/composer/installed.json` of a large shop is a few megabytes.
const MAX_INSTALLED: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    /// `Vendor_Module`.
    pub name: String,
    /// Its folder, relative, without a trailing slash; empty for the root.
    pub dir: String,
    pub vendor: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// `frontend` or `adminhtml`.
    pub area: String,
    /// `Vendor/name`.
    pub name: String,
    pub dir: String,
    pub vendor: bool,
}

#[derive(Debug, Default)]
pub struct Registry {
    pub modules: Vec<Module>,
    /// The project's themes first.
    pub themes: Vec<Theme>,
}

/// The components a `registration.php` registers: `(kind, name)` with kind
/// `MODULE` or `THEME`.
pub fn registrations(text: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("ComponentRegistrar::register") {
        let after = &rest[at + "ComponentRegistrar::register".len()..];
        let Some(open) = after.find('(') else { break };
        let args = &after[open + 1..];
        let close = args.find(')').unwrap_or(args.len());
        let mut parts = args[..close].splitn(3, ',');
        let kind = parts.next().unwrap_or("");
        let name = parts
            .next()
            .map(|name| name.trim().trim_matches(|c| c == '\'' || c == '"').to_string())
            .unwrap_or_default();
        let kind = if kind.contains("MODULE") {
            Some("MODULE")
        } else if kind.contains("THEME") {
            Some("THEME")
        } else {
            None
        };
        if let (Some(kind), false) = (kind, name.is_empty()) {
            out.push((kind, name));
        }
        rest = &args[close..];
    }
    out
}

impl Registry {
    fn add(&mut self, root: &Path, registration: &str, vendor: bool) {
        let Some(text) = read_capped(root, registration, MAX_SMALL) else {
            return;
        };
        let dir = registration
            .rsplit_once('/')
            .map_or(String::new(), |(dir, _)| dir.to_string());
        for (kind, name) in registrations(&text) {
            if kind == "MODULE" {
                if self.module(&name).is_none() {
                    self.modules.push(Module { name, dir: dir.clone(), vendor });
                }
            } else if let Some((area, theme)) = name.split_once('/') {
                if !self.themes.iter().any(|known| known.area == area && known.name == theme) {
                    self.themes.push(Theme {
                        area: area.to_string(),
                        name: theme.to_string(),
                        dir: dir.clone(),
                        vendor,
                    });
                }
            }
        }
    }

    /// Reads the components of a work tree: folder listings two levels deep
    /// and one JSON file, never a walk.
    pub fn build(root: &Path) -> Registry {
        let mut registry = Registry::default();
        if is_file(root, "registration.php") {
            registry.add(root, "registration.php", false);
        }
        let two_deep = |registry: &mut Registry, base: &str| {
            for (vendor, dir) in list(root, base) {
                if !dir {
                    continue;
                }
                for (name, dir) in list(root, &format!("{base}/{vendor}")) {
                    let registration = format!("{base}/{vendor}/{name}/registration.php");
                    if dir && is_file(root, &registration) {
                        registry.add(root, &registration, false);
                    }
                }
            }
        };
        two_deep(&mut registry, "app/code");
        two_deep(&mut registry, "app/design/frontend");
        two_deep(&mut registry, "app/design/adminhtml");
        for registration in installed(root) {
            registry.add(root, &registration, true);
        }
        registry
    }

    pub fn module(&self, name: &str) -> Option<&Module> {
        self.modules.iter().find(|module| module.name == name)
    }

    /// The module a file belongs to: the one whose folder holds it, or, for
    /// a file in a theme, the `Vendor_Module` folder it sits in there.
    pub fn module_of(&self, path: &str) -> Option<&Module> {
        if let Some(theme) = self.theme_of(path) {
            let inner = path.strip_prefix(&theme.dir)?.trim_start_matches('/');
            if let Some(module) = self.module(inner.split('/').next()?) {
                return Some(module);
            }
        }
        self.modules
            .iter()
            .filter(|module| module.dir.is_empty() || path.starts_with(&format!("{}/", module.dir)))
            .max_by_key(|module| module.dir.len())
    }

    pub fn theme_of(&self, path: &str) -> Option<&Theme> {
        self.themes
            .iter()
            .filter(|theme| path.starts_with(&format!("{}/", theme.dir)))
            .max_by_key(|theme| theme.dir.len())
    }

    /// The file a class would be in going by the module it is named after:
    /// `Vendor\Module\Model\Foo` in `<Vendor_Module>/Model/Foo.php`. For an
    /// `app/code` that only Magento's own autoloader knows.
    fn class_path(&self, root: &Path, fqn: &str) -> Option<String> {
        let mut parts = fqn.split('\\');
        let vendor = parts.next()?;
        let module = parts.next()?;
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            return None;
        }
        let module = self.module(&format!("{vendor}_{module}"))?;
        let path = deps::join(&module.dir, &format!("{}.php", rest.join("/")));
        is_file(root, &path).then_some(path)
    }
}

/// The `registration.php` of every Magento package Composer installed.
fn installed(root: &Path) -> Vec<String> {
    let Some(text) = read_capped(root, "vendor/composer/installed.json", MAX_INSTALLED) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    drop(text);
    let packages = json
        .get("packages")
        .and_then(|packages| packages.as_array())
        .or_else(|| json.as_array());
    let mut out = Vec::new();
    for package in packages.into_iter().flatten() {
        let kind = package["type"].as_str().unwrap_or("");
        if kind != "magento2-module" && kind != "magento2-theme" {
            continue;
        }
        let Some(name) = package["name"].as_str() else {
            continue;
        };
        // Composer writes the path relative to `vendor/composer/`. One that
        // climbs out of the work tree, or is absolute, is not followed.
        let dir = match package["install-path"].as_str() {
            Some(path) if path.starts_with('/') || path.contains('\\') || path.contains(':') => continue,
            Some(path) => deps::normal(&deps::join("vendor/composer", path)),
            None => deps::normal(&format!("vendor/{name}")),
        };
        let Some(dir) = dir.filter(|dir| !dir.is_empty()) else {
            continue;
        };
        let mut files: Vec<String> = package["autoload"]["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| file.as_str())
            .filter(|file| file.ends_with("registration.php"))
            .filter_map(|file| deps::normal(&deps::join(&dir, file)))
            .collect();
        if files.is_empty() {
            files.push(deps::join(&dir, "registration.php"));
        }
        out.extend(files);
    }
    out
}

// --- class names in the project's config ------------------------------------------

/// A place in a config file.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub path: Arc<str>,
    pub line: u32,
    pub column: u32,
}

/// Where the project's config names each class, by lowercased name.
type Refs = HashMap<String, Vec<Place>>;

fn ref_key(fqn: &str) -> String {
    fqn.trim_start_matches('\\').to_ascii_lowercase()
}

/// The XML of the project's own modules and themes: what can name one of its
/// classes. Not vendor's.
fn project_config(root: &Path, registry: &Registry) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let xml_in = |folder: &str, out: &mut Vec<String>| {
        for (name, dir) in list(root, folder) {
            if !dir && name.ends_with(".xml") {
                out.push(deps::join(folder, &name));
            }
        }
    };
    for module in registry.modules.iter().filter(|module| !module.vendor) {
        let etc = deps::join(&module.dir, "etc");
        xml_in(&etc, &mut out);
        for (area, dir) in list(root, &etc) {
            if dir {
                xml_in(&deps::join(&etc, &area), &mut out);
            }
        }
        let view = deps::join(&module.dir, "view");
        for (area, dir) in list(root, &view) {
            if dir {
                xml_in(&format!("{view}/{area}/layout"), &mut out);
                xml_in(&format!("{view}/{area}/ui_component"), &mut out);
            }
        }
    }
    for theme in registry.themes.iter().filter(|theme| !theme.vendor) {
        for (folder, dir) in list(root, &theme.dir) {
            if dir && folder.contains('_') {
                xml_in(&format!("{}/{folder}/layout", theme.dir), &mut out);
            }
        }
    }
    if is_file(root, "app/etc/di.xml") {
        out.push("app/etc/di.xml".to_string());
    }
    out.sort();
    out.dedup();
    out
}

/// The pieces of XML between quotes, tags and spaces, with where each starts.
fn pieces(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start: Option<usize> = None;
    let mut chars = text.char_indices().chain(std::iter::once((text.len(), ' ')));
    std::iter::from_fn(move || {
        for (at, c) in chars.by_ref() {
            let cut = matches!(c, '"' | '\'' | '<' | '>' | '=') || c.is_whitespace();
            match (cut, start) {
                (true, Some(from)) => {
                    start = None;
                    return Some((from, &text[from..at]));
                }
                (false, None) => start = Some(at),
                _ => {}
            }
        }
        None
    })
}

/// Which classes the project's config names. A generated name (`FooFactory`,
/// `Foo\Proxy`) counts for the class it is made from too.
fn config_refs(root: &Path, registry: &Registry) -> Refs {
    let mut out: Refs = HashMap::new();
    for path in project_config(root, registry) {
        let Some(text) = read_capped(root, &path, MAX_CONFIG) else {
            continue;
        };
        if !text.contains('\\') {
            continue;
        }
        let path: Arc<str> = path.into();
        // The pieces come in order, so the line is counted on from the last.
        let (mut seen, mut line, mut line_start) = (0, 1u32, 0);
        for (at, piece) in pieces(&text) {
            let Some(class) = class_token(piece) else {
                continue;
            };
            for (i, _) in text[seen..at].match_indices('\n') {
                line += 1;
                line_start = seen + i + 1;
            }
            seen = at;
            let column = (at - line_start) as u32 + 1;
            let place = Place { path: path.clone(), line, column };
            if let Some((source, _)) = generated_source(class) {
                out.entry(ref_key(&source)).or_default().push(place.clone());
            }
            out.entry(ref_key(class)).or_default().push(place);
        }
    }
    out.shrink_to_fit();
    out
}

// --- what a token is --------------------------------------------------------------

/// `Foo\Bar\Baz` as written in config, without a leading `\` or a
/// `::method` after it: `Some` when it is shaped like a namespaced class.
pub fn class_token(value: &str) -> Option<&str> {
    let value = value.trim().trim_start_matches('\\');
    let value = value.split("::").next().unwrap_or(value);
    let shaped = value.contains('\\') && value.split('\\').all(identifier);
    shaped.then_some(value)
}

fn identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The class Magento generates a name from, with what kind of generated
/// class it is: `FooFactory`, `Foo\Proxy` and `Foo\Interceptor` from `Foo`.
pub fn generated_source(fqn: &str) -> Option<(String, &'static str)> {
    let (base, kind) = if let Some(base) = fqn.strip_suffix("\\Proxy") {
        (base, "proxy")
    } else if let Some(base) = fqn.strip_suffix("\\Interceptor") {
        (base, "interceptor")
    } else {
        (fqn.strip_suffix("Factory")?, "factory")
    };
    (!base.is_empty() && !base.ends_with('\\')).then(|| (base.to_string(), kind))
}

fn short(fqn: &str) -> &str {
    fqn.rsplit('\\').next().unwrap_or(fqn)
}

/// The area a file is about, from its path. `None` when the path does not
/// say.
pub fn area_of(path: &str) -> Option<&'static str> {
    if path.contains("/adminhtml/") || path.contains("/Adminhtml/") {
        Some("adminhtml")
    } else if path.contains("/frontend/") {
        Some("frontend")
    } else {
        None
    }
}

/// `Vendor_Module`: two capitalised words.
fn module_name(value: &str) -> bool {
    let word = |part: &str| {
        part.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && part.chars().all(|c| c.is_ascii_alphanumeric())
    };
    value.split_once('_').is_some_and(|(vendor, name)| word(vendor) && word(name))
}

// --- links ---------------------------------------------------------------------------

/// The token under `byte` in XML: what sits between quotes, tags and spaces.
fn token_at(text: &str, byte: usize) -> Option<(&str, usize, usize)> {
    let cut = |c: char| matches!(c, '"' | '\'' | '<' | '>' | '=') || c.is_whitespace();
    let byte = byte.min(text.len());
    if !text.is_char_boundary(byte) {
        return None;
    }
    let from = text[..byte].rfind(cut).map_or(0, |at| at + 1);
    let to = text[byte..].find(cut).map_or(text.len(), |at| byte + at);
    (from < to).then(|| (&text[from..to], from, to))
}

/// The tag the offset `at` is inside: its text from `<` to `>`, and its name.
fn tag_around(text: &str, at: usize) -> Option<(&str, &str)> {
    let open = text[..at].rfind('<')?;
    if text[open..at].contains('>') {
        return None;
    }
    let close = text[at..].find('>').map_or(text.len(), |end| at + end);
    let tag = &text[open..close];
    let name = tag[1..].split(|c: char| c.is_whitespace() || c == '/').next()?;
    Some((tag, name))
}

/// The value of attribute `name` in a tag's text.
fn attr_in<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + name.len()..].trim_start();
        rest = &rest[at + name.len()..];
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let Some(value) = after.strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let value = &value[1..];
        return Some(&value[..value.find(quote)?]);
    }
    None
}

/// The attribute whose value starts at `from`, by its name.
fn attr_before(text: &str, from: usize) -> Option<&str> {
    let before = text[..from].strip_suffix(['"', '\''])?.trim_end();
    let before = before.strip_suffix('=')?.trim_end();
    let start = before
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':' || c == '-'))
        .map_or(0, |at| at + 1);
    Some(&before[start..])
}

/// The attributes next to `method=` that name its class.
const METHOD_OWNERS: &[&str] = &["instance", "class", "service", "model", "type"];

fn xml_links(root: &Path, registry: &Registry, path: &str, text: &str, byte: usize) -> Option<Links> {
    let (value, from, to) = token_at(text, byte)?;
    let attr = attr_before(text, from);
    let tag = tag_around(text, from);
    if attr == Some("handle") && tag.is_some_and(|(_, name)| name == "update") {
        return Some(handle_link(root, registry, value, from, to));
    }
    if attr == Some("method") && identifier(value) {
        let (tag, _) = tag?;
        let owner = METHOD_OWNERS.iter().find_map(|owner| attr_in(tag, owner))?;
        return method_link(root, registry, class_token(owner)?, value, from, to);
    }
    if value.ends_with(".phtml") {
        return template_link(root, registry, path, value, from, to);
    }
    class_link(root, registry, value, from, to)
}

/// Where a class is: Composer's maps, then the module it is named after,
/// then the symbol index.
fn locate_class(root: &Path, registry: &Registry, fqn: &str) -> Option<Target> {
    let (path, line, column) = deps::class_location(root, fqn, None).or_else(|| {
        let path = registry.class_path(root, fqn)?;
        deps::class_location(root, fqn, Some(&path)).or(Some((path, 1, 1)))
    })?;
    Some(target(root, &path, line, column, "class", None))
}

/// A class name in config: the class, else the class a generated name is
/// made from. `Foo\Bar::baz` is that method.
fn class_link(root: &Path, registry: &Registry, value: &str, from: usize, to: usize) -> Option<Links> {
    let written = value.trim_start_matches('\\');
    if let Some((class, method)) = written.split_once("::") {
        if identifier(method) {
            return method_link(root, registry, class_token(class)?, method, from, to);
        }
    }
    let fqn = class_token(written)?;
    let mut links = Links {
        from: from as u32,
        to: to as u32,
        title: fqn.to_string(),
        ..Links::default()
    };
    if let Some(found) = locate_class(root, registry, fqn) {
        links.targets.push(found);
    } else if let Some((found, source, kind)) = generated_source(fqn)
        .and_then(|(source, kind)| Some((locate_class(root, registry, &source)?, source, kind)))
    {
        links.note = Some(format!("{} is generated ({kind}); opened {}", short(fqn), short(&source)));
        links.targets.push(found);
    } else {
        links.note = Some(format!("No class {fqn} in the project or its dependencies"));
    }
    Some(links)
}

fn method_link(
    root: &Path,
    registry: &Registry,
    fqn: &str,
    method: &str,
    from: usize,
    to: usize,
) -> Option<Links> {
    let mut links = Links {
        from: from as u32,
        to: to as u32,
        title: format!("{fqn}::{method}()"),
        ..Links::default()
    };
    let hint = registry.class_path(root, fqn);
    let found = deps::method_location(root, fqn, None, method)
        .or_else(|| deps::method_location(root, fqn, hint.as_deref(), method));
    if let Some((path, line, column)) = found {
        links.targets.push(target(root, &path, line, column, "method", None));
    } else if let Some(found) = locate_class(root, registry, fqn) {
        links.note = Some(format!("{} has no method {method}(); opened the class", short(fqn)));
        links.targets.push(found);
    } else {
        links.note = Some(format!("No class {fqn} in the project or its dependencies"));
    }
    Some(links)
}

/// `Vendor_Module::path.phtml`, or a bare `path.phtml` in the module of the
/// referring file: the module's own template for the area and `base`, then
/// each theme's override.
fn template_link(
    root: &Path,
    registry: &Registry,
    from_path: &str,
    value: &str,
    from: usize,
    to: usize,
) -> Option<Links> {
    let value = value.trim();
    if !value.ends_with(".phtml") || value.contains(char::is_whitespace) {
        return None;
    }
    let (module_name, rest) = match value.split_once("::") {
        Some((module, rest)) if module_name(module) => (module.to_string(), rest),
        Some(_) => return None,
        None => (registry.module_of(from_path)?.name.clone(), value),
    };
    // A file in a theme is of that theme's area, whatever its path says.
    let areas: Vec<&str> = match registry
        .theme_of(from_path)
        .map(|theme| theme.area.as_str())
        .or(area_of(from_path))
    {
        Some(area) => vec![area],
        None => vec!["frontend", "adminhtml"],
    };
    let mut targets: Vec<Target> = Vec::new();
    let mut push = |path: String, label: String| {
        // `..` in what was written is worked out here; one that climbs out
        // of the tree is nothing.
        if let Some(path) = deps::normal(&path) {
            if !targets.iter().any(|known| known.path == path) && is_file(root, &path) {
                targets.push(target(root, &path, 1, 1, "template", Some(label)));
            }
        }
    };
    let module = registry.module(&module_name);
    if let Some(module) = module {
        for area in areas.iter().copied().chain(["base"]) {
            push(
                deps::join(&module.dir, &format!("view/{area}/templates/{rest}")),
                format!("{area} · module"),
            );
        }
    }
    for theme in registry.themes.iter().filter(|theme| areas.contains(&theme.area.as_str())) {
        push(
            deps::join(&theme.dir, &format!("{module_name}/templates/{rest}")),
            format!("{} · {} · override", theme.area, theme.name),
        );
    }
    let mut links = Links {
        from: from as u32,
        to: to as u32,
        title: format!("Template {module_name}::{rest} · {}", targets.len()),
        targets,
        ..Links::default()
    };
    if links.targets.is_empty() {
        links.note = Some(match module {
            None => format!("No module {module_name} is registered"),
            Some(_) => format!("No template {rest} in {module_name} or a theme"),
        });
    }
    Some(links)
}

/// The layout files called `<handle>.xml`, in every module and theme. Asked
/// on the click: a few `stat` calls per module, nothing kept.
fn handle_link(root: &Path, registry: &Registry, handle: &str, from: usize, to: usize) -> Links {
    let file = format!("{handle}.xml");
    let mut targets = Vec::new();
    if identifier(handle) {
        for module in &registry.modules {
            for area in ["frontend", "adminhtml", "base"] {
                let path = deps::join(&module.dir, &format!("view/{area}/layout/{file}"));
                if is_file(root, &path) {
                    targets.push(target(root, &path, 1, 1, "layout", Some(format!("{area} · {}", module.name))));
                }
            }
        }
        for theme in &registry.themes {
            for (folder, dir) in list(root, &theme.dir) {
                let path = format!("{}/{folder}/layout/{file}", theme.dir);
                if dir && module_name(&folder) && is_file(root, &path) {
                    targets.push(target(root, &path, 1, 1, "layout", Some(format!("{} · {}", theme.area, theme.name))));
                }
            }
        }
    }
    Links {
        from: from as u32,
        to: to as u32,
        title: format!("Layout handle {handle} · {}", targets.len()),
        note: targets.is_empty().then(|| format!("No layout file is called {file}")),
        targets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_names_point_at_their_source() {
        assert_eq!(
            generated_source("Magento\\Sales\\Model\\OrderFactory"),
            Some(("Magento\\Sales\\Model\\Order".to_string(), "factory"))
        );
        assert_eq!(generated_source("Foo\\Bar\\Proxy").unwrap().0, "Foo\\Bar");
        assert_eq!(generated_source("Foo\\Factory"), None);
        assert_eq!(generated_source("Foo\\Bar"), None);
    }

    #[test]
    fn tells_class_names_from_other_values() {
        assert_eq!(class_token("\\Foo\\Bar"), Some("Foo\\Bar"));
        assert_eq!(class_token("Foo\\Bar::execute"), Some("Foo\\Bar"));
        assert_eq!(class_token("select"), None);
        assert_eq!(class_token("Foo\\Bar Baz"), None);
        assert!(module_name("BigBridge_Foo") && !module_name("bb_foo"));
    }

    #[test]
    fn reads_a_token_its_attribute_and_its_tag() {
        let text = "<job name=\"x\" instance=\"A\\B\\C\" method=\"run\"/>";
        let at = text.find("run").unwrap() + 1;
        let (value, from, _) = token_at(text, at).unwrap();
        assert_eq!(value, "run");
        assert_eq!(attr_before(text, from), Some("method"));
        let (tag, name) = tag_around(text, from).unwrap();
        assert_eq!(name, "job");
        assert_eq!(attr_in(tag, "instance"), Some("A\\B\\C"));
        assert_eq!(attr_in(tag, "class"), None);
        let text = "<argument xsi:type=\"object\">\n  A\\B\\C\n</argument>";
        let (value, ..) = token_at(text, text.find("B").unwrap()).unwrap();
        assert_eq!(value, "A\\B\\C");
        let found: Vec<&str> = pieces(text).map(|(_, piece)| piece).collect();
        assert!(found.contains(&"A\\B\\C"), "{found:?}");
    }

    #[test]
    fn only_project_config_makes_the_index_stale() {
        for path in [
            "app/code/A/B/etc/di.xml",
            "app/code/A/B/etc/frontend/events.xml",
            "app/code/A/B/view/frontend/layout/default.xml",
            "app/design/frontend/V/t/A_B/layout/default.xml",
        ] {
            assert!(config_xml(path), "{path}");
        }
        for path in ["phpunit.xml", "app/code/A/B/Model/X.php"] {
            assert!(!config_xml(path), "{path}");
        }
    }

    #[test]
    fn reads_what_a_registration_registers() {
        let text = r#"<?php
ComponentRegistrar::register(ComponentRegistrar::MODULE, 'BigBridge_Foo', __DIR__);
\Magento\Framework\Component\ComponentRegistrar::register(
    \Magento\Framework\Component\ComponentRegistrar::THEME,
    "frontend/BigBridge/default",
    __DIR__
);"#;
        assert_eq!(
            registrations(text),
            vec![
                ("MODULE", "BigBridge_Foo".to_string()),
                ("THEME", "frontend/BigBridge/default".to_string())
            ]
        );
    }
}
