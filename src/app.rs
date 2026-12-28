//! The window: title bar with project tabs (Home + one per repository), sidebar (Branches /
//! Files), center and right panel per project in resizable panes, status bar, toasts, pickers
//! (repositories, recent files, branches), search window, activity log, window state. OWNER: shell agent.
use crate::actions::*;
use crate::activity_log::ActivityLog;
use crate::center::Center;
use crate::home_view::{HomeEvent, HomeView};
use crate::ops;
use crate::picker::{Picker, PickerEvent, PickerMode};
use crate::project::{Project, ProjectEvent, Refresh as Reload};
use crate::right_panel::RightPanel;
use crate::search_view::{SearchEvent, SearchMode, SearchView};
use crate::shell_store;
use crate::shell_toasts;
use crate::sidebar::Sidebar;
use crate::state;
use crate::theme::{u, ui};
use gitnoob_core::commands as cmd;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::WindowExt as _;
use gpui_component::{h_flex, v_flex};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// The side panes go this narrow, for a laptop screen; ⌘\ and ⌘⌥\ hide them altogether.
pub const SIDEBAR_MIN: f32 = 170.;
pub const SIDEBAR_MAX: f32 = 600.;
pub const RIGHT_MIN: f32 = 230.;
pub const RIGHT_MAX: f32 = 720.;
/// The side panes give way to keep the center at least this wide.
pub const CENTER_MIN: f32 = 400.;

/// The single app view, reachable from global action handlers.
struct Shell(WeakEntity<GitnoobApp>);
impl Global for Shell {}

/// Contexts whose ↑ ↓ are their own even with a file open: anything being typed in (the editor's
/// caret, a field), and anything open on top (a dialog, a menu, a picker).
const ARROWS_TAKEN_BY: &[&str] = &[
    "Input", "FileEditor", "NumberInput", "TimeField", "Dialog", "Sheet", "Popover", "PopupMenu", "Select", "Combobox", "Command", "List", "ColorPicker", "AppMenuBar", "UsagesPopup", "SettingsHost", "FileTreeFilter",
];

/// ↑ ↓ walk the changed files while a file tab is in front: always in Diff, and in File mode
/// whenever the caret is not in the editor. Heard before any key binding, so the list that last had
/// the focus (the Files tree, the sidebar, the changes panel) cannot keep them from the open file.
fn arrows_walk_files(cx: &mut App) {
    cx.intercept_keystrokes(|ev, window, cx| {
        let by = match ev.keystroke.key.as_str() {
            "up" => -1,
            "down" => 1,
            _ => return,
        };
        if ev.keystroke.modifiers.modified() || window.has_active_dialog(cx) {
            return;
        }
        if ev.context_stack.iter().any(|c| ARROWS_TAKEN_BY.iter().any(|t| c.contains(t))) {
            return;
        }
        let Some(shell) = shell(cx) else { return };
        let Some(center) = shell.read(cx).active.and_then(|ix| shell.read(cx).tabs.get(ix)).map(|t| t.center.clone()) else { return };
        if center.update(cx, |c, cx| c.arrow(by, cx)) {
            cx.stop_propagation();
        }
    })
    .detach();
}

pub fn init(cx: &mut App) {
    arrows_walk_files(cx);
    route::<Fetch>(cx, |this, _, cx| this.with_project(cx, |p, cx| ops::fetch(&p, None, cx)));
    route::<Pull>(cx, |this, _, cx| this.with_project(cx, |p, cx| ops::pull(&p, None, cx)));
    route::<Push>(cx, |this, w, cx| {
        if let Some(p) = this.active_project() {
            ops::push_current(&p, w, cx);
        }
    });
    route::<Refresh>(cx, |this, _, cx| this.with_project(cx, |p, cx| p.update(cx, |p, cx| p.refresh(Reload::ALL, cx))));
    route::<OpenSettings>(cx, |_, w, cx| crate::settings_view::open(None, w, cx));
    route::<OpenShortcuts>(cx, |_, w, cx| crate::settings_view::open(Some("shortcuts"), w, cx));
    route::<NewBranch>(cx, |this, w, cx| {
        if let Some(p) = this.active_project() {
            crate::dialogs::branch_dialog(&p, None, w, cx);
        }
    });
    route::<StartWork>(cx, |this, w, cx| {
        if let Some(p) = this.active_project() {
            crate::dialogs::start_work_dialog(&p, w, cx);
        }
    });
    route::<UpdateFromTrunk>(cx, |this, _, cx| {
        if let Some(p) = this.active_project() {
            let (head, trunk) = (p.read(cx).head_branch(), p.read(cx).trunk_local());
            match (head, trunk) {
                (Some(h), Some(t)) if h != t => ops::update_from_trunk(&p, h, cx),
                _ => shell_toasts::info(cx, "Already on the main branch"),
            }
        }
    });
    route::<StashAll>(cx, |this, _, cx| this.with_project(cx, |p, cx| ops::stash_push(&p, None, cx)));
    route::<GitUndo>(cx, |this, _, cx| this.with_project(cx, |p, cx| ops::undo(&p, cx)));
    route::<GitRedo>(cx, |this, _, cx| this.with_project(cx, |p, cx| ops::redo(&p, cx)));
    route::<NewTag>(cx, |this, w, cx| {
        if let Some(p) = this.active_project() {
            let head = p.read(cx).info.as_ref().map(|_| "HEAD".to_string()).unwrap_or_default();
            crate::dialogs::tag_dialog(&p, head, w, cx);
        }
    });
    route::<TidyBranches>(cx, |this, w, cx| {
        if let Some(p) = this.active_project() {
            crate::dialogs::tidy_dialog(&p, w, cx);
        }
    });
    route::<OpenRepository>(cx, |this, w, cx| this.prompt_open(w, cx));
    route::<CloneRepository>(cx, |_, w, cx| crate::dialogs::clone_dialog(w, cx));
    route::<InitRepository>(cx, |_, w, cx| crate::dialogs::init_dialog(w, cx));
    route::<SwitchProject>(cx, |this, w, cx| this.toggle_picker(PickerMode::Projects, w, cx));
    route::<QuickFind>(cx, |this, w, cx| this.toggle_picker(PickerMode::Find, w, cx));
    route::<CheckoutBranch>(cx, |this, w, cx| {
        if this.active_project().is_some() {
            this.toggle_picker(PickerMode::Branches, w, cx)
        }
    });
    route::<PullRebase>(cx, |this, _, cx| this.with_project(cx, |p, cx| ops::pull(&p, Some(true), cx)));
    route::<PullMerge>(cx, |this, _, cx| this.with_project(cx, |p, cx| ops::pull(&p, Some(false), cx)));
    route::<ForcePush>(cx, |this, w, cx| {
        let Some(p) = this.active_project() else { return };
        let head = p.read(cx).refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.is_head).cloned());
        if let Some(h) = head {
            let remote = h.upstream.as_ref().and_then(|u| u.split('/').next().map(str::to_string)).unwrap_or_else(|| "origin".into());
            ops::force_push_preview(&p, h.name, remote, w, cx);
        }
    });
    route::<StashWithMessage>(cx, |this, w, cx| with_repo(this, |p| crate::dialogs::stash_dialog(&p, w, cx)));
    route::<ResetBranch>(cx, |this, w, cx| with_repo(this, |p| crate::dialogs::reset_dialog(&p, "HEAD".into(), w, cx)));
    route::<AddRemote>(cx, |this, w, cx| with_repo(this, |p| crate::dialogs::remote_dialog(&p, None, w, cx)));
    route::<AddSubmodule>(cx, |this, w, cx| with_repo(this, |p| crate::dialogs::submodule_dialog(&p, w, cx)));
    route::<AddWorktree>(cx, |this, w, cx| with_repo(this, |p| crate::dialogs::worktree_dialog(&p, None, None, w, cx)));
    route::<RecoverStashes>(cx, |this, w, cx| with_repo(this, |p| crate::dialogs::lost_stashes_dialog(&p, w, cx)));
    route::<ShowReflog>(cx, |this, w, cx| with_repo(this, |p| crate::dialogs::reflog_dialog(&p, w, cx)));
    route::<InteractiveRebase>(cx, |this, _, cx| {
        with_repo(this, |p| {
            let onto = p.read(cx).trunk.clone().unwrap_or_else(|| "main".into());
            p.update(cx, |p, cx| p.open(crate::views::CenterItem::Rebase { onto }, cx));
        })
    });
    route::<AbortOperation>(cx, |this, w, cx| {
        with_repo(this, |p| {
            let ip = p.read(cx).in_progress.clone();
            match ip {
                Some(ip) if ip.rebasing => ops::abort_rebase(&p, w, cx),
                Some(ip) if ip.merging => ops::abort_merge(&p, w, cx),
                Some(ip) if ip.cherry_picking || ip.reverting => ops::sequence(&p, "abort", cx),
                _ => shell_toasts::info(cx, "Nothing is in progress"),
            }
        })
    });
    route::<ThemeDark>(cx, |_, _, cx| set_theme(cx, "dark"));
    route::<ThemeLight>(cx, |_, _, cx| set_theme(cx, "light"));
    route::<ThemeSystem>(cx, |_, _, cx| set_theme(cx, "system"));
    route::<CloseProjectOrTab>(cx, |this, w, cx| {
        // The tab in front of the center closes first; with the graph in front, the project.
        let Some(ix) = this.active else { return };
        let center = this.tabs[ix].center.clone();
        if !center.update(cx, |c, cx| c.close_active(w, cx)) {
            this.close_project(ix, w, cx);
        }
    });
    route::<GoBack>(cx, |this, w, cx| this.with_center(cx, |c, cx| c.go_back(w, cx)));
    route::<GoForward>(cx, |this, w, cx| this.with_center(cx, |c, cx| c.go_forward(w, cx)));
    route::<SwitchFileMode>(cx, |this, w, cx| this.with_center(cx, |c, cx| c.switch_file_mode(w, cx)));
    route::<NextChangedFile>(cx, |this, _, cx| this.with_center(cx, |c, cx| c.walk_changed(1, cx)));
    route::<PrevChangedFile>(cx, |this, _, cx| this.with_center(cx, |c, cx| c.walk_changed(-1, cx)));
    // Commit-box shortcuts pressed outside the panel: the panel comes up and handles them.
    route::<FocusCommitMessage>(cx, |this, w, cx| {
        if let Some(r) = this.show_right(cx) {
            r.update(cx, |r, cx| r.focus_commit(w, cx));
        }
    });
    route::<CommitAndPush>(cx, |this, w, cx| this.with_changes(cx, |c, cx| c.commit(true, w, cx)));
    route::<ToggleAmend>(cx, |this, w, cx| this.with_changes(cx, |c, cx| c.toggle_amend(w, cx)));
    route::<GenerateCommitMessage>(cx, |this, w, cx| this.with_changes(cx, |c, cx| c.generate(w, cx)));
    route::<StageAll>(cx, |this, _, cx| this.with_changes(cx, |c, cx| c.stage_all(cx)));
    route::<UnstageAll>(cx, |this, _, cx| this.with_changes(cx, |c, cx| c.unstage_all(cx)));
    route::<CloseProject>(cx, |this, w, cx| {
        if let Some(ix) = this.active {
            this.close_project(ix, w, cx);
        }
    });
    route::<NextProject>(cx, |this, w, cx| this.cycle(1, w, cx));
    route::<PrevProject>(cx, |this, w, cx| this.cycle(-1, w, cx));
    route::<Project1>(cx, |this, w, cx| this.activate_nth(0, w, cx));
    route::<Project2>(cx, |this, w, cx| this.activate_nth(1, w, cx));
    route::<Project3>(cx, |this, w, cx| this.activate_nth(2, w, cx));
    route::<Project4>(cx, |this, w, cx| this.activate_nth(3, w, cx));
    route::<Project5>(cx, |this, w, cx| this.activate_nth(4, w, cx));
    route::<Project6>(cx, |this, w, cx| this.activate_nth(5, w, cx));
    route::<Project7>(cx, |this, w, cx| this.activate_nth(6, w, cx));
    route::<Project8>(cx, |this, w, cx| this.activate_nth(7, w, cx));
    route::<Project9>(cx, |this, w, cx| {
        let last = this.tabs.len().saturating_sub(1);
        this.activate_nth(last, w, cx)
    });
    route::<ShowHome>(cx, |this, w, cx| this.activate(None, w, cx));
    route::<ToggleSidebar>(cx, |this, _, cx| {
        this.sidebar_visible = !this.sidebar_visible;
        let hidden = !this.sidebar_visible;
        shell_store::update(cx, |s| s.sidebar_hidden = hidden);
        cx.notify();
    });
    route::<ToggleRightPanel>(cx, |this, _, cx| {
        this.right_visible = !this.right_visible;
        let hidden = !this.right_visible;
        shell_store::update(cx, |s| s.right_hidden = hidden);
        cx.notify();
    });
    route::<ShowBranches>(cx, |this, w, cx| this.sidebar_mode("branches", w, cx));
    route::<ShowFiles>(cx, |this, w, cx| this.sidebar_mode("files", w, cx));
    route::<RevealActiveFile>(cx, |this, w, cx| this.sidebar_mode("files", w, cx));
    route::<ToggleActivityLog>(cx, |this, _, cx| {
        this.log_open = !this.log_open;
        cx.notify();
    });
    route::<RunGitCommand>(cx, |this, w, cx| {
        this.log_open = true;
        let log = this.activity.clone();
        log.update(cx, |l, cx| l.focus_input(w, cx));
        cx.notify();
    });
    route::<CheckForUpdates>(cx, |_, w, cx| crate::settings_view::open(Some("updates"), w, cx));
    route::<SearchText>(cx, |this, w, cx| this.open_search(SearchMode::Text, w, cx));
    route::<SearchFiles>(cx, |this, w, cx| this.open_search(SearchMode::Files, w, cx));
    route::<SearchSymbols>(cx, |this, w, cx| this.open_search(SearchMode::Symbols, w, cx));
    route::<NewScratch>(cx, |this, w, cx| {
        if this.active_project().is_some() {
            this.toggle_picker(PickerMode::Scratch, w, cx)
        } else {
            shell_toasts::info(cx, "Open a repository first")
        }
    });
    route::<RecentFiles>(cx, |this, w, cx| this.toggle_picker(PickerMode::RecentFiles, w, cx));
}

/// Runs `f` with the active project; without one, says to open a repository.
fn with_repo(this: &GitnoobApp, f: impl FnOnce(Entity<Project>)) {
    if let Some(p) = this.active_project() {
        f(p)
    }
}

fn set_theme(cx: &mut App, theme: &str) {
    let t = theme.to_string();
    let _ = state::update_config(cx, |c| c.global.ui_theme = t);
}

/// Registers a global handler for `A` that runs `f` on the app view (deferred until the
/// window is free; ignored while a dialog is open).
fn route<A: Action>(cx: &mut App, f: fn(&mut GitnoobApp, &mut Window, &mut Context<GitnoobApp>)) {
    cx.on_action(move |_: &A, cx: &mut App| {
        cx.defer(move |cx| {
            let Some(shell) = cx.try_global::<Shell>().and_then(|s| s.0.upgrade()) else { return };
            let Some(handle) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
            handle
                .update(cx, |_, window, cx| {
                    if window.has_active_dialog(cx) {
                        return;
                    }
                    shell.update(cx, |this, cx| f(this, window, cx));
                })
                .ok();
        });
    });
}

/// The app view, if the window is up.
pub fn shell(cx: &App) -> Option<Entity<GitnoobApp>> {
    cx.try_global::<Shell>().and_then(|s| s.0.upgrade())
}

/// The project of the active tab.
pub fn active_project(cx: &App) -> Option<Entity<Project>> {
    shell(cx).and_then(|s| s.read(cx).active_project())
}

/// Reads every open repository's pull / merge requests again (after a profile's forge or
/// token changed).
pub fn reload_reviews(cx: &mut App) {
    let Some(s) = shell(cx) else { return };
    let projects: Vec<Entity<Project>> = s.read(cx).tabs.iter().map(|t| t.project.clone()).collect();
    for p in projects {
        p.update(cx, |p, cx| p.load_reviews(cx));
    }
}

/// Opens (or switches to) the repository at `path`.
pub fn open_repo(path: PathBuf, window: &mut Window, cx: &mut App) {
    if let Some(s) = shell(cx) {
        s.update(cx, |this, cx| this.open_path(path, true, window, cx));
    }
}

/// Opens a worktree clicked from the tab of `from`: in that tab's place when the
/// "Open a worktree in the tab it was clicked from" setting is on, else as a tab of its own.
pub fn open_worktree(path: PathBuf, from: PathBuf, window: &mut Window, cx: &mut App) {
    let in_place = state::config(cx).global.worktree_replaces_tab;
    if let Some(s) = shell(cx) {
        s.update(cx, |this, cx| this.open_path_replacing(path, in_place.then_some(from), window, cx));
    }
}

/// Quits after writing every editor's pending edits; asks first when some could not be saved.
/// Quits (the usual way: drafts saved, unsaved edits asked about) and then starts `restart`,
/// the update just installed.
pub fn quit_and_restart(restart: gitnoob_core::update::Restart, cx: &mut App) {
    match shell(cx) {
        Some(s) => s.update(cx, |this, cx| {
            this.restart = Some(restart);
            this.quit_guarded(cx)
        }),
        None => {
            let _ = gitnoob_core::update::restart(&restart);
            cx.quit()
        }
    }
}

pub fn request_quit(cx: &mut App) {
    match shell(cx) {
        Some(s) => s.update(cx, |this, cx| this.quit_guarded(cx)),
        None => cx.quit(),
    }
}

fn save_window(cx: &mut App, bounds: WindowBounds) {
    let (maximized, b) = match bounds {
        WindowBounds::Windowed(b) => (false, b),
        WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (true, b),
    };
    let size = gitnoob_core::config::WindowSize { width: f32::from(b.size.width) as f64, height: f32::from(b.size.height) as f64, maximized };
    if size.sane(None).is_some() {
        let _ = state::update_config(cx, |c| c.global.window = Some(size));
    }
}

/// The window size saved on the last quit.
pub fn restore_window_bounds(cx: &App) -> WindowBounds {
    let saved = state::config(cx).global.window;
    let screen = cx.primary_display().map(|d| {
        let s = d.bounds().size;
        (f32::from(s.width) as f64, f32::from(s.height) as f64)
    });
    match saved.and_then(|s| s.sane(screen)) {
        Some(s) => {
            let b = Bounds::centered(None, size(px(s.width as f32), px(s.height as f32)), cx);
            if s.maximized { WindowBounds::Maximized(b) } else { WindowBounds::Windowed(b) }
        }
        None => WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx)),
    }
}

pub(crate) struct Tab {
    pub project: Entity<Project>,
    pub center: Entity<Center>,
    pub right: Entity<RightPanel>,
    pub sidebar: Entity<Sidebar>,
    _subs: Vec<Subscription>,
}

/// Drag payload for tab reordering.
#[derive(Clone)]
pub(crate) struct DraggedProject {
    pub ix: usize,
    pub name: SharedString,
}

impl Render for DraggedProject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        h_flex()
            .h(u(30.))
            .px(u(14.))
            .rounded(px(4.))
            .bg(c.bg)
            .border_1()
            .border_color(c.border)
            .shadow_md()
            .text_size(u(13.))
            .text_color(c.text)
            .child(self.name.clone())
    }
}

pub struct GitnoobApp {
    pub(crate) tabs: Vec<Tab>,
    /// `None` = the Home tab.
    pub(crate) active: Option<usize>,
    pub(crate) home: Entity<HomeView>,
    pub(crate) activity: Entity<ActivityLog>,
    pub(crate) log_open: bool,
    pub(crate) sidebar_visible: bool,
    pub(crate) right_visible: bool,
    /// The open center tab has no use for the changes panel (a pull request): hidden while it
    /// shows, without touching the saved choice.
    pub(crate) right_suppressed: bool,
    pub(crate) sidebar_width: Pixels,
    pub(crate) right_width: Pixels,
    /// A pane edge being dragged: `Some(true)` the sidebar's, `Some(false)` the right panel's.
    resizing: Option<bool>,
    /// Per edge (sidebar, right panel): whether its edge is held down, and where the press began
    /// (pointer x, pane width then).
    edges: (Rc<Cell<bool>>, Rc<Cell<bool>>),
    grab: (Pixels, Pixels),
    pub(crate) picker: Option<(Entity<Picker>, Subscription)>,
    pub(crate) search: Option<(Entity<SearchView>, Subscription)>,
    pub(crate) update: Option<gitnoob_core::update::Update>,
    /// An installed update to start once the app has quit.
    restart: Option<gitnoob_core::update::Restart>,
    pub(crate) opening: Vec<PathBuf>,
    last_bounds: Option<WindowBounds>,
    quitting: bool,
    focus_handle: FocusHandle,
    pub(crate) tab_scroll: ScrollHandle,
    _fetch_timer: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl GitnoobApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(Shell(cx.entity().downgrade()));
        let home = cx.new(|cx| HomeView::new(window, cx));
        let activity = cx.new(|cx| ActivityLog::new(window, cx));
        let ui_state = shell_store::get(cx).clone();
        let subs = vec![
            cx.subscribe_in(&home, window, |this, _, ev: &HomeEvent, window, cx| match ev {
                HomeEvent::OpenRepo(path) => this.open_path(path.clone(), true, window, cx),
            }),
            cx.observe_window_bounds(window, |this, window, _| this.last_bounds = Some(window.window_bounds())),
            cx.observe_window_appearance(window, |_, _, cx| {
                if state::config(cx).global.ui_theme == "system" {
                    crate::theme::apply(cx);
                }
            }),
            cx.observe(&shell_toasts::entity(cx), |_, _, cx| cx.notify()),
            cx.on_app_quit(|this, cx| {
                if let Some(b) = this.last_bounds {
                    save_window(cx, b);
                }
                crate::changes::persist_drafts(cx);
                async {}
            }),
        ];
        let mut this = GitnoobApp {
            tabs: Vec::new(),
            active: None,
            home,
            activity,
            log_open: false,
            sidebar_visible: !ui_state.sidebar_hidden,
            right_visible: !ui_state.right_hidden,
            right_suppressed: false,
            sidebar_width: px(ui_state.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX)),
            right_width: px(ui_state.right_width.clamp(RIGHT_MIN, RIGHT_MAX)),
            resizing: None,
            edges: (Rc::new(Cell::new(false)), Rc::new(Cell::new(false))),
            grab: (px(0.), px(0.)),
            picker: None,
            search: None,
            update: None,
            restart: None,
            opening: Vec::new(),
            last_bounds: Some(window.window_bounds()),
            quitting: false,
            focus_handle: cx.focus_handle(),
            tab_scroll: ScrollHandle::new(),
            _fetch_timer: None,
            _subs: subs,
        };
        // The close button quits (one window): same guard as ⌘Q.
        window.on_window_should_close(cx, |_, cx| {
            request_quit(cx);
            false
        });
        this.restore_tabs(window, cx);
        this.check_updates(cx);
        this.schedule_fetch(cx);
        crate::shell_forge::start(cx);
        this.focus_handle.focus(window, cx);
        #[cfg(debug_assertions)]
        crate::shell_debug::run(cx.entity().downgrade(), window, cx);
        this
    }

    // -------------------------------------------------------------------------- projects

    pub fn active_project(&self) -> Option<Entity<Project>> {
        self.active.and_then(|ix| self.tabs.get(ix)).map(|t| t.project.clone())
    }

    fn with_project(&mut self, cx: &mut Context<Self>, f: impl FnOnce(Entity<Project>, &mut App)) {
        match self.active_project() {
            Some(p) => f(p, cx),
            None => shell_toasts::info(cx, "Open a repository first"),
        }
    }

    fn quit_guarded(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        crate::changes::persist_drafts(cx);
        for t in &self.tabs {
            t.center.update(cx, |c, cx| c.flush_all(cx));
        }
        cx.spawn(async move |this, cx| {
            // The saves just started run on the background executor; wait for them (a few
            // seconds at most, a timer only while quitting).
            for _ in 0..100 {
                let busy = this.update(cx, |this, cx| this.tabs.iter().any(|t| t.center.read(cx).saving(cx))).unwrap_or(false);
                if !busy {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
            let unsaved: Vec<String> = this.update(cx, |this, cx| this.tabs.iter().flat_map(|t| t.center.read(cx).unsaved_paths(cx)).collect()).unwrap_or_default();
            let quit = |cx: &mut AsyncApp| {
                cx.update(|cx| {
                    if let Some(b) = shell(cx).and_then(|s| s.read(cx).last_bounds) {
                        save_window(cx, b);
                    }
                    if let Some(r) = shell(cx).and_then(|s| s.update(cx, |this, _| this.restart.take())) {
                        if let Err(e) = gitnoob_core::update::restart(&r) {
                            eprintln!("{e}");
                        }
                    }
                    cx.quit();
                })
            };
            if unsaved.is_empty() {
                quit(cx);
                return;
            }
            let mut detail: Vec<String> = unsaved.iter().take(6).cloned().collect();
            if unsaved.len() > 6 {
                detail.push(format!("…and {} more", unsaved.len() - 6));
            }
            let detail = format!("These edits could not be written to disk:\n{}", detail.join("\n"));
            let handle = cx.update(|cx| cx.active_window().or_else(|| cx.windows().first().copied()));
            let answer = handle.and_then(|h| h.update(cx, |_, window, cx| window.prompt(PromptLevel::Warning, "Quit without saving?", Some(&detail), &["Quit", "Cancel"], cx)).ok());
            let go = match answer {
                Some(a) => a.await.ok() == Some(0),
                None => true,
            };
            if go {
                quit(cx);
            } else {
                this.update(cx, |this, _| this.quitting = false).ok();
            }
        })
        .detach();
    }

    fn with_center(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Center, &mut Context<Center>)) {
        if let Some(t) = self.active.and_then(|ix| self.tabs.get(ix)) {
            t.center.clone().update(cx, f);
        }
    }

    /// Shows the changes panel with the working tree selected.
    fn show_right(&mut self, cx: &mut Context<Self>) -> Option<Entity<RightPanel>> {
        let t = self.active.and_then(|ix| self.tabs.get(ix))?;
        let (right, project) = (t.right.clone(), t.project.clone());
        if !self.right_visible {
            self.right_visible = true;
            shell_store::update(cx, |s| s.right_hidden = false);
        }
        project.update(cx, |p, cx| p.select_commit(None, cx));
        cx.notify();
        Some(right)
    }

    fn with_changes(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut crate::changes::WorkingChanges, &mut Context<crate::changes::WorkingChanges>)) {
        if let Some(r) = self.show_right(cx) {
            r.read(cx).changes().update(cx, f);
        }
    }

    /// Opens the active profile's tabs (and the repository named on the command line).
    fn restore_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = state::config(cx).clone();
        let profile = config.active();
        let paths: Vec<PathBuf> = profile.map(|p| p.projects.iter().map(|x| PathBuf::from(&x.path)).collect()).unwrap_or_default();
        let active = profile.and_then(|p| p.active_project.clone());
        for path in paths {
            if path.is_dir() {
                self.add_tab(path, window, cx);
            }
        }
        if let Some(a) = active {
            self.active = self.tabs.iter().position(|t| t.project.read(cx).root.to_string_lossy() == a.as_str());
        }
        if self.active.is_none() && !self.tabs.is_empty() {
            self.active = Some(0);
        }
        if let Some(t) = self.active.and_then(|ix| self.tabs.get(ix)) {
            t.project.read(cx).index_code();
        }
        if let Some(arg) = cmd::startup_repo() {
            self.open_path(PathBuf::from(arg), true, window, cx);
        }
    }

    fn add_tab(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let project = cx.new(|cx| Project::new(root, cx));
        let center = cx.new(|cx| Center::new(project.clone(), window, cx));
        let right = cx.new(|cx| RightPanel::new(project.clone(), window, cx));
        let sidebar = cx.new(|cx| Sidebar::new(project.clone(), window, cx));
        let root = project.read(cx).root.clone();
        let subs = vec![
            cx.subscribe_in(&project, window, move |this, project, ev: &ProjectEvent, window, cx| match ev {
                ProjectEvent::Notify(n) => {
                    let root = project.read(cx).root.clone();
                    shell_toasts::show(cx, n.clone(), Some(root));
                }
                ProjectEvent::RevealInFiles(path) => {
                    if let Some(t) = this.tabs.iter().find(|t| t.project == *project) {
                        let path = path.clone();
                        t.sidebar.update(cx, |s, cx| s.reveal_in_files(&path, window, cx));
                    }
                    this.sidebar_visible = true;
                    cx.notify();
                }
                ProjectEvent::Refreshed(what) => {
                    // Branches moved or commits landed: the home tab reads again when shown.
                    if what.refs || what.graph {
                        this.home.update(cx, |h, _| h.stale());
                    }
                    cx.notify();
                }
                _ => cx.notify(),
            }),
            cx.observe(&project, |_, _, cx| cx.notify()),
        ];
        // Auto fetch on open.
        if state::config(cx).global.auto_fetch_on_open {
            let p = project.clone();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                cx.update(|cx| ops::fetch_quietly(&p, cx));
            })
            .detach();
        }
        let _ = root;
        self.tabs.push(Tab { project, center, right, sidebar, _subs: subs });
        self.tabs.len() - 1
    }

    /// Opens `path` (any folder inside a work tree) as a project tab, or switches to it.
    pub fn open_path(&mut self, path: PathBuf, record: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_with(path, record, None, window, cx);
    }

    /// Opens `path` in the place of the tab for `replace` (dropping that tab), or as its own tab
    /// when `replace` is `None`.
    pub fn open_path_replacing(&mut self, path: PathBuf, replace: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_with(path, true, replace, window, cx);
    }

    fn open_path_with(&mut self, path: PathBuf, record: bool, replace: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.opening.contains(&path) {
            return;
        }
        self.opening.push(path.clone());
        let p = path.to_string_lossy().into_owned();
        let old = replace.as_ref().map(|r| r.to_string_lossy().into_owned());
        let task = state::call(cx, move |s| cmd::open_repo(s, p, Some(record), old));
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            this.update_in(cx, |this, window, cx| {
                this.opening.retain(|x| *x != path);
                match res {
                    Ok(info) => {
                        state::reload_config(cx);
                        let root = PathBuf::from(&info.path);
                        let mut ix = match this.tabs.iter().position(|t| t.project.read(cx).root == root) {
                            Some(ix) => ix,
                            None => {
                                let ix = this.add_tab(root.clone(), window, cx);
                                let project = this.tabs[ix].project.clone();
                                crate::nudges::after_open(&project, cx);
                                ix
                            }
                        };
                        // In place of the tab it was clicked from: the new tab takes that slot and
                        // the old one goes (the core already swapped them in the saved tab list).
                        let old = replace.and_then(|r| this.tabs.iter().position(|t| t.project.read(cx).root == r)).filter(|&o| o != ix);
                        if let Some(o) = old {
                            let tab = this.tabs.remove(ix);
                            let o = if ix < o { o - 1 } else { o };
                            this.tabs[o].center.update(cx, |c, cx| c.flush_all(cx));
                            this.tabs[o] = tab;
                            ix = o;
                        }
                        this.activate(Some(ix), window, cx);
                    }
                    Err(e) => shell_toasts::error(cx, "Could not open the repository", e),
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn prompt_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| this.open_path(path, true, window, cx)).ok();
        })
        .detach();
    }

    pub fn activate(&mut self, ix: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let ix = ix.filter(|i| *i < self.tabs.len());
        self.active = ix;
        if let Some(ix) = ix {
            let root = self.tabs[ix].project.read(cx).root.to_string_lossy().into_owned();
            let _ = state::update_config(cx, |c| {
                if let Some(p) = c.active_mut() {
                    p.active_project = Some(root);
                }
            });
            self.tabs[ix].project.update(cx, |p, cx| {
                p.index_code();
                p.refresh(Reload::STATUS, cx);
            });
            self.tab_scroll.scroll_to_item(ix);
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn activate_nth(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        if n < self.tabs.len() {
            self.activate(Some(n), window, cx);
        }
    }

    fn cycle(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        // Home counts as position 0.
        let n = self.tabs.len() as isize + 1;
        let cur = self.active.map(|i| i as isize + 1).unwrap_or(0);
        let next = (cur + delta).rem_euclid(n);
        self.activate(if next == 0 { None } else { Some(next as usize - 1) }, window, cx);
    }

    /// Closes a project tab. Edits typed a moment ago are written first; ones that could not be
    /// are asked about.
    pub fn close_project(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else { return };
        let stuck = tab.center.read(cx).stuck_paths(cx);
        if stuck.is_empty() {
            self.close_project_now(ix, window, cx);
            return;
        }
        let project = tab.project.clone();
        let detail = format!("These edits in {} could not be written to disk:\n{}", project.read(cx).name, stuck.join("\n"));
        let answer = window.prompt(PromptLevel::Warning, "Close without saving?", Some(&detail), &["Close", "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() == Some(0) {
                this.update_in(cx, |this, window, cx| {
                    if let Some(ix) = this.tabs.iter().position(|t| t.project == project) {
                        this.close_project_now(ix, window, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn close_project_now(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        // The editor saves a moment after the last key; its tab goes before that.
        self.tabs[ix].center.update(cx, |c, cx| c.flush_all(cx));
        let path = self.tabs[ix].project.read(cx).root.to_string_lossy().into_owned();
        let _ = state::guard(|| cmd::project_close(&state::core(cx), path));
        state::reload_config(cx);
        self.tabs.remove(ix);
        self.active = match self.active {
            Some(a) if a == ix => {
                if self.tabs.is_empty() {
                    None
                } else {
                    Some(ix.min(self.tabs.len() - 1))
                }
            }
            Some(a) if a > ix => Some(a - 1),
            other => other,
        };
        let a = self.active;
        self.activate(a, window, cx);
    }

    pub fn close_others(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        let keep_root = self.tabs.get(keep).map(|t| t.project.read(cx).root.clone());
        let mut ix = self.tabs.len();
        while ix > 0 {
            ix -= 1;
            if Some(self.tabs[ix].project.read(cx).root.clone()) != keep_root {
                self.close_project(ix, window, cx);
            }
        }
    }

    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let active_root = self.active_project().map(|p| p.read(cx).root.clone());
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = active_root.and_then(|r| self.tabs.iter().position(|t| t.project.read(cx).root == r));
        let paths: Vec<String> = self.tabs.iter().map(|t| t.project.read(cx).root.to_string_lossy().into_owned()).collect();
        let _ = state::guard(|| cmd::project_reorder(&state::core(cx), paths));
        state::reload_config(cx);
        cx.notify();
    }

    /// Switches profile: its own tabs come up.
    pub fn switch_profile(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let res = state::guard(|| cmd::profile_activate(&state::core(cx), id)).and_then(|r| r);
        match res {
            Ok(_) => {
                state::reload_config(cx);
                for t in &self.tabs {
                    t.center.update(cx, |c, cx| c.flush_all(cx));
                }
                self.tabs.clear();
                self.active = None;
                self.restore_tabs(window, cx);
                let a = self.active;
                self.activate(a, window, cx);
                crate::shell_forge::restart(cx);
            }
            Err(e) => shell_toasts::error(cx, "Could not switch profile", e),
        }
    }

    fn sidebar_mode(&mut self, mode: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_visible = true;
        let m = mode.to_string();
        shell_store::update(cx, |s| {
            s.sidebar_mode = m;
            s.sidebar_hidden = false;
        });
        if let Some(ix) = self.active {
            self.tabs[ix].sidebar.update(cx, |s, cx| s.set_mode(mode, window, cx));
        }
        cx.notify();
    }

    // -------------------------------------------------------------------------- overlays

    pub fn toggle_picker(&mut self, mode: PickerMode, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((p, _)) = &self.picker {
            if p.read(cx).mode == mode {
                self.dismiss_overlays(window, cx);
                return;
            }
        }
        self.search = None;
        let project = self.active_project();
        let roots: Vec<PathBuf> = self.tabs.iter().map(|t| t.project.read(cx).root.clone()).collect();
        let view = cx.new(|cx| Picker::new(mode, project, roots, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &PickerEvent, window, cx| match ev {
            PickerEvent::Dismiss => this.dismiss_overlays(window, cx),
            PickerEvent::OpenRepo(path) => {
                let path = path.clone();
                this.dismiss_overlays(window, cx);
                this.open_path(path, true, window, cx);
            }
        });
        self.picker = Some((view, sub));
        cx.notify();
    }

    pub fn open_search(&mut self, mode: SearchMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.active_project() else {
            shell_toasts::info(cx, "Open a repository first");
            return;
        };
        self.picker = None;
        if let Some((s, _)) = &self.search {
            s.update(cx, |s, cx| s.set_mode(mode, window, cx));
            return;
        }
        let view = cx.new(|cx| SearchView::new(project, mode, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &SearchEvent, window, cx| match ev {
            SearchEvent::Dismiss => this.dismiss_overlays(window, cx),
        });
        self.search = Some((view, sub));
        cx.notify();
    }

    pub fn dismiss_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        self.search = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    // -------------------------------------------------------------------------- background

    fn check_updates(&mut self, cx: &mut Context<Self>) {
        if !state::config(cx).global.check_updates {
            return;
        }
        let task = state::call(cx, |s| cmd::check_update(s, Some(false)));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            if let Ok(Some(update)) = task.await {
                this.update(cx, |this, cx| {
                    this.update = Some(update);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Fetches the active project every `auto_fetch_minutes` (0 = never).
    pub fn schedule_fetch(&mut self, cx: &mut Context<Self>) {
        let minutes = state::config(cx).global.auto_fetch_minutes;
        if minutes == 0 {
            self._fetch_timer = None;
            return;
        }
        self._fetch_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(minutes as u64 * 60)).await;
                let ok = this
                    .update(cx, |this, cx| {
                        if let Some(p) = this.active_project() {
                            ops::fetch_quietly(&p, cx);
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        }));
    }

    // -------------------------------------------------------------------------- panes

    /// A pane edge moved, was pressed, released or double clicked. `sidebar` = the sidebar's
    /// edge, else the right panel's.
    fn edge(&mut self, sidebar: bool, ev: crate::shell_widgets::EdgeEvent, window: &mut Window, cx: &mut Context<Self>) {
        use crate::shell_widgets::EdgeEvent;
        let vw = window.viewport_size().width;
        match ev {
            EdgeEvent::Start(x) => {
                let (s, r) = self.pane_widths(vw);
                self.grab = (x, if sidebar { s } else { r });
                self.resizing = Some(sidebar);
            }
            EdgeEvent::Move(x) => {
                let (x0, w0) = self.grab;
                if sidebar {
                    // Up to what leaves the center and the narrowest right panel their room.
                    let room = vw - px(CENTER_MIN) - if self.right_shown() { px(RIGHT_MIN) } else { px(0.) };
                    self.sidebar_width = (w0 + (x - x0)).clamp(px(SIDEBAR_MIN), px(SIDEBAR_MAX).min(room).max(px(SIDEBAR_MIN)));
                } else {
                    let room = vw - px(CENTER_MIN) - if self.sidebar_visible { px(SIDEBAR_MIN) } else { px(0.) };
                    self.right_width = (w0 - (x - x0)).clamp(px(RIGHT_MIN), px(RIGHT_MAX).min(room).max(px(RIGHT_MIN)));
                }
                self.resizing = Some(sidebar);
            }
            EdgeEvent::End => return self.end_resize(window, cx),
            EdgeEvent::Reset => {
                if sidebar {
                    self.sidebar_width = px(shell_store::UiState::default().sidebar_width);
                } else {
                    self.right_width = px(shell_store::UiState::default().right_width);
                }
                self.resizing = None;
                self.save_panes(cx);
            }
        }
        cx.notify();
    }

    /// The widths the side panes get in a window `width` wide: the saved ones, narrowed (not
    /// below their minimums) when they would leave the center under `CENTER_MIN`. The pane not being
    /// dragged gives way first (the right panel when nothing is), so a dragged edge follows the
    /// pointer. The saved widths stay as they are for a wider window.
    pub(crate) fn pane_widths(&self, width: Pixels) -> (Pixels, Pixels) {
        let (mut s, mut r) = (if self.sidebar_visible { f32::from(self.sidebar_width) } else { 0. }, if self.right_shown() { f32::from(self.right_width) } else { 0. });
        let mut over = s + r + CENTER_MIN - f32::from(width);
        let give = |w: &mut f32, min: f32, over: &mut f32| {
            if *over > 0. && *w > min {
                let take = over.min(*w - min);
                *w -= take;
                *over -= take;
            }
        };
        if self.resizing == Some(false) {
            give(&mut s, SIDEBAR_MIN, &mut over);
            give(&mut r, RIGHT_MIN, &mut over);
        } else {
            give(&mut r, RIGHT_MIN, &mut over);
            give(&mut s, SIDEBAR_MIN, &mut over);
        }
        (px(s), px(r))
    }

    /// The changes panel is on screen: turned on, and not hidden for the open tab.
    pub(crate) fn right_shown(&self) -> bool {
        self.right_visible && !self.right_suppressed
    }

    fn end_resize(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Keep what the drag showed: the other pane may have been narrowed to make room.
        {
            let (s, r) = self.pane_widths(window.viewport_size().width);
            if self.sidebar_visible {
                self.sidebar_width = s;
            }
            if self.right_shown() {
                self.right_width = r;
            }
        }
        self.resizing = None;
        self.save_panes(cx);
        cx.notify();
    }

    fn save_panes(&self, cx: &mut App) {
        let (s, r) = (f32::from(self.sidebar_width).round(), f32::from(self.right_width).round());
        shell_store::update(cx, |st| {
            st.sidebar_width = s;
            st.right_width = r;
        });
    }

    /// A pane resize edge: an 8px band centered on the pane border at `x`, above both panes.
    fn handle(&self, sidebar: bool, x: Pixels, cx: &mut Context<Self>) -> Stateful<Div> {
        let weak = cx.entity().downgrade();
        let state = if sidebar { self.edges.0.clone() } else { self.edges.1.clone() };
        crate::shell_widgets::resize_edge(
            if sidebar { "sidebar-resize" } else { "right-resize" },
            Axis::Horizontal,
            state,
            move |ev, window, cx| {
                weak.update(cx, |this, cx| this.edge(sidebar, ev, window, cx)).ok();
            },
            cx,
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left(x - px(4.))
        .w(px(8.))
    }
}

impl Focusable for GitnoobApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for GitnoobApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let tab = self.active.and_then(|ix| self.tabs.get(ix));
        let main: AnyElement = match tab {
            None => {
                if self.tabs.is_empty() && !crate::shell_welcome::has_recents(cx) {
                    crate::shell_welcome::render(cx).into_any_element()
                } else {
                    self.home.clone().into_any_element()
                }
            }
            Some(t) => {
                // The activity log takes room under the right panel: its commit box shrinks.
                let log_open = self.log_open;
                let changes = t.right.read(cx).changes();
                if changes.read(cx).short_panel != log_open {
                    changes.update(cx, |c, cx| {
                        c.short_panel = log_open;
                        cx.notify();
                    });
                }
                self.right_suppressed = t.center.read(cx).showing_review();
                let width = window.viewport_size().width;
                let (sidebar_w, right_w) = self.pane_widths(width);
                let sidebar = self.sidebar_visible.then(|| div().h_full().w(sidebar_w).flex_none().border_r_1().border_color(c.border_strong).child(t.sidebar.clone()));
                let right = self.right_shown().then(|| div().h_full().w(right_w).flex_none().border_l_1().border_color(c.border_strong).child(t.right.clone()));
                h_flex()
                    .relative()
                    .size_full()
                    .children(sidebar)
                    .child(div().flex_1().min_w_0().h_full().child(t.center.clone()))
                    .children(right)
                    .when(self.sidebar_visible, |el| el.child(self.handle(true, sidebar_w, cx)))
                    .when(self.right_shown(), |el| el.child(self.handle(false, width - right_w, cx)))
                    .into_any_element()
            }
        };

        let (errors, rest) = shell_toasts::entity(cx).update(cx, |t, cx| (t.group(true, cx), t.group(false, cx)));
        v_flex()
            .id("gitnoob")
            .key_context("GitnoobApp")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(c.bg)
            .text_color(c.text)
            .text_size(u(14.))
            .child(crate::title_bar::render(self, window, cx))
            .child(div().flex_1().min_h_0().w_full().child(main))
            .when(self.log_open, |el| el.child(self.activity.clone()))
            .child(crate::title_bar::status_bar(self, cx))
            // Toasts sit at the bottom right of the center pane, clear of the commit button.
            .when_some(rest, |el, rest| {
                el.child(div().absolute().bottom(if self.log_open { crate::activity_log::height(window) + px(40.) } else { px(40.) }).right(if self.active.is_some() && self.right_shown() { self.pane_widths(window.viewport_size().width).1 + px(16.) } else { px(16.) }).child(rest))
            })
            // Errors: top center, just under the toolbar.
            .when_some(errors, |el, errors| {
                let top = u(crate::title_bar::TAB_ROW + crate::title_bar::TOOLBAR + 10.);
                el.child(div().absolute().top(top).left_0().w_full().px(px(16.)).flex().justify_center().child(div().w_full().max_w(u(560.)).child(errors)))
            })
            .when_some(self.picker.as_ref().map(|(v, _)| v.clone()), |el, view| {
                el.child(div().absolute().top_0().left_0().size_full().flex().justify_center().items_start().pt(u(96.)).child(view))
            })
            .when_some(self.search.as_ref().map(|(v, _)| v.clone()), |el, view| {
                el.child(div().absolute().top_0().left_0().size_full().flex().justify_center().items_start().pt(u(96.)).child(view))
            })
    }
}
