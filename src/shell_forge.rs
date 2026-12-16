//! Forge nudges (ForgeWatch / useForgeNudges): watches the checks and reviews of your own pull
//! requests in the active repository and says when checks pass or fail, or a review approves
//! or asks for changes (toast, plus a macOS notification when the window is in the
//! background). Polls every two minutes, only with a forge token and the setting on.
//! OWNER: shell agent.
use crate::shell_toasts::{self, ToastAction};
use crate::state;
use crate::views::{CenterItem, Notice};
use gitnoob_core::commands as cmd;
use gpui::*;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(120);

#[derive(Clone, PartialEq)]
struct Standing {
    title: String,
    checks: Option<String>,
    review: Option<String>,
}

struct Watch {
    _task: Task<()>,
}
impl Global for Watch {}

pub fn start(cx: &mut App) {
    if std::env::var_os("GITNOOB_SCREENSHOT").is_some() {
        return;
    }
    let task = cx.spawn(async move |cx| {
        let mut before: HashMap<(String, i64), Standing> = HashMap::new();
        loop {
            cx.background_executor().timer(Duration::from_secs(30)).await;
            let job = cx.update(|cx: &mut App| -> Option<(std::path::PathBuf, WeakEntity<crate::project::Project>, Task<Result<Option<(Option<String>, Vec<gitnoob_core::forge::Review>)>, String>>)> {
                if !state::config(cx).global.check_notifications {
                    return None;
                }
                let project = crate::app::active_project(cx)?;
                let root = project.read(cx).root.clone();
                let task = project.read(cx).call(cx, |s| {
                    let st = cmd::forge_status(s)?;
                    if st.kind == gitnoob_core::config::ForgeKind::None || !st.has_token {
                        return Ok(None);
                    }
                    let me = cmd::forge_me(s).ok().map(|u| u.login);
                    Ok(Some((me, cmd::forge_reviews(s)?)))
                });
                Some((root, project.downgrade(), task))
            });
            if let Some((root, project, task)) = job
                && let Ok(Some((Some(me), reviews))) = task.await
            {
                let key = root.to_string_lossy().into_owned();
                let mut changes = Vec::new();
                for r in reviews.iter().filter(|r| r.author == me) {
                    let now = Standing { title: r.title.clone(), checks: r.checks.clone(), review: r.review_state.clone() };
                    if let Some(was) = before.get(&(key.clone(), r.number)) {
                        if was.checks.as_deref() == Some("pending") && now.checks.as_deref() == Some("success") {
                            changes.push((r.number, now.title.clone(), "Checks passed", false));
                        } else if was.checks.as_deref() != Some("failure") && now.checks.as_deref() == Some("failure") {
                            changes.push((r.number, now.title.clone(), "Checks failed", true));
                        }
                        if was.review != now.review {
                            match now.review.as_deref() {
                                Some("approved") => changes.push((r.number, now.title.clone(), "Approved", false)),
                                Some("changes_requested") => changes.push((r.number, now.title.clone(), "Changes requested", true)),
                                _ => {}
                            }
                        }
                    }
                    before.insert((key.clone(), r.number), now);
                }
                if !changes.is_empty() {
                    cx.update(|cx| {
                        for (number, title, text, bad) in changes {
                            // "#12" on GitHub, "!12" on GitLab.
                            let r = project.upgrade().map(|p| p.read(cx).review_ref(number)).unwrap_or_else(|| format!("#{number}"));
                            let mut n = if bad { Notice::warning(format!("{r} {text}")) } else { Notice::success(format!("{r} {text}")) };
                            n.detail = Some(title.clone().into());
                            let p = project.clone();
                            let open: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |_, cx| {
                                if let Some(p) = p.upgrade() {
                                    p.update(cx, |p, cx| p.open(CenterItem::Review { number: number as u64 }, cx));
                                }
                            });
                            shell_toasts::show_with(cx, n, None, vec![ToastAction { label: "Open".into(), run: open }]);
                            if !cx.active_window().is_some_and(|w| w.update(cx, |_, w, _| w.is_window_active()).unwrap_or(false)) {
                                notify_system(&format!("{r} {text}"), &title);
                            }
                        }
                    });
                }
            }
            cx.background_executor().timer(EVERY).await;
        }
    });
    cx.set_global(Watch { _task: task });
}

/// The forge or profile changed: forget what was seen and start over.
pub fn restart(cx: &mut App) {
    start(cx);
}

/// A macOS notification through osascript (no extra crate); quiet elsewhere.
fn notify_system(title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("display notification \"{}\" with title \"gitnoob\" subtitle \"{}\"", esc(body), esc(title));
        // Waited for on a thread of its own, so no finished osascript is left as a zombie.
        std::thread::spawn(move || {
            let _ = std::process::Command::new("osascript").arg("-e").arg(script).status();
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (title, body);
}
