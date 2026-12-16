//! Welcome pane (no repository yet): open, clone, create, and the recent ones.
//! OWNER: shell agent.
use crate::actions::*;
use crate::assets::Lucide;
use crate::shell_widgets::keycap;
use crate::shortcuts::hint as key_hint;
use crate::theme::{u, ui};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{Icon, h_flex, v_flex};

pub fn has_recents(cx: &App) -> bool {
    crate::state::config(cx).active().is_some_and(|p| !p.recents.is_empty() || !p.projects.is_empty())
}

pub fn render(cx: &App) -> impl IntoElement {
    let c = ui(cx);
    let row = |id: &'static str, icon: &'static str, label: &'static str, keys: String, action: Box<dyn Action>| {
        h_flex()
            .id(id)
            .w(u(360.))
            .h(u(40.))
            .px(u(14.))
            .gap(u(12.))
            .rounded(px(6.))
            .border_1()
            .border_color(c.border)
            .bg(c.sidebar)
            .cursor_pointer()
            .text_size(u(14.))
            .hover(|s| s.bg(c.hover))
            .child(Icon::new(Lucide(icon)).size(u(16.)).text_color(c.muted))
            .child(div().flex_1().child(label))
            .when(!keys.is_empty(), |el| el.child(keycap(keys, cx)))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
    };
    let profile = crate::state::config(cx).active().map(|p| p.name.clone());
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap(u(10.))
        .bg(c.bg)
        .child(Icon::new(Lucide("git-graph")).size(u(36.)).text_color(c.placeholder).mb(u(6.)))
        .child(div().text_size(u(22.)).font_weight(FontWeight::SEMIBOLD).child("gitnoob"))
        .child(div().mb(u(18.)).text_size(u(14.)).text_color(c.muted).child(match profile {
            Some(p) => format!("Working as {p}. Open a repository to start."),
            None => "Open a repository to start.".into(),
        }))
        .child(row("w-open", "folder-open", "Open a repository…", key_hint("project.open", cx), Box::new(OpenRepository)))
        .child(row("w-clone", "cloud-download", "Clone a repository…", String::new(), Box::new(CloneRepository)))
        .child(row("w-init", "folder-plus", "New repository…", String::new(), Box::new(InitRepository)))
        .child(row("w-settings", "user-cog", "Profiles and settings", key_hint("repo.settings", cx), Box::new(OpenSettings)))
        .child(div().mt(u(14.)).text_size(u(12.5)).text_color(c.placeholder).child("Or drop a folder path on the command line: gitnoob ~/code/repo"))
}
