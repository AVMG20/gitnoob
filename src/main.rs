mod actions;
mod activity_log;
mod app;
mod assets;
mod center;
mod avatar;
mod blame;
mod changes;
mod changes_list;
mod commit_details;
mod code_nav;
mod diff_find;
mod diff_model;
mod diff_style;
mod diff_view;
mod editor;
mod editor_keys;
mod editor_lang;
mod file_tab;
mod graph;
mod graph_util;
mod image_view;
mod conflict_dialogs;
mod conflict_grid;
mod conflict_view;
mod dialogs;
mod file_icons;
mod file_tree;
mod file_tree_history;
mod finder;
mod home_view;
mod nudges;
mod ops;
mod picker;
mod project;
mod rebase_view;
mod markdown;
mod review_conversation;
mod review_dialogs;
mod review_files;
mod review_fixture;
mod review_model;
mod review_store;
mod review_view;
mod rewrite_dialogs;
mod row_pinned;
mod review_ui;
mod right_panel;
mod scratch;
mod screenshot;
mod search_view;
mod settings_view;
#[cfg(debug_assertions)]
mod shell_debug;
mod shell_dialogs;
mod shell_forge;
mod shell_fuzzy;
mod shell_menu;
mod shell_store;
mod shell_toasts;
mod shell_welcome;
mod shell_widgets;
mod shortcuts;
mod sidebar;
mod state;
mod theme;
mod title_bar;
mod views;

use gpui::*;
use gpui_component::{Root, TitleBar};

fn main() {
    gpui_platform::application().with_assets(assets::Assets).run(|cx: &mut App| {
        gpui_component::init(cx);
        state::init(cx);
        shell_store::init(cx);
        theme::init(cx);
        shell_toasts::init(cx);
        scratch::init(cx);
        actions::init(cx);
        app::init(cx);

        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let options = WindowOptions {
            window_bounds: Some(app::restore_window_bounds(cx)),
            window_min_size: Some(size(px(900.), px(560.))),
            titlebar: Some(TitlebarOptions {
                title: Some("gitnoob".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(13.))),
            }),
            app_id: Some("dev.gitnoob.app".into()),
            ..TitleBar::window_options()
        };
        let window = cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| app::GitnoobApp::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        });
        screenshot::after_open(window, cx);
        // A screenshot run stays behind: it must not catch what is being typed elsewhere.
        if std::env::var_os("GITNOOB_SCREENSHOT").is_none() {
            cx.activate(true);
        }
    });
}
