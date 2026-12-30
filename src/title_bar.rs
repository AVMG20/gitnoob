//! Title bar (row 1: Home + project tabs), repository toolbar (row 2: repo and branch, fetch /
//! pull / push / branch / start / stash, undo history, settings, profile) and status
//! bar. OWNER: shell agent.
use crate::actions::*;
use crate::app::{DraggedProject, GitnoobApp};
use crate::assets::Lucide;
use crate::ops;
use crate::project::Project;
use crate::shell_dialogs::{self, Prompt};
use crate::shell_menu;
use crate::shortcuts::hint as key_hint;
use crate::state;
use crate::theme::{u, ui};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, IconName, TitleBar, h_flex, v_flex};

/// Height of the tab row (the traffic lights sit centered in it, see `main.rs`).
pub const TAB_ROW: f32 = 40.;
/// Height of the repository toolbar under it.
pub const TOOLBAR: f32 = 50.;

fn dispatch(action: Box<dyn Action>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx)
}

/// How much room the toolbar has, from the window width in unzoomed pixels.
#[derive(Clone, Copy)]
struct Room {
    /// Action buttons show their label under the icon.
    labels: bool,
    /// The profile button shows the profile name.
    profile_name: bool,
}

fn room(window: &Window, cx: &App) -> Room {
    let zoom = state::config(cx).global.ui_zoom.clamp(0.7, 1.6);
    let w = f32::from(window.viewport_size().width) / zoom;
    Room { labels: w >= 960., profile_name: w >= 1200. }
}

/// A toolbar action: icon over a small label when there is room, else a square icon button with
/// the label in its tooltip. `count` shows a small badge on the icon (commits to pull / push).
fn action(id: &'static str, icon: &'static str, label: &'static str, count: usize, tip: SharedString, disabled: bool, room: Room, cx: &App) -> Stateful<Div> {
    let c = ui(cx);
    let fg = if disabled { c.placeholder } else { c.text };
    let icon_el = div()
        .relative()
        .child(Icon::new(Lucide(icon)).size(u(16.)).text_color(if disabled { c.placeholder } else { c.muted }))
        .when(count > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .top(u(-6.))
                    .left(u(10.))
                    .h(u(14.))
                    .min_w(u(14.))
                    .px(u(3.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(c.accent)
                    .text_size(u(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(gpui::white())
                    .child(if count > 99 { "99+".to_string() } else { count.to_string() }),
            )
        });
    let tip: SharedString = if room.labels { tip } else { format!("{label} · {tip}").into() };
    let base = div().id(id).flex_none().flex().rounded(px(4.)).text_color(fg).when(!disabled, |el| el.cursor_pointer().hover(|s| s.bg(c.hover)));
    let base = if room.labels {
        base.flex_col().items_center().justify_center().gap(u(3.)).h(u(42.)).pt(u(4.)).min_w(u(54.)).px(u(8.)).text_size(u(11.5)).child(icon_el).child(label)
    } else {
        base.items_center().justify_center().size(u(34.)).child(icon_el)
    };
    base.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}

/// A square 32px icon button for the right side of the toolbar.
fn icon_button(id: &'static str, icon: &'static str, tip: SharedString, disabled: bool, cx: &App) -> Stateful<Div> {
    let c = ui(cx);
    div()
        .id(id)
        .flex_none()
        .size(u(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .when(!disabled, |el| el.cursor_pointer().hover(|s| s.bg(c.hover)))
        .child(Icon::new(Lucide(icon)).size(u(16.)).text_color(if disabled { c.placeholder } else { c.muted }))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}

fn vsep(cx: &App) -> Div {
    div().flex_none().w(px(1.)).h(u(22.)).mx(u(6.)).bg(ui(cx).border)
}

pub fn render(app: &GitnoobApp, window: &mut Window, cx: &mut Context<GitnoobApp>) -> impl IntoElement {
    v_flex().flex_none().w_full().child(tab_row(app, window, cx)).child(toolbar(app, window, cx))
}

// ------------------------------------------------------------------------------- tab row

/// Keeps a press on a tab or button from turning into a window move.
fn no_move(_: &MouseDownEvent, window: &mut Window, _: &mut App) {
    window.prevent_default();
}

fn tab_row(app: &GitnoobApp, window: &mut Window, cx: &mut Context<GitnoobApp>) -> impl IntoElement {
    let c = ui(cx);
    let h = u(TAB_ROW);
    let home_active = app.active.is_none();
    // Room for the traffic lights; full screen has none.
    let lights = if window.is_fullscreen() { px(8.) } else { px(78.) };
    // Every piece draws its own bottom hairline so the active tab can leave it out and flow into
    // the toolbar below, like Zed's tabs.
    let home = h_flex()
        .id("tab-home")
        .h(h)
        .w(u(44.))
        .flex_none()
        .justify_center()
        .border_r_1()
        .border_color(c.border)
        .cursor_pointer()
        .when(home_active, |el| el.bg(c.bg))
        .when(!home_active, |el| el.border_b_1().hover(|s| s.bg(c.hover)))
        .child(Icon::new(Lucide("house")).size(u(15.)).text_color(if home_active { c.text } else { c.muted }))
        .tooltip(|window, cx| Tooltip::new("Home").build(window, cx))
        .on_mouse_down(MouseButton::Left, no_move)
        .on_click(cx.listener(|this, _, window, cx| this.activate(None, window, cx)));

    let tabs: Vec<AnyElement> = app.tabs.iter().enumerate().map(|(ix, t)| project_tab(app, ix, t, cx)).collect();
    let overflowing = app.tab_scroll.max_offset().x > px(1.);

    let add = div()
        .id("tab-add")
        .flex_none()
        .size(u(28.))
        .ml(u(6.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|s| s.bg(c.hover))
        .child(Icon::new(IconName::Plus).size(u(15.)).text_color(c.muted))
        .tooltip(|window, cx| Tooltip::new("Open, clone or create a repository").build(window, cx))
        .on_mouse_down(MouseButton::Left, no_move)
        .on_click(|_, window, cx| window.dispatch_action(Box::new(SwitchProject), cx));

    let weak = cx.entity().downgrade();
    let names: Vec<(SharedString, bool)> = app.tabs.iter().enumerate().map(|(ix, t)| (t.project.read(cx).name.clone(), app.active == Some(ix))).collect();
    let all_tabs = Button::new("tab-list")
        .icon(Icon::new(Lucide("chevron-down")).size(u(14.)))
        .ghost()
        .h(u(28.))
        .w(u(28.))
        .tooltip("All open repositories")
        .on_mouse_down(MouseButton::Left, no_move)
        .dropdown_menu(move |menu: PopupMenu, _, _| {
            let mut menu = shell_menu::menu(menu).min_w(px(260.)).max_h(px(480.)).scrollable(true);
            for (ix, (name, active)) in names.iter().enumerate() {
                let w = weak.clone();
                menu = menu.item(shell_menu::item(name.clone()).checked(*active).on_click(move |_, window, cx| {
                    w.update(cx, |this, cx| this.activate(Some(ix), window, cx)).ok();
                }));
            }
            menu
        });

    TitleBar::new()
        .h(h)
        .pl(px(0.))
        .bg(c.title_bar)
        .border_b(px(0.))
        // Absolute, so the row's width comes from the bar and not from the tabs (the bar does
        // not shrink below its content, which pushed "+" off screen with many tabs).
        .child(
            h_flex()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(div().h_full().w(lights).flex_none().border_b_1().border_color(c.border))
                .child(home)
                .child(h_flex().id("ptabs").h_full().min_w_0().flex_shrink(1.).overflow_x_scroll().track_scroll(&app.tab_scroll).children(tabs))
                .child(
                    h_flex()
                        .h_full()
                        .flex_1()
                        .min_w(u(if overflowing { 76. } else { 44. }))
                        .pr(u(8.))
                        .border_b_1()
                        .border_color(c.border)
                        .child(add)
                        .child(div().flex_1())
                        .when(overflowing, |el| el.child(all_tabs)),
                ),
        )
}

fn project_tab(app: &GitnoobApp, ix: usize, t: &crate::app::Tab, cx: &mut Context<GitnoobApp>) -> AnyElement {
    let c = ui(cx);
    let p = t.project.read(cx);
    let name = p.name.clone();
    let active = app.active == Some(ix);
    let busy = p.is_busy();
    let root = p.root.display().to_string();
    let project = t.project.clone();
    let renamed = *name != *crate::shell_store::folder_name(&root);
    let group: SharedString = format!("ptab-{ix}").into();
    let weak = cx.entity().downgrade();
    h_flex()
        .id(("ptab", ix))
        .group(group.clone())
        .h_full()
        .flex_none()
        .min_w(u(96.))
        .max_w(u(220.))
        .pl(u(14.))
        .pr(u(6.))
        .gap(u(6.))
        .border_r_1()
        .border_color(c.border)
        .text_size(u(13.))
        .cursor_pointer()
        .when(active, |el| el.bg(c.bg).text_color(c.text))
        .when(!active, |el| el.border_b_1().text_color(c.muted).hover(|s| s.bg(c.hover).text_color(c.text)))
        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
        .child(
            div()
                .id(("ptab-x", ix))
                .flex_none()
                .size(u(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .when(!active && !busy, |el| el.invisible().group_hover(group.clone(), |s| s.visible()))
                .hover(|s| s.bg(c.selected))
                .map(|el| {
                    // A busy repository shows a dot where the close button goes, until hovered.
                    if busy {
                        el.child(div().size(u(6.)).rounded_full().bg(c.accent))
                    } else {
                        el.child(Icon::new(Lucide("x")).size(u(12.)).text_color(c.muted))
                    }
                })
                .tooltip(|window, cx| Tooltip::new("Close (⌘W)").build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation()
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_project(ix, window, cx);
                })),
        )
        .tooltip(move |window, cx| Tooltip::new(root.clone()).build(window, cx))
        .on_mouse_down(MouseButton::Left, no_move)
        .on_click(cx.listener(move |this, _, window, cx| this.activate(Some(ix), window, cx)))
        .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close_project(ix, window, cx)))
        .on_drag(DraggedProject { ix, name }, |d, _, _, cx| cx.new(|_| d.clone()))
        .drag_over::<DraggedProject>(move |style, _, _, _| style.border_l_2().border_color(c.accent))
        .on_drop(cx.listener(move |this, d: &DraggedProject, _, cx| this.move_tab(d.ix, ix, cx)))
        .context_menu(move |menu: PopupMenu, _, _| {
            let (w1, w2, w3, w4) = (weak.clone(), weak.clone(), weak.clone(), weak.clone());
            let (p1, p2) = (project.clone(), project.clone());
            shell_menu::menu(menu)
                .item(shell_menu::item("Rename…").icon(Icon::new(Lucide("pencil"))).on_click(move |_, window, cx| rename_project(&p1, window, cx)))
                .when(renamed, |menu| {
                    menu.item(shell_menu::item("Use the folder’s name").icon(Icon::new(Lucide("undo-2"))).on_click(move |_, _, cx| p2.update(cx, |p, cx| p.rename("", cx))))
                })
                .separator()
                .item(shell_menu::item("Close").keys("⌘W").on_click(move |_, window, cx| {
                    w1.update(cx, |this, cx| this.close_project(ix, window, cx)).ok();
                }))
                .item(shell_menu::item("Close others").on_click(move |_, window, cx| {
                    w2.update(cx, |this, cx| this.close_others(ix, window, cx)).ok();
                }))
                .separator()
                .item(shell_menu::item("Reveal in Finder").icon(Icon::new(Lucide("folder-open"))).on_click(move |_, _, cx| {
                    if let Some(p) = w3.upgrade().and_then(|a| a.read(cx).tabs.get(ix).map(|t| t.project.read(cx).root.clone())) {
                        cx.reveal_path(&p);
                    }
                }))
                .item(shell_menu::item("Copy path").icon(Icon::new(Lucide("copy"))).on_click(move |_, _, cx| {
                    if let Some(p) = w4.upgrade().and_then(|a| a.read(cx).tabs.get(ix).map(|t| t.project.read(cx).root.clone())) {
                        crate::shell_dialogs::copy(cx, p.display().to_string(), "Path");
                    }
                }))
        })
        .into_any_element()
}

/// Asks for another name to show the project under.
fn rename_project(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let (name, root) = { let p = project.read(cx); (p.name.clone(), p.root.to_string_lossy().into_owned()) };
    let folder = crate::shell_store::folder_name(&root);
    let project = project.clone();
    let ask = Prompt::new("Rename project").label("Name").initial(name).ok("Rename").hint(format!("Only what gitnoob calls it. The folder stays {folder}."));
    shell_dialogs::prompt(window, cx, ask, move |name, _, cx| project.update(cx, |p, cx| p.rename(&name, cx)));
}

// ------------------------------------------------------------------------------- toolbar

fn toolbar(app: &GitnoobApp, window: &mut Window, cx: &mut Context<GitnoobApp>) -> impl IntoElement {
    let c = ui(cx);
    let room = room(window, cx);
    let bar = h_flex().h(u(TOOLBAR)).flex_none().w_full().px(u(10.)).gap(u(8.)).bg(c.bg).border_b_1().border_color(c.border);
    let right = h_flex().flex_1().flex_basis(px(0.)).min_w_0().justify_end().gap(u(2.));
    let Some(project) = app.active_project() else {
        return bar
            .child(h_flex().flex_1().min_w_0().pl(u(6.)).gap(u(8.)).text_size(u(14.)).font_weight(FontWeight::SEMIBOLD).child("Repositories"))
            .child(right.child(settings_button(cx)).child(profile_menu(app, room, cx)));
    };
    let p = project.read(cx);
    let busy = p.is_busy();
    let head = p.refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.is_head).cloned());
    let (ahead, behind) = head.as_ref().map(|h| (h.ahead, h.behind)).unwrap_or((0, 0));
    let head_label: SharedString = p.info.as_ref().map(|i| if i.detached { format!("{} (detached)", i.head.chars().take(10).collect::<String>()) } else { i.head.clone() }).unwrap_or_default().into();
    let repo_name = p.name.clone();
    let history = p.history.clone();
    let push_tip: SharedString = match &head {
        Some(h) if h.upstream.is_some() => format!("Push to {} ({})", h.push_to.clone().or(h.upstream.clone()).unwrap_or_default(), key_hint("repo.push", cx)),
        Some(h) if h.gone.is_some() => format!("{} was deleted on the remote", h.gone.clone().unwrap_or_default()),
        _ => format!("Push and set the upstream ({})", key_hint("repo.push", cx)),
    }
    .into();

    // The checked-out branch's review as a chip; without one (and with an upstream on a forge)
    // a quiet "create" button.
    let review_chip: Option<AnyElement> = match p.current_review() {
        Some(r) => {
            let w = crate::diff_style::work(cx);
            let tint = match r.checks.as_deref() {
                Some("failure") => w.removed,
                Some("pending") => w.warning,
                Some("success") => w.added,
                _ => c.muted,
            };
            let num = r.number as u64;
            let pr = project.clone();
            let tip: SharedString = format!("{}{}", r.title, if r.draft { " (draft)" } else { "" }).into();
            Some(
                h_flex()
                    .id("tb-review")
                    .flex_none()
                    .h(u(18.))
                    .px(u(5.))
                    .gap(u(3.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(crate::graph_util::with_alpha(tint, 0.5))
                    .text_size(u(11.5))
                    .text_color(tint)
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hover))
                    .child(Icon::new(Lucide(if r.draft { "git-pull-request-draft" } else { "git-pull-request" })).size(u(11.)))
                    .child(p.review_ref(r.number))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(move |_, _, cx| pr.update(cx, |p, cx| p.open(crate::views::CenterItem::Review { number: num }, cx)))
                    .into_any_element(),
            )
        }
        None if p.forge_kind.is_some() && head.as_ref().is_some_and(|h| h.upstream.is_some()) && matches!(p.reviews, crate::project::Reviews::Loaded(_)) => {
            let pr = project.clone();
            let branch = head.as_ref().map(|h| h.name.clone());
            let what: SharedString = if p.reviews_label() == "Merge requests" { "Create merge request…".into() } else { "Create pull request…".into() };
            Some(
                div()
                    .id("tb-create-review")
                    .flex_none()
                    .size(u(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(c.placeholder)
                    .hover(|s| s.bg(c.hover).text_color(c.text))
                    .child(Icon::new(Lucide("git-pull-request-create")).size(u(12.)))
                    .tooltip(move |window, cx| Tooltip::new(what.clone()).build(window, cx))
                    .on_click(move |_, window, cx| ops::create_review(&pr, branch.clone(), window, cx))
                    .into_any_element(),
            )
        }
        None => None,
    };

    // Left: repository name over the current branch, as plain text (branches switch in the
    // sidebar and the graph).
    let repo_block = v_flex()
        .id("tb-repo")
        .min_w_0()
        .max_w(u(340.))
        .px(u(8.))
        .gap(u(1.))
        .child(div().max_w_full().truncate().text_size(u(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(c.text).child(repo_name))
        .child(
            h_flex()
                .min_w_0()
                .max_w_full()
                .gap(u(5.))
                .text_size(u(12.5))
                .text_color(c.muted)
                .child(Icon::new(Lucide("git-branch")).size(u(12.)).flex_none())
                .child(div().min_w_0().truncate().child(head_label))
                .children(review_chip),
        );

    let (pf, pl, pp, pb, ps, pst) = (project.clone(), project.clone(), project.clone(), project.clone(), project.clone(), project.clone());
    let actions = h_flex()
        .flex_none()
        .gap(u(2.))
        .child(action("tb-fetch", "refresh-cw", "Fetch", 0, format!("Fetch all remotes ({})", key_hint("repo.fetch", cx)).into(), busy, room, cx).on_click(move |_, _, cx| ops::fetch(&pf, None, cx)))
        .child(action("tb-pull", "arrow-down-to-line", "Pull", behind, format!("Pull, carrying local work along ({})", key_hint("repo.pull", cx)).into(), busy, room, cx).on_click(move |_, _, cx| ops::pull(&pl, None, cx)))
        .child(action("tb-push", "arrow-up-from-line", "Push", ahead, push_tip, busy || head.is_none(), room, cx).on_click(move |_, window, cx| ops::push_current(&pp, window, cx)))
        .child(vsep(cx))
        .child(action("tb-new-branch", "git-branch-plus", "Branch", 0, format!("New branch ({})", key_hint("branch.create", cx)).into(), false, room, cx).on_click(move |_, w, cx| crate::dialogs::branch_dialog(&pb, None, w, cx)))
        .child(action("tb-start", "sprout", "Start", 0, format!("Start work on a new branch ({})", key_hint("branch.start", cx)).into(), false, room, cx).on_click(move |_, w, cx| crate::dialogs::start_work_dialog(&ps, w, cx)))
        .child(action("tb-stash", "archive", "Stash", 0, format!("Stash your changes ({})", key_hint("stash.push", cx)).into(), busy, room, cx).on_click(move |_, w, cx| crate::dialogs::stash_dialog(&pst, w, cx)));

    let undo = history.as_ref().and_then(|h| h.undo.first()).map(|e| e.label.clone());
    let redo = history.as_ref().and_then(|h| h.redo.first()).map(|e| e.label.clone());
    let (pu, pr, ph) = (project.clone(), project.clone(), project.clone());
    let undo_tip: SharedString = match &undo {
        Some(l) => format!("Undo {l}").into(),
        None => "Nothing to undo".into(),
    };
    let redo_tip: SharedString = match &redo {
        Some(l) => format!("Redo {l}").into(),
        None => "Nothing to redo".into(),
    };
    let history_button = Button::new("tb-history")
        .icon(Icon::new(Lucide("history")).size(u(16.)))
        .ghost()
        .h(u(32.))
        .w(u(32.))
        .tooltip("Undo history")
        .dropdown_menu(move |menu: PopupMenu, _, cx| history_menu(menu, &ph, cx));

    bar.child(h_flex().flex_1().flex_basis(px(0.)).min_w_0().child(repo_block))
        .child(actions)
        .child(
            right
                .child(icon_button("tb-undo", "undo-2", undo_tip, undo.is_none() || busy, cx).when(undo.is_some(), |el| el.on_click(move |_, _, cx| ops::undo(&pu, cx))))
                .child(icon_button("tb-redo", "redo-2", redo_tip, redo.is_none() || busy, cx).when(redo.is_some(), |el| el.on_click(move |_, _, cx| ops::redo(&pr, cx))))
                .child(history_button)
                .child(vsep(cx))
                .child(settings_button(cx))
                .child(profile_menu(app, room, cx)),
        )
}

fn settings_button(cx: &App) -> impl IntoElement {
    icon_button("tb-settings", "settings", format!("Settings ({})", key_hint("repo.settings", cx)).into(), false, cx).on_click(dispatch(Box::new(OpenSettings)))
}

fn history_menu(menu: PopupMenu, project: &Entity<crate::project::Project>, cx: &App) -> PopupMenu {
    let p = project.read(cx);
    let h = p.history.clone();
    let mut menu = shell_menu::menu(menu).min_w(px(320.)).max_h(px(560.)).scrollable(true);
    let undo = h.as_ref().map(|h| h.undo.clone()).unwrap_or_default();
    let redo = h.as_ref().map(|h| h.redo.clone()).unwrap_or_default();
    let (p1, p2) = (project.clone(), project.clone());
    menu = menu
        .item(
            shell_menu::item(undo.first().map(|e| format!("Undo {}", e.label)).unwrap_or_else(|| "Nothing to undo".into()))
                .icon(Icon::new(Lucide("undo-2")))
                .disabled(undo.first().is_none_or(|e| e.unavailable.is_some()))
                .on_click(move |_, _, cx| ops::undo(&p1, cx)),
        )
        .item(
            shell_menu::item(redo.first().map(|e| format!("Redo {}", e.label)).unwrap_or_else(|| "Nothing to redo".into()))
                .icon(Icon::new(Lucide("redo-2")))
                .disabled(redo.is_empty())
                .on_click(move |_, _, cx| ops::redo(&p2, cx)),
        );
    if undo.len() > 1 {
        menu = menu.separator().label("Undo back to");
        for e in undo.iter().skip(1).take(14).filter(|e| e.unavailable.is_none()) {
            let id = e.id;
            let pj = project.clone();
            let label = format!("{}  ·  {}", e.label, crate::shell_widgets::ago(e.at));
            menu = menu.item(shell_menu::item(label).on_click(move |_, _, cx| ops::undo_step(&pj, id, cx)));
        }
    }
    // Steps that can no longer be undone (their saved copy is gone): take them off the history.
    let stuck: Vec<_> = undo.iter().take(15).filter(|e| e.unavailable.is_some()).collect();
    if !stuck.is_empty() {
        menu = menu.separator().label("Can no longer be undone");
        for e in stuck {
            let id = e.id;
            let pj = project.clone();
            let why = e.unavailable.clone().unwrap_or_default();
            menu = menu.item(shell_menu::item(format!("Forget {}  ·  {why}", e.label)).icon(Icon::new(Lucide("eraser"))).on_click(move |_, _, cx| ops::forget_step(&pj, id, cx)));
        }
    }
    let (p3, p4) = (project.clone(), project.clone());
    menu.separator()
        .item(shell_menu::item("Recover dropped stashes…").icon(Icon::new(Lucide("archive-restore"))).on_click(move |_, w, cx| crate::dialogs::lost_stashes_dialog(&p3, w, cx)))
        .item(shell_menu::item("Earlier moments (reflog)…").icon(Icon::new(Lucide("history"))).on_click(move |_, w, cx| crate::dialogs::reflog_dialog(&p4, w, cx)))
}

fn profile_menu(app: &GitnoobApp, room: Room, cx: &mut Context<GitnoobApp>) -> impl IntoElement {
    let config = state::config(cx).clone();
    let profile = config.active().cloned();
    let name: SharedString = profile.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| "No profile".into()).into();
    let weak = cx.entity().downgrade();
    let update = app.update.as_ref().map(|u| u.version.clone());
    let has_update = update.is_some();
    let c = ui(cx);
    let tip = name.clone();
    Button::new("tb-profile")
        .icon(Icon::new(Lucide("circle-user")).size(u(16.)))
        .when(room.profile_name, |b| b.child(div().max_w(u(120.)).truncate().child(name)))
        .when(!room.profile_name, |b| b.tooltip(format!("Profile: {tip}")))
        .ghost()
        .h(u(32.))
        .min_w(u(32.))
        .flex_none()
        .when(has_update, |b| b.child(div().size(u(6.)).rounded_full().bg(c.accent)))
        .dropdown_menu(move |menu: PopupMenu, _, _| {
            let mut menu = shell_menu::menu(menu).min_w(px(280.));
            if let Some(p) = &profile {
                let forge = match p.forge {
                    gitnoob_core::config::ForgeKind::GitHub => "GitHub",
                    gitnoob_core::config::ForgeKind::GitLab => "GitLab",
                    gitnoob_core::config::ForgeKind::None => "No forge",
                };
                menu = menu.label(format!("{} · {forge}{}", p.name, if p.host.is_empty() { String::new() } else { format!(" · {}", p.host) }));
                menu = menu.label(format!(
                    "Commits as {}",
                    match (&p.git_name, &p.git_email) {
                        (Some(n), Some(e)) => format!("{n} <{e}>"),
                        (Some(n), None) => n.clone(),
                        _ => "your git config".into(),
                    }
                ));
                menu = menu.separator();
            }
            menu = menu.label("Switch profile");
            for cand in &config.profiles {
                let id = cand.id.clone();
                let w = weak.clone();
                let active = profile.as_ref().is_some_and(|p| p.id == cand.id);
                menu = menu.item(shell_menu::item(cand.name.clone()).checked(active).on_click(move |_, window, cx| {
                    if !active {
                        w.update(cx, |this, cx| this.switch_profile(id.clone(), window, cx)).ok();
                    }
                }));
            }
            menu = menu
                .separator()
                .item(shell_menu::item("Manage profiles…").icon(Icon::new(Lucide("user-cog"))).on_click(|_, w, cx| crate::settings_view::open(Some("profiles"), w, cx)))
                .item(shell_menu::item("AI settings…").icon(Icon::new(Lucide("sparkles"))).on_click(|_, w, cx| crate::settings_view::open(Some("ai"), w, cx)))
                .item(shell_menu::item("Settings").icon(Icon::new(Lucide("settings"))).keys("⌘,").on_click(|_, w, cx| crate::settings_view::open(None, w, cx)));
            if let Some(v) = &update {
                menu = menu.separator().item(shell_menu::item(format!("Update to {v}…")).icon(Icon::new(Lucide("download"))).on_click(|_, w, cx| {
                    crate::settings_view::open(Some("updates"), w, cx)
                }));
            }
            menu
        })
}

// ---------------------------------------------------------------------------------- status bar

pub fn status_bar(app: &GitnoobApp, cx: &mut Context<GitnoobApp>) -> impl IntoElement {
    let c = ui(cx);
    let project = app.active_project();
    let last = app.activity.read(cx).last_line();
    // Left keeps its natural width (clipped, never drawn over its neighbours); the last-command
    // box gives way first when the bar is short of room.
    let mut left = h_flex().gap(u(14.)).min_w_0().flex_shrink(1.).overflow_hidden();
    let mut right = h_flex().gap(u(14.)).flex_none();
    if let Some(project) = &project {
        let p = project.read(cx);
        if let Some(info) = &p.info {
            let head = p.refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.is_head));
            left = left.child(
                h_flex()
                    .flex_none()
                    .gap(u(6.))
                    .child(Icon::new(Lucide("git-branch")).size(u(13.)).text_color(c.placeholder))
                    .child(div().truncate().max_w(u(220.)).child(info.head.clone()))
                    .when_some(head, |el, h| {
                        el.when(h.ahead > 0, |el| el.child(format!("↑{}", h.ahead)))
                            .when(h.behind > 0, |el| el.child(format!("↓{}", h.behind)))
                            .when_some(h.upstream.clone(), |el, u_| el.child(div().text_color(c.placeholder).child(format!("→ {u_}"))))
                    }),
            );
        }
        if let Some(label) = p.busy.first() {
            left = left.child(h_flex().flex_none().gap(u(6.)).text_color(c.match_fg).child(Icon::new(Lucide("loader")).size(u(13.))).child(label.clone()));
        }
        if let Some(ip) = &p.in_progress {
            let what = if ip.merging {
                Some("Merging")
            } else if ip.rebasing {
                Some("Rebasing")
            } else if ip.cherry_picking {
                Some("Cherry-picking")
            } else if ip.reverting {
                Some("Reverting")
            } else {
                None
            };
            if let Some(what) = what {
                let (pa, pb) = (project.clone(), project.clone());
                let rebasing = ip.rebasing;
                let merging = ip.merging;
                left = left.child(
                    h_flex()
                        .flex_none()
                        .gap(u(8.))
                        .text_color(c.warning)
                        .child(Icon::new(IconName::TriangleAlert).size(u(13.)))
                        .child(what)
                        .when(rebasing, |el| {
                            let pc = pa.clone();
                            el.child(link("sb-continue", "Continue", cx).on_click(move |_, _, cx| ops::continue_rebase(&pc, cx)))
                        })
                        .when(!rebasing && !merging, |el| {
                            let pc = pa.clone();
                            el.child(link("sb-seq-continue", "Continue", cx).on_click(move |_, _, cx| ops::sequence(&pc, "continue", cx)))
                        })
                        .child(link("sb-abort", "Abort", cx).on_click(move |_, window, cx| {
                            let p = pb.read(cx).in_progress.clone();
                            match p {
                                Some(ip) if ip.rebasing => ops::abort_rebase(&pb, window, cx),
                                Some(ip) if ip.merging => ops::abort_merge(&pb, window, cx),
                                _ => ops::sequence(&pb, "abort", cx),
                            }
                        })),
                );
            }
        }
        if let Some(s) = &p.status {
            let conflicts = s.conflicted.len();
            if conflicts > 0 {
                let first = s.conflicted[0].clone();
                let pj = project.clone();
                let (pd, all) = (project.clone(), s.conflicted.clone());
                right = right
                    .child(
                        link("sb-conflicts", &format!("{conflicts} conflicted"), cx)
                            .text_color(c.danger)
                            .on_click(move |_, _, cx| pj.update(cx, |p, cx| p.open(crate::views::CenterItem::Conflict { path: first.clone() }, cx))),
                    )
                    .child(link("sb-conflicts-discard", "Throw away…", cx).on_click(move |_, window, cx| crate::conflict_dialogs::open_discard(pd.clone(), all.clone(), window, cx)));
            }
            right = right.child(format!("{} staged · {} changed", s.staged.len(), s.unstaged.len()));
        }
        if let Some(err) = &p.error {
            left = left.child(div().min_w_0().text_color(c.danger).truncate().child(err.clone()));
        }
    }
    if let Some(u_) = &app.update {
        right = right.child(link("sb-update", &format!("Update {} available", u_.version), cx).text_color(c.match_fg).on_click(|_, w, cx| crate::settings_view::open(Some("updates"), w, cx)));
    }
    let log_open = app.log_open;
    h_flex()
        .h(u(28.))
        .flex_none()
        .px(u(12.))
        .gap(u(16.))
        .bg(c.status_bar)
        .border_t_1()
        .border_color(c.border)
        .text_size(u(12.5))
        .text_color(c.muted)
        .child(left)
        .child(div().flex_1())
        .child(
            h_flex()
                .id("sb-last")
                .min_w_0()
                .flex_shrink(100.)
                .max_w(u(520.))
                .gap(u(6.))
                .px(u(6.))
                .h(u(22.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(c.hover))
                .when(log_open, |el| el.bg(c.selected))
                .child(Icon::new(Lucide("square-terminal")).size(u(13.)).text_color(c.placeholder))
                .child(div().truncate().font_family(cx.theme().mono_font_family.clone()).text_size(u(12.)).child(last.unwrap_or_else(|| "git".into())))
                .tooltip(|window, cx| Tooltip::new("Git commands the app ran · run your own").build(window, cx))
                .on_click(|_, w, cx| w.dispatch_action(Box::new(ToggleActivityLog), cx)),
        )
        .child(right)
}

fn link(id: &'static str, label: &str, cx: &App) -> Stateful<Div> {
    let c = ui(cx);
    div().id(id).cursor_pointer().text_color(c.text).hover(|s| s.underline()).child(label.to_string())
}
