//! App-level actions, key bindings and the macOS menu bar. OWNER: shell agent.
//!
//! Every shortcut of the Vue app has an id (`shortcuts::SHORTCUTS`); the keys can be moved in
//! Settings › Shortcuts and are saved in `config.global.shortcuts` (same format as before:
//! `mod+shift+p`). Actions handled by the work agent's views (commit box, diff, editor) are
//! declared here too so the menu bar can reach them; they are dispatched to the
//! focused view and do nothing when no view handles them.
use gpui::{App, Menu, MenuItem, OsAction, SystemMenuType, actions};
use gpui_component::input;

actions!(
    gitnoob,
    [
        Quit,
        HideApp,
        HideOtherApps,
        ShowAllApps,
        Minimize,
        Zoom,
        // repository
        Fetch,
        Pull,
        Push,
        Refresh,
        OpenSettings,
        // branches and commits
        NewBranch,
        StartWork,
        UpdateFromTrunk,
        StashAll,
        GitUndo,
        GitRedo,
        NewTag,
        TidyBranches,
        // projects and windows
        OpenRepository,
        CloneRepository,
        InitRepository,
        SwitchProject,
        QuickFind,
        CloseProjectOrTab,
        CloseProject,
        NextProject,
        PrevProject,
        Project1,
        Project2,
        Project3,
        Project4,
        Project5,
        Project6,
        Project7,
        Project8,
        Project9,
        ShowHome,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        CheckoutBranch,
        PullRebase,
        PullMerge,
        ForcePush,
        StashWithMessage,
        ResetBranch,
        InteractiveRebase,
        AbortOperation,
        AddRemote,
        AddSubmodule,
        AddWorktree,
        RecoverStashes,
        ShowReflog,
        ThemeDark,
        ThemeLight,
        ThemeSystem,
        OpenShortcuts,
        ToggleSidebar,
        ToggleRightPanel,
        ShowBranches,
        ShowFiles,
        ToggleActivityLog,
        RunGitCommand,
        CheckForUpdates,
        // files and search
        SearchText,
        SearchFiles,
        SearchSymbols,
        RecentFiles,
        RevealActiveFile,
        NewScratch,
        // work agent's views (dispatched to the focused view)
        CommitAndPush,
        FocusCommitMessage,
        ToggleAmend,
        GenerateCommitMessage,
        StageAll,
        UnstageAll,
        NextChangedFile,
        PrevChangedFile,
        // Tab outside the editor and inputs: the open file between Diff and File
        SwitchFileMode,
        GoBack,
        GoForward,
        ShowGraph,
        // sidebar / files tree (key context "Sidebar" / "FileTree")
        SelectPrev,
        SelectNext,
        OpenSelected,
        CollapseSelected,
        ExpandSelected,
        FilterSidebar,
        RenameSelected,
        TrashSelected,
    ]
);

pub fn init(cx: &mut App) {
    crate::shortcuts::bind(cx);

    cx.on_action(|_: &Quit, cx| crate::app::request_quit(cx));
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOtherApps, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAllApps, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| {
        cx.defer(|cx| {
            if let Some(window) = cx.active_window() {
                window.update(cx, |_, window, _| window.minimize_window()).ok();
            }
        })
    });
    cx.on_action(|_: &Zoom, cx| {
        cx.defer(|cx| {
            if let Some(window) = cx.active_window() {
                window.update(cx, |_, window, _| window.zoom_window()).ok();
            }
        })
    });
    cx.on_action(|_: &ZoomIn, cx| set_zoom(cx, |z| z + 0.1));
    cx.on_action(|_: &ZoomOut, cx| set_zoom(cx, |z| z - 0.1));
    cx.on_action(|_: &ZoomReset, cx| set_zoom(cx, |_| 1.0));

    set_menus(cx);
}

pub fn set_zoom(cx: &mut App, f: impl FnOnce(f32) -> f32) {
    let z = crate::state::config(cx).global.ui_zoom;
    let next = ((f(z) * 10.).round() / 10.).clamp(0.7, 1.6);
    if (next - z).abs() > f32::EPSILON {
        let _ = crate::state::update_config(cx, |c| c.global.ui_zoom = next);
    }
}

fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("gitnoob").items([
            MenuItem::action("About gitnoob", CheckForUpdates),
            MenuItem::action("Check for Updates…", CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide gitnoob", HideApp),
            MenuItem::action("Hide Others", HideOtherApps),
            MenuItem::action("Show All", ShowAllApps),
            MenuItem::separator(),
            MenuItem::action("Quit gitnoob", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open Repository…", OpenRepository),
            MenuItem::action("Clone Repository…", CloneRepository),
            MenuItem::action("New Repository…", InitRepository),
            MenuItem::separator(),
            MenuItem::action("Go to Repository…", SwitchProject),
            MenuItem::action("Find…", QuickFind),
            MenuItem::action("Home", ShowHome),
            MenuItem::separator(),
            MenuItem::action("Search in Files…", SearchText),
            MenuItem::action("Find File…", SearchFiles),
            MenuItem::action("Find Symbol…", SearchSymbols),
            MenuItem::action("Recent Files…", RecentFiles),
            MenuItem::separator(),
            MenuItem::action("New Scratch File…", NewScratch),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseProjectOrTab),
            MenuItem::action("Close Project", CloseProject),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Branches", ShowBranches),
            MenuItem::action("Files", ShowFiles),
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::action("Toggle Changes Panel", ToggleRightPanel),
            MenuItem::action("Git Activity", ToggleActivityLog),
            MenuItem::separator(),
            MenuItem::action("Zoom In", ZoomIn),
            MenuItem::action("Zoom Out", ZoomOut),
            MenuItem::action("Actual Size", ZoomReset),
            MenuItem::submenu(Menu::new("Theme").items([
                MenuItem::action("Dark", ThemeDark),
                MenuItem::action("Light", ThemeLight),
                MenuItem::action("Match System", ThemeSystem),
            ])),
            MenuItem::separator(),
            MenuItem::action("Next Project", NextProject),
            MenuItem::action("Previous Project", PrevProject),
            MenuItem::separator(),
            MenuItem::action("Keyboard Shortcuts", OpenShortcuts),
        ]),
        Menu::new("Go").items([
            MenuItem::action("Back", GoBack),
            MenuItem::action("Forward", GoForward),
            MenuItem::separator(),
            MenuItem::action("Next Changed File", NextChangedFile),
            MenuItem::action("Previous Changed File", PrevChangedFile),
        ]),
        Menu::new("Repository").items([
            MenuItem::action("Fetch", Fetch),
            MenuItem::action("Pull", Pull),
            MenuItem::action("Pull with Rebase", PullRebase),
            MenuItem::action("Pull with Merge", PullMerge),
            MenuItem::action("Push", Push),
            MenuItem::action("Force Push…", ForcePush),
            MenuItem::action("Refresh", Refresh),
            MenuItem::separator(),
            MenuItem::action("Check Out Branch…", CheckoutBranch),
            MenuItem::action("New Branch…", NewBranch),
            MenuItem::action("Start Work…", StartWork),
            MenuItem::action("Update from Main Branch", UpdateFromTrunk),
            MenuItem::action("New Tag…", NewTag),
            MenuItem::action("Tidy Branches…", TidyBranches),
            MenuItem::action("Stash Everything", StashAll),
            MenuItem::action("Stash with a Message…", StashWithMessage),
            MenuItem::action("Recover Dropped Stashes…", RecoverStashes),
            MenuItem::separator(),
            MenuItem::action("Interactive Rebase onto Main…", InteractiveRebase),
            MenuItem::action("Reset Current Branch…", ResetBranch),
            MenuItem::action("Abort Merge or Rebase", AbortOperation),
            MenuItem::action("Earlier Moments (Reflog)…", ShowReflog),
            MenuItem::separator(),
            MenuItem::action("Add Remote…", AddRemote),
            MenuItem::action("Add Submodule…", AddSubmodule),
            MenuItem::action("New Worktree…", AddWorktree),
            MenuItem::separator(),
            MenuItem::action("Undo Git Operation", GitUndo),
            MenuItem::action("Redo Git Operation", GitRedo),
            MenuItem::separator(),
            MenuItem::action("Run Git Command…", RunGitCommand),
        ]),
        Menu::new("Commit").items([
            MenuItem::action("Write Commit Message", FocusCommitMessage),
            MenuItem::action("Commit and Push", CommitAndPush),
            MenuItem::action("Amend Previous Commit", ToggleAmend),
            MenuItem::action("Generate Commit Message", GenerateCommitMessage),
            MenuItem::separator(),
            MenuItem::action("Stage All", StageAll),
            MenuItem::action("Unstage All", UnstageAll),
        ]),
        Menu::new("Window").items([MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)]),
    ]);
}
