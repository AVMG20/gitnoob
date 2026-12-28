//! Scratch files in the window: the list every Files tree shows in its Scratches folder, and what
//! can be done to one (new, rename, delete). The files themselves are the core's (`scratch.rs`).
//!
//! One list for the whole app, since every project shows the same ones. An editor that saved one
//! says so here, and the others that have it open (in another project's tab) read it again.
use crate::project::Project;
use crate::shell_dialogs::{Prompt, confirm, prompt};
use crate::shell_store;
use crate::shell_toasts;
use crate::state;
use crate::views::CenterItem;
use gitnoob_core::scratch as core;
use gpui::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The Scratches folder's row in the Files tree. No file in a repository can have this path, and
/// the scratches in it are `ROOT/<name>`.
pub const ROOT: &str = "\0scratches";

/// The row of one scratch.
pub fn row_path(name: &str) -> String {
    format!("{ROOT}/{name}")
}

/// The scratch a row stands for; `None` for a repository's file and for the folder itself.
pub fn name_of(row: &str) -> Option<&str> {
    row.strip_prefix(ROOT)?.strip_prefix('/')
}

/// The row is the Scratches folder or something in it.
pub fn is_row(path: &str) -> bool {
    path.starts_with(ROOT)
}

/// What a new scratch can be: (label, file ending). The rest is a name typed in full.
pub const KINDS: &[(&str, &str)] = &[
    ("JSON", "json"),
    ("Plain text", "txt"),
    ("Markdown", "md"),
    ("PHP", "php"),
    ("JavaScript", "js"),
    ("TypeScript", "ts"),
    ("SQL", "sql"),
    ("Shell script", "sh"),
    ("HTML", "html"),
    ("CSS", "css"),
    ("XML", "xml"),
    ("YAML", "yaml"),
    ("TOML", "toml"),
    ("Python", "py"),
    ("Rust", "rs"),
    ("Go", "go"),
];

pub struct Scratches {
    /// By name, ignoring case.
    pub files: Arc<Vec<String>>,
    seq: u64,
}

pub struct Saved {
    pub name: String,
}

impl EventEmitter<Saved> for Scratches {}

struct Shared(Entity<Scratches>);
impl Global for Shared {}

pub fn init(cx: &mut App) {
    let list = cx.new(|_| Scratches { files: Arc::new(Vec::new()), seq: 0 });
    cx.set_global(Shared(list));
    reload(cx);
}

pub fn entity(cx: &App) -> Entity<Scratches> {
    cx.global::<Shared>().0.clone()
}

/// Reads the folder again.
pub fn reload(cx: &mut App) {
    let list = entity(cx);
    let seq = list.update(cx, |l, _| {
        l.seq += 1;
        l.seq
    });
    let task = state::call(cx, core::list);
    cx.spawn(async move |cx| {
        let Ok(files) = task.await else { return };
        list.update(cx, |l, cx| {
            if l.seq == seq && *l.files != files {
                l.files = Arc::new(files);
                cx.notify();
            }
        });
    })
    .detach();
}

/// An editor wrote `name`.
pub fn saved(name: String, cx: &mut App) {
    entity(cx).update(cx, |_, cx| cx.emit(Saved { name }));
}

/// The file on disk, for copying its path and showing it in the Finder.
pub fn full_path(name: &str, cx: &App) -> PathBuf {
    core::folder(&state::core(cx)).join(name)
}

/// Makes a scratch called `name` (numbered when that is taken) and opens it in `project`.
pub fn create(project: Entity<Project>, name: String, cx: &mut App) {
    let task = state::call(cx, move |s| core::create(s, &name));
    cx.spawn(async move |cx| {
        let made = task.await;
        cx.update(|cx| match made {
            Ok(name) => {
                shell_store::update(cx, |s| {
                    s.scratches_open = true;
                    if let Some((_, ext)) = name.rsplit_once('.') {
                        s.scratch_ext = ext.to_string();
                    }
                });
                reload(cx);
                project.update(cx, |p, cx| p.open(CenterItem::Scratch { name, keep: true }, cx));
            }
            Err(e) => shell_toasts::error(cx, "Could not make a scratch file", e),
        });
    })
    .detach();
}

pub fn rename_dialog(name: String, window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    prompt(window, cx, Prompt::new(format!("Rename {name}")).label("New name").hint("The ending decides the colours: notes.md, query.sql").initial(name.clone()).ok("Rename"), move |to, _, cx| {
        let from = name.clone();
        change(handle, cx, "Could not rename the scratch file", move |s| {
            let now = core::rename(s, &from, &to)?;
            Ok(vec![(from, Some(now))])
        });
    });
}

pub fn delete_dialog(names: Vec<String>, window: &mut Window, cx: &mut App) {
    if names.is_empty() {
        return;
    }
    let handle = window.window_handle();
    let what = if names.len() == 1 { names[0].clone() } else { format!("{} scratch files", names.len()) };
    confirm(window, cx, format!("Delete {what}?"), "It goes to the Trash, so you can still get it back from there. Scratch files are shared, so it is gone from every project.", "Move to Trash", true, move |_, cx| {
        let names = names.clone();
        change(handle, cx, "Could not delete it", move |s| {
            core::delete(s, &names, true)?;
            Ok(names.into_iter().map(|n| (n, None)).collect())
        });
    });
}

type Moves = Vec<(String, Option<String>)>;

/// Renames or deletes, once every open editor has written its edits, and then moves or closes the
/// tabs of those files in every project.
fn change(window: AnyWindowHandle, cx: &mut App, failed: &'static str, f: impl FnOnce(&gitnoob_core::state::AppState) -> Result<Moves, String> + Send + 'static) {
    let centers = move |cx: &App| -> Vec<Entity<crate::center::Center>> { crate::app::shell(cx).map(|a| a.read(cx).tabs.iter().map(|t| t.center.clone()).collect()).unwrap_or_default() };
    for c in centers(cx) {
        c.update(cx, |c, cx| c.flush_all(cx));
    }
    cx.spawn(async move |cx| {
        for _ in 0..60 {
            if !cx.update(|cx| centers(cx).iter().any(|c| c.read(cx).saving(cx))) {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(50)).await;
        }
        let done = cx.update(|cx| state::call(cx, f)).await;
        window
            .update(cx, |_, window, cx| {
                match done {
                    Ok(moves) => {
                        let front = crate::app::shell(cx).and_then(|a| {
                            let a = a.read(cx);
                            a.active.and_then(|ix| a.tabs.get(ix)).map(|t| t.center.clone())
                        });
                        for c in centers(cx) {
                            // A tab closing behind the scenes does not take the keys with it.
                            let front = front.as_ref() == Some(&c);
                            let focused = window.focused(cx).filter(|_| !front);
                            c.update(cx, |c, cx| c.follow_scratches(&moves, front, window, cx));
                            if let Some(f) = focused {
                                window.focus(&f, cx);
                            }
                        }
                    }
                    Err(e) => shell_toasts::error(cx, failed, e),
                }
                reload(cx);
            })
            .ok();
    })
    .detach();
}

/// What the "New scratch file" picker offers for what was typed: (label, file name, matched
/// letters). A kind by its name or ending, the one used last first; a name with a dot in it, or
/// one no kind answers to, is taken as the file's own.
pub fn offers(query: &str, last: &str) -> Vec<(String, String, Vec<usize>)> {
    let q = query.trim();
    let mut kinds: Vec<(i64, String, String, Vec<usize>)> = KINDS
        .iter()
        .enumerate()
        .filter_map(|(i, (label, ext))| {
            let file = format!("scratch.{ext}");
            if q.is_empty() {
                let first = if *ext == last { 1000 } else { 0 };
                return Some((first - i as i64, label.to_string(), file, Vec::new()));
            }
            if q.eq_ignore_ascii_case(ext) {
                return Some((10_000, label.to_string(), file, Vec::new()));
            }
            crate::shell_fuzzy::score(q, label).map(|(score, at)| (score, label.to_string(), file, at))
        })
        .collect();
    kinds.sort_by_key(|k| std::cmp::Reverse(k.0));
    let mut out: Vec<_> = kinds.into_iter().map(|(_, label, file, at)| (label, file, at)).collect();
    if !q.is_empty() && (q.contains('.') || out.is_empty()) {
        out.insert(0, (format!("Create {q}"), q.to_string(), Vec::new()));
    }
    out
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's own `test`.
    use super::{KINDS, ROOT, is_row, name_of, offers, row_path};

    #[test]
    fn rows_and_names() {
        assert_eq!(name_of(&row_path("a.json")), Some("a.json"));
        assert_eq!(name_of(ROOT), None);
        assert_eq!(name_of("scratches/a.json"), None);
        assert!(is_row(ROOT) && !is_row("src/scratch.rs"));
    }

    #[test]
    fn the_kind_used_last_comes_first() {
        assert_eq!(offers("", "")[0].1, "scratch.json");
        assert_eq!(offers("", "sql")[0].1, "scratch.sql");
        assert_eq!(offers("", "sql").len(), KINDS.len());
    }

    #[test]
    fn a_kind_by_ending_or_name_and_a_name_of_its_own() {
        assert_eq!(offers("md", "")[0].1, "scratch.md");
        assert_eq!(offers("json", "")[0].1, "scratch.json");
        assert_eq!(offers("type", "")[0].1, "scratch.ts");
        assert_eq!(offers("orders.json", "")[0].1, "orders.json");
        assert_eq!(offers("zzz", "")[0].1, "zzz");
    }
}
