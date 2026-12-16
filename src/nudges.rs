//! The quiet offers the window makes on its own, ported from `useForgeNudges.ts`: the profile a
//! repository's remote belongs to, the commit identity it would use, and a pull request after a
//! branch's first push. Each is a toast with buttons; nothing changes without a click (except
//! `profile_match = "switch"`, which the user chose).
use crate::project::{Project, Refresh};
use crate::shell_toasts;
use crate::state;
use crate::views::Notice;
use gitnoob_core::commands as cmd;
use gpui::*;
use std::rc::Rc;

/// When a repository opens: is it on the forge its profile is for, then which identity commits.
pub fn after_open(project: &Entity<Project>, cx: &mut App) {
    let setting = state::config(cx).global.profile_match.clone();
    let path = project.read(cx).root.to_string_lossy().into_owned();
    let task = project.read(cx).call(cx, |s| Ok(cmd::profile_match(s)));
    let weak = project.downgrade();
    cx.spawn(async move |cx| {
        let Ok(found) = task.await else { return };
        cx.update(|cx| {
            let Some(project) = weak.upgrade() else { return };
            if !found.fits && found.best.len() == 1 && setting != "off" {
                let choice = found.best[0].clone();
                if setting == "switch" {
                    use_profile(&project, path, choice.id, choice.name, cx);
                    return;
                }
                let host = found.host.clone().unwrap_or_default();
                let using = found.using.as_ref().map(|u| u.name.clone()).unwrap_or_else(|| "active".into());
                let (p, label) = (project.downgrade(), format!("Use {}", choice.name));
                let title = format!("Use the {} profile here? This repository is on {host}, which the {using} profile is not for.", choice.name);
                shell_toasts::offer(
                    cx,
                    title,
                    vec![
                        (
                            label.as_str(),
                            Rc::new(move |_, cx: &mut App| {
                                if let Some(project) = p.upgrade() {
                                    use_profile(&project, path.clone(), choice.id.clone(), choice.name.clone(), cx);
                                }
                            }),
                        ),
                        ("Not now", Rc::new(|_, _| {})),
                    ],
                );
                return;
            }
            ask_about_identity(&project, cx);
        });
    })
    .detach();
}

fn use_profile(project: &Entity<Project>, path: String, id: String, name: String, cx: &mut App) {
    let task = project.read(cx).call(cx, move |s| cmd::repo_profile_set(s, path, Some(id)));
    let weak = project.downgrade();
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            state::reload_config(cx);
            let Some(project) = weak.upgrade() else { return };
            match result {
                Ok(_) => {
                    shell_toasts::success(cx, format!("This repository now uses the {name} profile"));
                    ask_about_identity(&project, cx);
                    project.update(cx, |p, cx| p.refresh(Refresh::ALL, cx));
                }
                Err(e) => shell_toasts::error(cx, "Could not switch the profile", e),
            }
        });
    })
    .detach();
}

/// Asks before a repository's own commit address is replaced by the profile's.
pub fn ask_about_identity(project: &Entity<Project>, cx: &mut App) {
    let task = project.read(cx).call(cx, cmd::identity_check);
    let weak = project.downgrade();
    cx.spawn(async move |cx| {
        let Ok(found) = task.await else { return };
        if !found.fits || !found.differs {
            return;
        }
        let (Some(email), Some(local)) = (found.email.clone(), found.local_email.clone()) else { return };
        cx.update(|cx| {
            let p = weak.clone();
            let profile = found.profile.clone().unwrap_or_default();
            let title = format!("Commit here as {email}? This repository commits as {local}; the {profile} profile says {email}.");
            let keep = format!("Keep {local}");
            shell_toasts::offer(
                cx,
                title,
                vec![
                    (
                        "Use the profile’s",
                        Rc::new(move |_, cx: &mut App| {
                            let Some(project) = p.upgrade() else { return };
                            project.update(cx, |p, cx| {
                                p.op(
                                    "Setting the identity…",
                                    |s| cmd::apply_identity(s, Some(true)),
                                    |p, res, cx| {
                                        if let Ok(Some(said)) = res {
                                            p.notify(Notice::info(said), cx);
                                        }
                                    },
                                    cx,
                                )
                            });
                        }),
                    ),
                    (keep.as_str(), Rc::new(|_, _| {})),
                ],
            );
        });
    })
    .detach();
}

/// After a branch's first push (`set_upstream`), offers to open a pull request for it. Not for
/// the trunk, not when one is already open, not without a forge token, not when turned off.
pub fn after_push(project: &Entity<Project>, branch: String, set_upstream: bool, cx: &mut App) {
    if !set_upstream || branch.is_empty() || !state::config(cx).global.offer_review_after_push {
        return;
    }
    let b = branch.clone();
    let task = project.read(cx).call(cx, move |s| {
        let status = cmd::forge_status(s)?;
        if !status.has_token || status.slug.is_none() {
            return Ok(None);
        }
        let trunk = cmd::trunk_branch(s).name.unwrap_or_default();
        let trunk = trunk.rsplit_once('/').map(|(_, t)| t.to_string()).unwrap_or(trunk);
        if b == trunk || b == "main" || b == "master" {
            return Ok(None);
        }
        let reviews = cmd::forge_reviews(s).unwrap_or_default();
        if reviews.iter().any(|r| r.source_branch == b) {
            return Ok(None);
        }
        let label = match status.kind {
            gitnoob_core::config::ForgeKind::GitLab => "merge request",
            _ => "pull request",
        };
        Ok(Some(label))
    });
    let weak = project.downgrade();
    cx.spawn(async move |cx| {
        let Ok(Some(label)) = task.await else { return };
        cx.update(|cx| {
            let p = weak.clone();
            let open = format!("Open {label}");
            shell_toasts::offer(
                cx,
                format!("Open a {label} for {branch}?"),
                vec![
                    (
                        open.as_str(),
                        Rc::new(move |window, cx: &mut App| {
                            if let Some(project) = p.upgrade() {
                                crate::ops::create_review(&project, Some(branch.clone()), window, cx);
                            }
                        }),
                    ),
                    ("Not now", Rc::new(|_, _| {})),
                ],
            );
        });
    })
    .detach();
}
