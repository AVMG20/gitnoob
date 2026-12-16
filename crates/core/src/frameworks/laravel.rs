//! Laravel, the basics. ⌘-click the string in
//!
//! - `view('users.show')`, `View::make`, `->view(...)`, `@include`, `@extends`,
//!   `@each`, `@component`: the view in `resources/views`;
//! - `<x-alert>` in a Blade file: the component's view and its class in
//!   `app/View/Components`;
//! - `config('app.name')`: `config/app.php`, at the key;
//! - `route('users.show')`: the route that `->name('users.show')` in
//!   `routes/`, or the `Route::resource('users', ...)` it comes from;
//! - `env('APP_KEY')`: its line in `.env` and `.env.example`;
//! - `__('messages.welcome')`, `trans`, `@lang`: the key in each locale's
//!   `lang/` file, or a JSON translation's line.
//!
//! Everything is read on the click and nothing is kept.

use std::path::Path;
use std::sync::Arc;

use super::{is_file, line_col, list, read_capped, string_at, target, FrameworkInfo, Links, Provider, Target};

pub struct Laravel {
    version: Option<String>,
}

/// `artisan` at the root and a `composer.json` that requires Laravel.
pub fn detect(root: &Path) -> Option<Arc<dyn Provider>> {
    if !is_file(root, "artisan") || !super::requires(root, |name| name == "laravel/framework") {
        return None;
    }
    Some(Arc::new(Laravel {
        version: super::lock_version(root, &["laravel/framework"]),
    }))
}

impl Provider for Laravel {
    fn info(&self) -> FrameworkInfo {
        FrameworkInfo {
            id: "laravel",
            name: "Laravel",
            version: self.version.clone(),
            how: "artisan",
        }
    }

    fn links_at(&self, root: &Path, path: &str, text: &str, byte: usize) -> Option<Links> {
        if !path.ends_with(".php") {
            return None;
        }
        if path.ends_with(".blade.php") {
            if let Some(links) = component_link(root, text, byte) {
                return Some(links);
            }
        }
        let (value, from, to) = string_at(text, byte)?;
        let callee = callee(text, from)?;
        let mut links = match callee {
            "view" | "View::make" | "@include" | "@includeIf" | "@extends" | "@each"
            | "@component" | "markdown" => view_link(root, value)?,
            "config" | "Config::get" => config_link(root, value)?,
            "route" | "to_route" | "URL::route" | "Redirect::route" => route_link(root, value),
            "env" => env_link(root, value)?,
            "__" | "trans" | "trans_choice" | "@lang" | "@choice" | "Lang::get" => {
                trans_link(root, value)
            }
            _ => return None,
        };
        links.from = from as u32;
        links.to = to as u32;
        Some(links)
    }
}

/// The function a string is the first argument of: `view` in
/// `view('x')`, `View::make`, `@include`, `route` in `->route('x')`.
fn callee(text: &str, from: usize) -> Option<&str> {
    let before = text[..from.checked_sub(1)?].trim_end().strip_suffix('(')?.trim_end();
    let start = before
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':' || c == '@'))
        .map_or(0, |at| at + 1);
    let name = &before[start..];
    (!name.is_empty()).then_some(name)
}

fn links(title: String, targets: Vec<Target>, missing: impl FnOnce() -> String) -> Links {
    Links {
        note: targets.is_empty().then(missing),
        title: format!("{title} · {}", targets.len()),
        targets,
        ..Links::default()
    }
}

/// A dotted name as a path: `users.show` is `users/show`. `None` for a
/// package's `pkg::name` or anything that is no name.
fn dotted(name: &str) -> Option<String> {
    let ok = !name.is_empty()
        && !name.contains("::")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    ok.then(|| name.replace('.', "/"))
}

/// The files that are there, as targets of `kind`.
fn existing(root: &Path, paths: &[String], kind: &'static str) -> Vec<Target> {
    paths
        .iter()
        .filter_map(|path| crate::deps::normal(path))
        .filter(|path| is_file(root, path))
        .map(|path| target(root, &path, 1, 1, kind, None))
        .collect()
}

fn view_link(root: &Path, name: &str) -> Option<Links> {
    let path = dotted(name)?;
    let targets = existing(
        root,
        &[
            format!("resources/views/{path}.blade.php"),
            format!("resources/views/{path}.php"),
        ],
        "template",
    );
    Some(links(format!("View {name}"), targets, || {
        format!("No view {name} in resources/views")
    }))
}

/// `<x-alert>`, `<x-forms.input>`, `</x-alert>`: its view, and its class
/// when it has one.
fn component_link(root: &Path, text: &str, byte: usize) -> Option<Links> {
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':');
    let byte = byte.min(text.len());
    if !text.is_char_boundary(byte) {
        return None;
    }
    let from = text[..byte].rfind(|c: char| !part(c)).map_or(0, |at| at + 1);
    let to = text[byte..].find(|c: char| !part(c)).map_or(text.len(), |at| byte + at);
    let name = text[from..to].strip_prefix("x-")?;
    if !(text[..from].ends_with('<') || text[..from].ends_with("</"))
        || matches!(name, "slot" | "dynamic-component")
        || name.starts_with("slot:")
    {
        return None;
    }
    let path = dotted(name)?;
    let class: Vec<String> = path.split('/').map(studly).collect();
    let mut targets = existing(
        root,
        &[
            format!("resources/views/components/{path}.blade.php"),
            format!("resources/views/components/{path}/index.blade.php"),
        ],
        "template",
    );
    targets.extend(existing(root, &[format!("app/View/Components/{}.php", class.join("/"))], "class"));
    let mut links = links(format!("Component {name}"), targets, || {
        format!("No component {name} in resources/views/components or app/View/Components")
    });
    links.from = from as u32;
    links.to = to as u32;
    Some(links)
}

/// `input-group` is `InputGroup`.
fn studly(name: &str) -> String {
    name.split(['-', '_'])
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// Where a nested key is in a PHP array file: each key's `'key' =>` after
/// the one before it. The line of the deepest found, else the top.
fn key_place(text: &str, keys: &[&str]) -> (u32, u32) {
    let mut at = 0;
    let mut place = (1, 1);
    for key in keys {
        let found = [format!("'{key}'"), format!("\"{key}\"")]
            .iter()
            .filter_map(|needle| {
                let mut from = at;
                while let Some(hit) = text[from..].find(needle.as_str()) {
                    let hit = from + hit;
                    let after = text[hit + needle.len()..].trim_start();
                    if after.starts_with("=>") {
                        return Some(hit);
                    }
                    from = hit + needle.len();
                }
                None
            })
            .min();
        let Some(hit) = found else { break };
        at = hit + 1;
        place = line_col(text, hit);
    }
    place
}

/// The most of a config, route or language file that is read.
const MAX_FILE: u64 = 2 * 1024 * 1024;

fn config_link(root: &Path, key: &str) -> Option<Links> {
    let mut keys = key.split('.');
    let file = keys.next().filter(|file| dotted(file).is_some())?;
    let keys: Vec<&str> = keys.collect();
    let path = format!("config/{file}.php");
    let targets = read_capped(root, &path, MAX_FILE)
        .map(|text| {
            let (line, column) = key_place(&text, &keys);
            vec![target(root, &path, line, column, "config", None)]
        })
        .unwrap_or_default();
    Some(links(format!("Config {key}"), targets, || format!("No {path}")))
}

/// The PHP files in `routes/` and one folder down.
fn route_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for (name, dir) in list(root, "routes") {
        if dir {
            for (inner, dir) in list(root, &format!("routes/{name}")) {
                if !dir && inner.ends_with(".php") {
                    out.push(format!("routes/{name}/{inner}"));
                }
            }
        } else if name.ends_with(".php") {
            out.push(format!("routes/{name}"));
        }
    }
    out.truncate(200);
    out
}

/// The route `->name('x')` names, by a text search of `routes/`. A name a
/// group's prefix adds to is not worked out; `users.show` from
/// `Route::resource('users', ...)` is.
fn route_link(root: &Path, name: &str) -> Links {
    let files: Vec<(String, String)> = route_files(root)
        .into_iter()
        .filter_map(|path| Some((read_capped(root, &path, MAX_FILE)?, path)))
        .map(|(text, path)| (path, text))
        .collect();
    let find = |needles: &[String], kind: &'static str| -> Vec<Target> {
        let mut out = Vec::new();
        for (path, text) in &files {
            for needle in needles {
                for (at, _) in text.match_indices(needle.as_str()) {
                    let (line, column) = line_col(text, at);
                    out.push(target(root, path, line, column, kind, None));
                }
            }
        }
        out
    };
    let quoted = |prefix: &str, value: &str| {
        vec![format!("{prefix}('{value}'"), format!("{prefix}(\"{value}\"")]
    };
    let mut targets = find(&quoted("name", name), "route");
    if targets.is_empty() {
        if let Some((resource, action)) = name.rsplit_once('.') {
            const ACTIONS: [&str; 7] = ["index", "create", "store", "show", "edit", "update", "destroy"];
            if ACTIONS.contains(&action) {
                let mut needles = quoted("resource", resource);
                needles.extend(quoted("apiResource", resource));
                targets = find(&needles, "route");
            }
        }
    }
    links(format!("Route {name}"), targets, || {
        format!("No route is named {name} in routes/")
    })
}

fn env_link(root: &Path, key: &str) -> Option<Links> {
    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let mut targets = Vec::new();
    for path in [".env", ".env.example"] {
        let Some(text) = read_capped(root, path, MAX_FILE) else {
            continue;
        };
        for (at, line) in text.lines().enumerate() {
            let line = line.trim_start();
            let line = line.strip_prefix("export ").unwrap_or(line);
            if line.strip_prefix(key).is_some_and(|rest| rest.trim_start().starts_with('=')) {
                targets.push(target(root, path, at as u32 + 1, 1, "env", Some(path.to_string())));
            }
        }
    }
    Some(links(format!("Env {key}"), targets, || format!("No {key} in .env or .env.example")))
}

/// The key in each locale: `lang/<locale>/<file>.php` for `file.key`, else a
/// JSON translation's line in `lang/<locale>.json`. `resources/lang` too, for
/// an older app.
fn trans_link(root: &Path, key: &str) -> Links {
    let mut targets = Vec::new();
    let file_key = key
        .split_once('.')
        .filter(|(file, rest)| !rest.is_empty() && dotted(file).is_some() && !key.contains(' '));
    for dir in ["lang", "resources/lang"] {
        for (name, is_dir) in list(root, dir).into_iter().take(100) {
            let (path, keys, needle) = match (file_key, is_dir) {
                (Some((file, rest)), true) => {
                    (format!("{dir}/{name}/{file}.php"), rest.split('.').collect::<Vec<_>>(), None)
                }
                (None, false) if name.ends_with(".json") => {
                    (format!("{dir}/{name}"), Vec::new(), Some(serde_json::to_string(key).unwrap_or_default()))
                }
                _ => continue,
            };
            let Some(text) = read_capped(root, &path, MAX_FILE) else {
                continue;
            };
            let (line, column) = match &needle {
                Some(needle) => match text.find(needle.as_str()) {
                    Some(at) => line_col(&text, at),
                    None => continue,
                },
                None => key_place(&text, &keys),
            };
            let locale = name.trim_end_matches(".json").to_string();
            targets.push(target(root, &path, line, column, "translation", Some(locale)));
        }
    }
    links(format!("Translation {key}"), targets, || format!("No translation {key} in lang/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_function_a_string_is_given_to() {
        let text = "return view('users.show', $data);";
        let from = text.find("users").unwrap();
        assert_eq!(callee(text, from), Some("view"));
        let text = "@include('partials.nav')";
        assert_eq!(callee(text, text.find("partials").unwrap()), Some("@include"));
        let text = "return redirect()->route( 'home');";
        assert_eq!(callee(text, text.find("home").unwrap()), Some("route"));
        let text = "\\Illuminate\\Support\\Facades\\View::make('x')";
        assert_eq!(callee(text, text.find("x'").unwrap()), Some("View::make"));
        let text = "Route::view('/a', 'welcome')";
        assert_eq!(callee(text, text.find("welcome").unwrap()), None);
    }

    #[test]
    fn finds_a_nested_key() {
        let text = "<?php\nreturn [\n    'name' => 'x',\n    'connections' => [\n        'mysql' => [\n            'name' => 1,\n";
        assert_eq!(key_place(text, &["name"]).0, 3);
        assert_eq!(key_place(text, &["connections", "mysql", "name"]).0, 6);
        assert_eq!(key_place(text, &["missing"]), (1, 1));
    }

    #[test]
    fn names_a_component_class() {
        assert_eq!(studly("input-group"), "InputGroup");
        assert_eq!(dotted("forms.input"), Some("forms/input".to_string()));
        assert_eq!(dotted("pkg::view"), None);
    }
}
