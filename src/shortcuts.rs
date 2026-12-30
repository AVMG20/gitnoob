//! Every keyboard shortcut (README list / `useShortcuts.ts`), rebindable from Settings.
//! OWNER: shell agent.
//!
//! Keys are kept in the Vue app's notation (`mod+shift+p`, `mod+alt+ArrowRight`) so the saved
//! overrides in `config.global.shortcuts` keep working; `to_gpui` turns them into GPUI
//! keystrokes (`cmd-shift-p`).
use crate::actions::*;
use crate::editor::{DeleteLine, DuplicateLine, MoveLineDown, MoveLineUp, SelectAllOccurrences, SelectNextOccurrence, ToggleComment, UnselectOccurrence};
use gpui::{Action, App, KeyBinding, NoAction, Unbind};

pub struct Shortcut {
    pub id: &'static str,
    /// Default keys, Vue notation. Empty = none by default.
    pub keys: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    /// The action it runs; `None` for gestures (click, drag) and keys a view handles itself.
    pub action: Option<fn() -> Box<dyn Action>>,
    pub context: Option<&'static str>,
}

macro_rules! sc {
    ($id:expr, $keys:expr, $label:expr, $group:expr) => {
        Shortcut { id: $id, keys: $keys, label: $label, group: $group, action: None, context: None }
    };
    ($id:expr, $keys:expr, $label:expr, $group:expr, $action:expr) => {
        Shortcut { id: $id, keys: $keys, label: $label, group: $group, action: Some(|| Box::new($action)), context: None }
    };
    ($id:expr, $keys:expr, $label:expr, $group:expr, $action:expr, $context:expr) => {
        Shortcut { id: $id, keys: $keys, label: $label, group: $group, action: Some(|| Box::new($action)), context: Some($context) }
    };
}

const REPO: &str = "Repository";
const BRANCH: &str = "Branches and commits";
const GRAPH: &str = "The commit list";
const DIFF: &str = "Changes and diffs";
const FILES: &str = "Files and editing";
const WINDOW: &str = "Projects and windows";
const EDITOR: &str = "In the editor";
/// The key context of the editor's text. As deep as gpui-component's own, so these win from its keys.
const TEXT: &str = "FileEditor > Input";
const MAC: bool = cfg!(target_os = "macos");

pub const SHORTCUTS: &[Shortcut] = &[
    sc!("repo.fetch", "mod+alt+f", "Fetch every remote", REPO, Fetch),
    sc!("repo.pull", "mod+shift+l", "Pull, stashing open work first", REPO, Pull),
    sc!("repo.push", "mod+shift+p", "Push the current branch", REPO, Push),
    sc!("repo.refresh", "mod+r", "Re-read the repository", REPO, Refresh),
    sc!("repo.settings", "mod+,", "Open settings", REPO, OpenSettings),
    sc!("repo.log", "mod+shift+y", "Show the git commands the app ran", REPO, ToggleActivityLog),
    sc!("branch.create", "mod+b", "New branch", BRANCH, NewBranch),
    sc!("branch.start", "mod+shift+b", "Start work: fetch, then branch from main", BRANCH, StartWork),
    sc!("branch.update", "mod+shift+o", "Update this branch from main", BRANCH, UpdateFromTrunk),
    sc!("stash.push", "mod+shift+s", "Stash everything", BRANCH, StashAll),
    sc!("history.undo", "", "Undo the last operation", BRANCH, GitUndo),
    sc!("history.redo", "", "Redo", BRANCH, GitRedo),
    sc!("commit.write", "mod+enter", "Commit what is staged", BRANCH),
    sc!("commit.push", "mod+shift+enter", "Commit what is staged, then push", BRANCH, CommitAndPush),
    sc!("commit.focus", "mod+shift+m", "Put the caret in the commit message", BRANCH, FocusCommitMessage),
    sc!("commit.amend", "mod+shift+e", "Amend the previous commit, or stop amending", BRANCH, ToggleAmend),
    sc!("commit.generate", "mod+shift+k", "Write the commit message with the model", BRANCH, GenerateCommitMessage),
    sc!("graph.search", "mod+f", "Search by message, author or hash", GRAPH),
    sc!("graph.move", "up/down", "Move one commit", GRAPH),
    sc!("graph.extend", "shift+click", "Mark a run of commits", GRAPH),
    sc!("graph.checkout", "double-click", "Check out the branch on a chip", GRAPH),
    sc!("graph.solo", "alt+click", "Solo a branch in the graph, or stop", GRAPH),
    sc!("work.toggle", "mod+s", "Stage the open file, or unstage it", DIFF),
    sc!("work.stageall", "mod+shift+a", "Stage every change", DIFF, StageAll),
    sc!("work.unstageall", "mod+shift+u", "Unstage everything", DIFF, UnstageAll),
    sc!("work.discard", "mod+backspace", "Discard the open file's unstaged changes", DIFF),
    sc!("work.move", "up/down", "Open the changed file before or after this one (in File mode, not while the caret is in the code)", DIFF),
    sc!("work.next", "mod+alt+ArrowDown", "Open the next changed file", DIFF, NextChangedFile),
    sc!("work.previous", "mod+alt+ArrowUp", "Open the previous changed file", DIFF, PrevChangedFile),
    sc!("diff.mode", "Tab", "Whole file, or only the lines that changed", DIFF),
    sc!("filter.clear", "Escape", "Clear the branch filter", DIFF),
    sc!("search.text", "mod+shift+f", "Search inside files", FILES, SearchText),
    sc!("search.files", "mod+shift+n", "Find a file by name", FILES, SearchFiles),
    sc!("search.symbols", "mod+alt+o", "Find a class, function or method", FILES, SearchSymbols),
    sc!("files.recent", "mod+e", "Recent files", FILES, RecentFiles),
    sc!("files.reveal", "mod+alt+l", "Show the open file in the Files tree", FILES, RevealActiveFile),
    sc!("scratch.new", "mod+n", "New scratch file", FILES, NewScratch),
    sc!("file.line", "mod+g", "Go to line", FILES),
    sc!("file.jump", "mod+j", "Go to definition, or list the usages", FILES),
    sc!("file.mode", "mod+shift+d", "Switch an open file between Diff and File", FILES),
    sc!("nav.back", "mod+[", "Go back to where you were", FILES, GoBack),
    sc!("nav.forward", "mod+]", "Go forward again", FILES, GoForward),
    sc!("graph.show", "Escape", "Back to the graph", FILES),
    sc!("project.open", "mod+o", "Open a repository", WINDOW, OpenRepository),
    sc!("project.switch", "mod+p", "Go to a repository", WINDOW, SwitchProject),
    sc!("app.find", "mod+k", "Find a setting, repository or action", WINDOW, QuickFind),
    sc!("project.close", "mod+w", "Close the file tab, or the project on the graph", WINDOW, CloseProjectOrTab),
    sc!("project.next", "mod+alt+ArrowRight", "Next project tab", WINDOW, NextProject),
    sc!("project.previous", "mod+alt+ArrowLeft", "Previous project tab", WINDOW, PrevProject),
    sc!("project.nth", "mod+1…9", "Jump to a project tab by position", WINDOW),
    sc!("sidebar.toggle", "mod+\\", "Show or hide the sidebar", WINDOW, ToggleSidebar),
    sc!("sidebar.branches", "mod+1", "Branches in the sidebar", WINDOW),
    sc!("sidebar.files", "mod+shift+1", "Files in the sidebar", WINDOW, ShowFiles),
    sc!("panel.toggle", "mod+alt+\\", "Show or hide the changes panel", WINDOW, ToggleRightPanel),
    sc!("dialog.close", "Escape", "Close the dialog on top", WINDOW),
    sc!("zoom.in", "mod+=", "Make everything larger", WINDOW, ZoomIn),
    sc!("zoom.out", "mod+-", "Make everything smaller", WINDOW, ZoomOut),
    sc!("zoom.reset", "mod+0", "Back to the standard size", WINDOW, ZoomReset),
    sc!("help.shortcuts", "mod+/", "Keyboard shortcuts", WINDOW, OpenShortcuts),
    // Last, so that in the editor these win from the same keys above (⌘/).
    sc!("editor.duplicate", "mod+d", "Duplicate the line, or the selection", EDITOR, DuplicateLine, TEXT),
    sc!("editor.deleteLine", if MAC { "mod+backspace" } else { "mod+shift+k" }, "Delete the line", EDITOR, DeleteLine, TEXT),
    sc!("editor.lineUp", "alt+shift+ArrowUp", "Move the line up", EDITOR, MoveLineUp, TEXT),
    sc!("editor.lineDown", "alt+shift+ArrowDown", "Move the line down", EDITOR, MoveLineDown, TEXT),
    sc!("editor.comment", "mod+/", "Comment or uncomment the line", EDITOR, ToggleComment, TEXT),
    sc!("editor.selectNext", "alt+j", "Select the next occurrence too, or the word at the caret", EDITOR, SelectNextOccurrence, TEXT),
    sc!("editor.unselectNext", "alt+shift+j", "Let go of the occurrence selected last", EDITOR, UnselectOccurrence, TEXT),
    sc!("editor.selectAll", if MAC { "ctrl+mod+g" } else { "ctrl+alt+shift+j" }, "Select every occurrence", EDITOR, SelectAllOccurrences, TEXT),
    sc!("editor.addCaret", "alt+click", "Add a caret, or take one away", EDITOR),
];

/// Ids whose keys cannot be moved (gestures, ranges, keys owned by a view).
pub fn rebindable(s: &Shortcut) -> bool {
    s.action.is_some() && !s.keys.contains("click") && !s.keys.contains('…')
}

/// The keys in force for `id` (override, else default), Vue notation.
pub fn keys_for(id: &str, cx: &App) -> String {
    let overrides = &crate::state::config(cx).global.shortcuts;
    overrides
        .get(id)
        .filter(|k| !k.is_empty())
        .cloned()
        .or_else(|| SHORTCUTS.iter().find(|s| s.id == id).map(|s| s.keys.to_string()))
        .unwrap_or_default()
}

/// `mod+shift+ArrowUp` -> `cmd-shift-up`. `None` for gestures and empty keys.
pub fn to_gpui(keys: &str) -> Option<String> {
    if keys.is_empty() || keys.contains("click") || keys.contains('…') || keys.contains('/') && keys.len() > 1 && !keys.ends_with("+/") && keys != "mod+/" {
        return None;
    }
    let parts: Vec<String> = keys
        .split('+')
        .filter(|p| !p.is_empty())
        .map(|p| match p {
            "mod" => if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }.to_string(),
            "ctrl" => "ctrl".into(),
            "alt" => "alt".into(),
            "shift" => "shift".into(),
            "ArrowUp" => "up".into(),
            "ArrowDown" => "down".into(),
            "ArrowLeft" => "left".into(),
            "ArrowRight" => "right".into(),
            "Escape" => "escape".into(),
            "Tab" => "tab".into(),
            "Enter" | "enter" => "enter".into(),
            "Backspace" | "backspace" => "backspace".into(),
            "Delete" => "delete".into(),
            "Home" => "home".into(),
            "End" => "end".into(),
            "PageUp" => "pageup".into(),
            "PageDown" => "pagedown".into(),
            other => other.to_lowercase(),
        })
        .collect();
    // `mod++` is written as `mod+=` by the Vue app; a trailing "+" splits to nothing.
    (!parts.is_empty()).then(|| parts.join("-"))
}

/// Human label: `mod+shift+p` -> `⇧⌘P`.
pub fn label(keys: &str) -> String {
    if keys.is_empty() {
        return String::new();
    }
    if keys.contains("click") || keys.contains('/') && !keys.ends_with("+/") && keys != "mod+/" {
        return keys.replace("mod", "⌘").replace("alt", "⌥").replace("shift", "⇧").replace('+', "");
    }
    let mut mods = String::new();
    let mut key = String::new();
    for p in keys.split('+').filter(|p| !p.is_empty()) {
        match p {
            "ctrl" => mods.push('⌃'),
            "alt" => mods.push('⌥'),
            "shift" => mods.push('⇧'),
            "mod" => mods.push(if cfg!(target_os = "macos") { '⌘' } else { '⌃' }),
            "ArrowUp" | "up" => key.push('↑'),
            "ArrowDown" | "down" => key.push('↓'),
            "ArrowLeft" | "left" => key.push('←'),
            "ArrowRight" | "right" => key.push('→'),
            "enter" | "Enter" => key.push('↵'),
            "backspace" | "Backspace" => key.push('⌫'),
            "Escape" => key.push_str("Esc"),
            "Tab" => key.push('⇥'),
            other => key.push_str(&other.to_uppercase()),
        }
    }
    // macOS order: ⌃⌥⇧⌘
    let order = ['⌃', '⌥', '⇧', '⌘'];
    let mut sorted: Vec<char> = mods.chars().collect();
    sorted.sort_by_key(|c| order.iter().position(|o| o == c).unwrap_or(9));
    format!("{}{}", sorted.into_iter().collect::<String>(), key)
}

/// Label of the keys in force for `id`.
pub fn hint(id: &str, cx: &App) -> String {
    label(&keys_for(id, cx))
}

fn load(keys: &str, action: Box<dyn Action>, context: Option<&str>, cx: &App) -> Option<KeyBinding> {
    let predicate = context.and_then(|c| gpui::KeyBindingContextPredicate::parse(c).ok()).map(std::rc::Rc::new);
    KeyBinding::load(keys, action, predicate, false, None, cx).ok()
}

/// Binds every shortcut with the user's overrides, plus the fixed bindings.
pub fn bind(cx: &mut App) {
    let mut bindings = Vec::new();
    for s in SHORTCUTS {
        let Some(action) = s.action else { continue };
        let keys = keys_for(s.id, cx);
        if let Some(k) = to_gpui(&keys) {
            bindings.push(load(&k, action(), s.context, cx));
        }
    }
    let mut bindings: Vec<KeyBinding> = bindings.into_iter().flatten().collect();
    let cmd = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
    let fixed: Vec<(String, Box<dyn Action>, Option<&str>)> = vec![
        (format!("{cmd}-q"), Box::new(Quit), None),
        ("cmd-h".into(), Box::new(HideApp), None),
        ("alt-cmd-h".into(), Box::new(HideOtherApps), None),
        ("cmd-m".into(), Box::new(Minimize), None),
        (format!("{cmd}-+"), Box::new(ZoomIn), None),
        ("ctrl-tab".into(), Box::new(NextProject), None),
        // Tab from the panels (the changes list, a commit's files): the open file's Diff / File.
        ("tab".into(), Box::new(SwitchFileMode), Some("GitnoobApp")),
        (format!("{cmd}-1"), Box::new(Project1), None),
        (format!("{cmd}-2"), Box::new(Project2), None),
        (format!("{cmd}-3"), Box::new(Project3), None),
        (format!("{cmd}-4"), Box::new(Project4), None),
        (format!("{cmd}-5"), Box::new(Project5), None),
        (format!("{cmd}-6"), Box::new(Project6), None),
        (format!("{cmd}-7"), Box::new(Project7), None),
        (format!("{cmd}-8"), Box::new(Project8), None),
        (format!("{cmd}-9"), Box::new(Project9), None),
        ("up".into(), Box::new(SelectPrev), Some("Sidebar")),
        ("down".into(), Box::new(SelectNext), Some("Sidebar")),
        ("enter".into(), Box::new(OpenSelected), Some("Sidebar")),
        ("left".into(), Box::new(CollapseSelected), Some("Sidebar")),
        ("right".into(), Box::new(ExpandSelected), Some("Sidebar")),
        (format!("{cmd}-f"), Box::new(FilterSidebar), Some("Sidebar")),
        ("up".into(), Box::new(SelectPrev), Some("FileTree")),
        ("down".into(), Box::new(SelectNext), Some("FileTree")),
        ("enter".into(), Box::new(OpenSelected), Some("FileTree")),
        ("left".into(), Box::new(CollapseSelected), Some("FileTree")),
        ("right".into(), Box::new(ExpandSelected), Some("FileTree")),
        (format!("{cmd}-f"), Box::new(FilterSidebar), Some("FileTree")),
        ("f2".into(), Box::new(RenameSelected), Some("FileTree")),
        (format!("{cmd}-backspace"), Box::new(TrashSelected), Some("FileTree")),
    ];
    for (k, a, ctx) in fixed {
        if let Some(b) = load(&k, a, ctx, cx) {
            bindings.push(b);
        }
    }
    cx.bind_keys(bindings);
}

/// After the user moved a shortcut: disables the old keys and binds the new ones.
pub fn rebind(id: &str, old: &str, new: &str, cx: &mut App) {
    let Some(s) = SHORTCUTS.iter().find(|s| s.id == id) else { return };
    let Some(action) = s.action else { return };
    let mut bindings = Vec::new();
    if let Some(k) = to_gpui(old)
        // In the editor only this action lets go of the key: what the text does with it by itself
        // comes back.
        && let Some(b) = load(&k, if s.context.is_some() { Box::new(Unbind(action().name().into())) } else { Box::new(NoAction) }, s.context, cx)
    {
        bindings.push(b);
    }
    if let Some(k) = to_gpui(new)
        && let Some(b) = load(&k, action(), s.context, cx)
    {
        bindings.push(b);
    }
    cx.bind_keys(bindings);
}

/// Vue-notation keys from a GPUI keystroke (for the recorder in Settings).
pub fn from_keystroke(k: &gpui::Keystroke) -> Option<String> {
    let key = k.key.as_str();
    if matches!(key, "shift" | "control" | "alt" | "platform" | "function" | "cmd" | "ctrl") {
        return None;
    }
    let mut parts = Vec::new();
    if k.modifiers.platform {
        parts.push("mod".to_string());
    }
    if k.modifiers.control {
        parts.push("ctrl".into());
    }
    if k.modifiers.alt {
        parts.push("alt".into());
    }
    if k.modifiers.shift {
        parts.push("shift".into());
    }
    let key = match key {
        "up" => "ArrowUp".to_string(),
        "down" => "ArrowDown".into(),
        "left" => "ArrowLeft".into(),
        "right" => "ArrowRight".into(),
        "escape" => "Escape".into(),
        "tab" => "Tab".into(),
        other => other.to_string(),
    };
    parts.push(key);
    Some(parts.join("+"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn converts() {
        assert_eq!(to_gpui("mod+shift+p").as_deref(), Some(if cfg!(target_os = "macos") { "cmd-shift-p" } else { "ctrl-shift-p" }));
        assert_eq!(to_gpui("mod+alt+ArrowRight").unwrap().ends_with("alt-right"), true);
        assert_eq!(to_gpui("alt+click"), None);
        assert_eq!(to_gpui("mod+/").unwrap().ends_with("-/"), true);
        // The key PhpStorm has scratch files on, on a PC keyboard.
        assert_eq!(to_gpui("mod+alt+shift+insert").unwrap().ends_with("alt-shift-insert"), true);
    }
}
