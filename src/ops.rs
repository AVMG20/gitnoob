//! Common git operations with their confirmations, shared by the sidebar, graph, title bar,
//! palette and menus. OWNER: shell agent.
//!
//! Every function takes the project entity and runs through `Project::op` (busy label, error
//! toast, refresh). Results that need a decision (diverged checkout, rejected push, conflicts)
//! open a dialog in the active window.
use crate::project::Project;
use crate::shell_dialogs::{Prompt, choose, confirm, prompt};
use crate::shell_toasts::{self, ToastAction};
use crate::state;
use crate::views::{CenterItem, DragBranch, DragCommit, Notice};
use gitnoob_core::commands as cmd;
use gitnoob_core::git_cmd::CmdOutput;
use gitnoob_core::remote::MergeOutcome;
use gpui::*;
use std::rc::Rc;

/// What a drop on a branch means.
#[derive(Clone, Debug)]
pub enum Dropped {
    Branch(DragBranch),
    Commit(DragCommit),
    /// A stash (index, message).
    Stash(usize, String),
}

// ------------------------------------------------------------------------------------ helpers

/// Runs `f` with the active window (dialogs opened from a background result).
pub fn with_window(cx: &mut App, f: impl FnOnce(&mut Window, &mut App) + 'static) {
    cx.defer(move |cx| {
        let Some(handle) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
        handle.update(cx, |_, window, cx| f(window, cx)).ok();
    });
}

fn busy_note(project: &Entity<Project>, cx: &mut App) -> bool {
    if project.read(cx).is_busy() {
        shell_toasts::info(cx, "Wait for the git command that is running to finish");
        return true;
    }
    false
}

/// A changing op whose result is a message: toasts it (first line) when non-empty.
pub fn run_msg(
    project: &Entity<Project>,
    label: &str,
    cx: &mut App,
    f: impl FnOnce(&gitnoob_core::state::AppState) -> Result<String, String> + Send + 'static,
) {
    let label = SharedString::from(format!("{label}…"));
    project.update(cx, |p, cx| {
        p.op(label, f, |p, res, cx| {
            if let Ok(msg) = res {
                let msg = msg.trim();
                if !msg.is_empty() {
                    let first = msg.lines().next().unwrap_or(msg).to_string();
                    let rest = msg.lines().skip(1).collect::<Vec<_>>().join("\n");
                    let notice = if rest.trim().is_empty() { Notice::info(first) } else { Notice::info(first).detail(rest) };
                    p.notify(notice, cx);
                }
            }
        }, cx)
    });
}

trait NoticeExt {
    fn detail(self, d: impl Into<SharedString>) -> Self;
}
impl NoticeExt for Notice {
    fn detail(mut self, d: impl Into<SharedString>) -> Self {
        self.detail = Some(d.into());
        self
    }
}

/// Shows a merge / rebase / pull outcome; conflicts open the resolver on the first file.
fn show_outcome(p: &mut Project, title: &str, out: &MergeOutcome, cx: &mut Context<Project>) {
    if out.ok {
        let msg = out.message.trim();
        p.notify(Notice::success(if msg.is_empty() { title.to_string() } else { format!("{title}: {}", first_line(msg)) }), cx);
    } else if let Some(first) = out.conflicts.first() {
        let n = out.conflicts.len();
        p.notify(Notice::warning(format!("{title}: {n} file{} to resolve", if n == 1 { "" } else { "s" })), cx);
        p.open(CenterItem::Conflict { path: first.clone() }, cx);
    } else {
        p.notify(Notice::error(format!("{title} stopped"), out.message.clone()), cx);
    }
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or(s)
}

/// Reports a CLI run (fetch, push): error toast with git's own words when it failed.
fn report(p: &mut Project, title: &str, out: &CmdOutput, cx: &mut Context<Project>) -> bool {
    if out.ok {
        return true;
    }
    let text = format!("{}\n{}", out.stdout.trim(), out.stderr.trim()).trim().to_string();
    p.notify(Notice::error(format!("{title} failed"), text), cx);
    false
}

fn rejected_for_being_behind(out: &CmdOutput) -> bool {
    let t = format!("{}\n{}", out.stdout, out.stderr);
    !out.ok && t.contains("rejected") && (t.contains("non-fast-forward") || t.contains("fetch first") || t.contains("stale info"))
}

// ------------------------------------------------------------------------------------ sync

/// Fetches every remote (or `remote`), then keeps the trunk current and looks for branches to
/// tidy, as the settings ask.
pub fn fetch(project: &Entity<Project>, remote: Option<String>, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let g = state::config(cx).global.clone();
    let asked = remote.clone();
    project.update(cx, |p, cx| {
        p.op(
            "Fetching…",
            move |s| {
                let out = cmd::fetch(s, remote)?;
                let moved = if g.keep_trunk_current { cmd::keep_trunk_current(s).ok().flatten() } else { None };
                let tidy = if g.suggest_tidy { cmd::tidy_candidates(s).unwrap_or_default() } else { Vec::new() };
                Ok((out, moved, tidy))
            },
            move |p, res, cx| {
                let Ok((out, moved, tidy)) = res else { return };
                p.last_fetch = Some(now());
                p.load_reviews(cx);
                if !report(p, "Fetch", &out, cx) {
                    offer_drop_dead_remotes(&out, asked.clone(), cx);
                }
                if let Some(m) = moved
                    && m.commits > 0
                {
                    p.notify(
                        Notice::info(format!("{} moved up {} commit{} to {}", m.branch, m.commits, if m.commits == 1 { "" } else { "s" }, m.upstream)),
                        cx,
                    );
                }
                p.tidy = std::sync::Arc::new(tidy);
            },
            cx,
        )
    });
}

/// Fetch quietly in the background (auto fetch on open / every N minutes): no toast on success.
pub fn fetch_quietly(project: &Entity<Project>, cx: &mut App) {
    if project.read(cx).is_busy() {
        return;
    }
    let g = state::config(cx).global.clone();
    let task = project.read(cx).call(cx, move |s| {
        let out = cmd::fetch_primary(s)?;
        let moved = if g.keep_trunk_current { cmd::keep_trunk_current(s).ok().flatten() } else { None };
        let tidy = if g.suggest_tidy { cmd::tidy_candidates(s).unwrap_or_default() } else { Vec::new() };
        Ok((out, moved, tidy))
    });
    let project = project.downgrade();
    cx.spawn(async move |cx| {
        let res = task.await;
        project
            .update(cx, |p, cx| {
                p.last_fetch = Some(now());
                p.load_reviews(cx);
                if let Ok((_, moved, tidy)) = res {
                    if let Some(m) = moved
                        && m.commits > 0
                        && state::config(cx).global.announce_remote_moves
                    {
                        p.notify(Notice::info(format!("{} moved up {} commit{}", m.branch, m.commits, if m.commits == 1 { "" } else { "s" })), cx);
                    }
                    p.tidy = std::sync::Arc::new(tidy);
                }
                p.refresh(crate::project::Refresh::ALL, cx);
            })
            .ok();
    })
    .detach();
}

/// The remotes a failed fetch names: `git fetch --all` says "could not fetch <name>" for each
/// one it could not reach; a fetch of one remote names it only in its "fatal:" line, so that
/// one is passed in.
fn failed_remotes(text: &str, asked: Option<String>) -> Vec<String> {
    let mut dead: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some(at) = line.to_lowercase().find("could not fetch ") {
            let name = line[at + 16..].split_whitespace().next().unwrap_or("").trim_matches('\'').to_string();
            if !name.is_empty() && !dead.contains(&name) {
                dead.push(name);
            }
        }
    }
    if let Some(a) = asked
        && !text.trim().is_empty()
        && !dead.contains(&a)
    {
        dead.push(a);
    }
    dead
}

/// A fetch failed on a remote this app added to check out somebody's review: offers to remove
/// it (a fork deleted after its pull request was merged looks exactly like this).
fn offer_drop_dead_remotes(out: &CmdOutput, asked: Option<String>, cx: &mut Context<Project>) {
    let named = failed_remotes(&format!("{}\n{}", out.stdout, out.stderr), asked);
    if named.is_empty() {
        return;
    }
    let task = cx.entity().read(cx).call(cx, |s| Ok(cmd::review_remotes(s)));
    cx.spawn(async move |this, cx| {
        let ours = task.await.unwrap_or_default();
        for remote in named.into_iter().filter(|n| ours.contains(n)) {
            let weak = this.clone();
            cx.update(|cx| {
                let r = remote.clone();
                let run: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |_, cx| {
                    if let Some(p) = weak.upgrade() {
                        let r = r.clone();
                        run_msg(&p, "Remove remote", cx, move |s| cmd::remote_remove(s, r));
                    }
                });
                shell_toasts::offer(cx, format!("{remote} did not answer. It was added to check out a review."), vec![(&format!("Remove {remote}"), run)]);
            });
        }
    })
    .detach();
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Pull into the current branch (auto-stashing open work). `rebase` None = the repo's setting.
pub fn pull(project: &Entity<Project>, rebase: Option<bool>, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    project.update(cx, |p, cx| {
        p.op("Pulling…", move |s| cmd::pull(s, rebase), |p, res, cx| {
            if let Ok(out) = res {
                show_outcome(p, "Pull", &out, cx);
            }
        }, cx)
    });
}

/// Pull a branch that is not checked out (fast-forward) or the current one.
pub fn pull_branch(project: &Entity<Project>, branch: String, rebase: Option<bool>, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let title = format!("Pull {branch}");
    project.update(cx, |p, cx| {
        p.op("Pulling…", move |s| cmd::pull_branch(s, branch, rebase), move |p, res, cx| {
            if let Ok(out) = res {
                show_outcome(p, &title, &out, cx);
            }
        }, cx)
    });
}

/// Push the current branch (title bar / ⌘⇧P).
pub fn push_current(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let p = project.read(cx);
    let Some(head) = p.refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.is_head).cloned()) else {
        shell_toasts::info(cx, "Nothing to push: HEAD is not on a branch");
        return;
    };
    request_push(project, head.name.clone(), head.upstream.is_none(), false, window, cx);
}

/// Pushes `branch`, asking first for a branch whose upstream was deleted (its review merged?)
/// and, when the setting says so, for a push straight to the main branch.
pub fn request_push(project: &Entity<Project>, branch: String, set_upstream: bool, recreate: bool, window: &mut Window, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let p = project.read(cx);
    let local = p.refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.name == branch).cloned());
    if !recreate
        && let Some(local) = &local
        && let (Some(gone), None) = (&local.gone, &local.upstream)
    {
        let trunk = p.trunk_local();
        let is_head = p.head_branch().as_deref() == Some(branch.as_str());
        let oid = local.oid.clone();
        let (pa, pb) = (project.clone(), project.clone());
        let (b1, b2) = (branch.clone(), branch.clone());
        let mut choices: Vec<(SharedString, bool, Rc<dyn Fn(&mut Window, &mut App)>)> =
            vec![("Push to recreate it".into(), false, Rc::new(move |w, cx| request_push(&pa, b1.clone(), false, true, w, cx)))];
        if let Some(trunk) = trunk.filter(|t| *t != branch) {
            let label = if is_head { format!("Switch to {trunk} and delete it") } else { "Delete it here".to_string() };
            choices.insert(
                0,
                (label.into(), true, Rc::new(move |_, cx| {
                    let (pb, b2, trunk, oid) = (pb.clone(), b2.clone(), trunk.clone(), oid.clone());
                    let doomed = vec![gitnoob_core::refs::Doomed { name: b2.clone(), oid }];
                    pb.update(cx, |p, cx| {
                        p.op("Deleting branch…", move |s| {
                            if is_head {
                                cmd::checkout(s, trunk.clone())?;
                            }
                            cmd::delete_branches(s, doomed)
                        }, |p, res, cx| {
                            if let Ok(r) = res {
                                deletion_toast(p, &r, cx);
                            }
                        }, cx)
                    });
                })),
            );
        }
        choose(
            window,
            cx,
            format!("{gone} was deleted on the remote"),
            format!("Its pull request was probably merged. Pushing {branch} puts the deleted branch back on the remote."),
            choices,
        );
        return;
    }
    let warn = state::config(cx).global.warn_push_to_trunk && p.trunk_local().as_deref() == Some(branch.as_str());
    if warn {
        let project = project.clone();
        let b = branch.clone();
        confirm(
            window,
            cx,
            format!("Push straight to {branch}?"),
            format!("{branch} is the main branch. Pushing straight to it skips any review."),
            "Push",
            false,
            move |_, cx| push_branch(&project, b.clone(), set_upstream, cx),
        );
        return;
    }
    push_branch(project, branch, set_upstream, cx);
}

/// Pushes without asking; a push refused for being behind offers pull-then-push or a
/// force-with-lease push (after showing what it would drop).
pub fn push_branch(project: &Entity<Project>, branch: String, set_upstream: bool, cx: &mut App) {
    let p = project.read(cx);
    let local = p.refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.name == branch).cloned());
    let tracked = local.as_ref().and_then(|l| l.upstream.clone().or(l.gone.clone())).and_then(|u| {
        // The remote the upstream is on, not whatever comes before the first slash: a remote's
        // name may have one, and an upstream can be a local branch (`main`, `feature/x`).
        p.remotes.iter().filter(|r| u.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('/'))).max_by_key(|r| r.len()).cloned()
    });
    let weak = project.downgrade();
    let b = branch.clone();
    project.update(cx, |p, cx| {
        p.op(
            "Pushing…",
            move |s| {
                let remote = tracked.or_else(|| cmd::primary_remote(s)).unwrap_or_else(|| "origin".into());
                let out = cmd::push(s, remote.clone(), b, Some(false), Some(set_upstream), None)?;
                Ok((remote, out))
            },
            move |p, res, cx| {
                let Ok((remote, out)) = res else { return };
                if out.ok {
                    p.notify(Notice::success(format!("Pushed {branch} to {remote}")), cx);
                    let (weak, branch) = (weak.clone(), branch.clone());
                    cx.defer(move |cx| {
                        if let Some(project) = weak.upgrade() {
                            crate::nudges::after_push(&project, branch, set_upstream, cx);
                        }
                    });
                    return;
                }
                if rejected_for_being_behind(&out) {
                    let (branch, remote) = (branch.clone(), remote.clone());
                    let weak = weak.clone();
                    let message = format!("{}\n{}", out.stdout.trim(), out.stderr.trim()).trim().to_string();
                    with_window(cx, move |window, cx| {
                        let Some(project) = weak.upgrade() else { return };
                        push_blocked(&project, branch, remote, message, window, cx);
                    });
                } else {
                    report(p, "Push", &out, cx);
                }
            },
            cx,
        )
    });
}

fn push_blocked(project: &Entity<Project>, branch: String, remote: String, message: String, window: &mut Window, cx: &mut App) {
    let (p1, p2, p3) = (project.clone(), project.clone(), project.clone());
    let (b1, b2, b3, r1, r2) = (branch.clone(), branch.clone(), branch.clone(), remote.clone(), remote.clone());
    choose(
        window,
        cx,
        format!("{remote} has commits {branch} does not"),
        format!("The push was refused.\n\n{message}"),
        vec![
            ("Force push…".into(), true, Rc::new(move |w, cx| force_push_preview(&p3, b3.clone(), r2.clone(), w, cx))),
            ("Pull with merge, then push".into(), false, Rc::new(move |_, cx| pull_then_push(&p1, b1.clone(), r1.clone(), false, cx))),
            ("Pull with rebase, then push".into(), false, Rc::new(move |_, cx| pull_then_push(&p2, b2.clone(), remote.clone(), true, cx))),
        ],
    );
}

fn pull_then_push(project: &Entity<Project>, branch: String, remote: String, rebase: bool, cx: &mut App) {
    let title = format!("Pull {branch}");
    project.update(cx, |p, cx| {
        p.op(
            "Pulling…",
            move |s| {
                let out = cmd::pull_branch(s, branch.clone(), Some(rebase))?;
                if !out.ok {
                    return Ok((out, None));
                }
                let push = cmd::push(s, remote, branch, Some(false), Some(false), None)?;
                Ok((out, Some(push)))
            },
            move |p, res, cx| {
                let Ok((out, push)) = res else { return };
                match push {
                    None => show_outcome(p, &title, &out, cx),
                    Some(push) => {
                        if report(p, "Push", &push, cx) {
                            p.notify(Notice::success("Pulled and pushed"), cx);
                        }
                    }
                }
            },
            cx,
        )
    });
}

/// Shows what a force push would drop from the remote, then pushes `--force-with-lease`
/// pinned to the upstream commit it showed.
pub fn force_push_preview(project: &Entity<Project>, branch: String, remote: String, _window: &mut Window, cx: &mut App) {
    let task = project.read(cx).call(cx, {
        let b = branch.clone();
        move |s| cmd::push_preview(s, Some(b), Some(true))
    });
    let project = project.clone();
    cx.spawn(async move |cx| {
        let res = task.await;
        cx.update(|cx| match res {
            Err(e) => shell_toasts::error(cx, "Push preview failed", e),
            Ok(preview) => {
                let Some(lease) = preview.upstream_oid.clone() else {
                    shell_toasts::error(cx, "Cannot force push", "The remote branch could not be read.");
                    return;
                };
                let lost: Vec<String> = preview.will_orphan.iter().take(12).map(|c| format!("{}  {}", c.short, c.summary)).collect();
                let more = preview.will_orphan.len().saturating_sub(12);
                let body = if lost.is_empty() {
                    format!("{remote}/{branch} loses nothing it has that {branch} does not.")
                } else {
                    format!(
                        "These commits on {remote}/{branch} will no longer be on the remote:\n\n{}{}",
                        lost.join("\n"),
                        if more > 0 { format!("\n… and {more} more") } else { String::new() }
                    )
                };
                let (project, branch, remote) = (project.clone(), branch.clone(), remote.clone());
                with_window(cx, move |window, cx| {
                    confirm(window, cx, format!("Force push {branch}?"), body, "Force push", true, move |_, cx| {
                        let (b, r, l) = (branch.clone(), remote.clone(), lease.clone());
                        let title = format!("Force pushed {b} to {r}");
                        project.update(cx, |p, cx| {
                            p.op("Force pushing…", move |s| cmd::push(s, r, b, Some(true), Some(false), Some(l)), move |p, res, cx| {
                                if let Ok(out) = res
                                    && report(p, "Force push", &out, cx)
                                {
                                    p.notify(Notice::success(title.clone()), cx);
                                }
                            }, cx)
                        });
                    });
                });
            }
        });
    })
    .detach();
}

// ------------------------------------------------------------------------------------ branches

/// Checks out a branch (or remote branch / tag / commit). Open work is stashed and brought
/// along when the setting says so (the core does it); a branch that diverged from its upstream
/// offers to rebase or merge.
pub fn checkout(project: &Entity<Project>, name: String, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let weak = project.downgrade();
    let shown = name.clone();
    project.update(cx, |p, cx| {
        p.op("Checking out…", move |s| {
            // Git refuses a branch another worktree has checked out: that folder is where it lives.
            if let Some(tree) = cmd::worktree_holding(s, name.clone()).ok().flatten() {
                return Ok(Err(tree));
            }
            cmd::checkout(s, name).map(Ok)
        }, move |p, res, cx| {
            let out = match res {
                Ok(Ok(out)) => out,
                Ok(Err(tree)) => return held_elsewhere(p, &shown, tree, cx),
                Err(_) => return,
            };
            let msg = out.message.trim();
            if !msg.is_empty() {
                p.notify(Notice::info(first_line(msg).to_string()), cx);
            }
            if let Some(d) = out.diverged {
                let weak = weak.clone();
                with_window(cx, move |window, cx| {
                    let Some(project) = weak.upgrade() else { return };
                    let (p1, p2) = (project.clone(), project.clone());
                    let (u1, u2) = (d.upstream.clone(), d.upstream.clone());
                    choose(
                        window,
                        cx,
                        format!("{} and {} have both moved on", d.branch, d.upstream),
                        format!(
                            "{} has {} commit{} of its own and {} has {} it does not have.",
                            d.branch,
                            d.ahead,
                            if d.ahead == 1 { "" } else { "s" },
                            d.upstream,
                            d.behind
                        ),
                        vec![
                            ("Merge it in".into(), false, Rc::new(move |_, cx| merge(&p1, u1.clone(), false, cx))),
                            ("Rebase onto it".into(), false, Rc::new(move |_, cx| rebase(&p2, u2.clone(), cx))),
                        ],
                    );
                });
            }
        }, cx)
    });
}

/// A checkout of `branch` met the worktree that has it: opens that folder as a repository tab
/// (or switches to its tab). A worktree whose folder is gone offers a prune, which frees it.
fn held_elsewhere(p: &mut Project, branch: &str, tree: gitnoob_core::worktree::Worktree, cx: &mut Context<Project>) {
    let path = std::path::PathBuf::from(&tree.path);
    if !tree.prunable && path.is_dir() {
        p.notify(Notice::info(format!("{branch} is checked out in the worktree {}", tree.name)), cx);
        let from = p.root.clone();
        with_window(cx, move |window, cx| crate::app::open_worktree(path, from, window, cx));
        return;
    }
    let project = cx.entity().downgrade();
    let branch = branch.to_string();
    let notice = Notice::error(format!("{branch} is checked out in a missing worktree"), format!("Git still counts it as checked out in {}, which no longer exists. Prune the missing worktrees to free it.", tree.path));
    let again = Rc::new(move |_: &mut Window, cx: &mut App| {
        let b = branch.clone();
        let weak = project.clone();
        let Some(project) = project.upgrade() else { return };
        project.update(cx, |p, cx| {
            p.op("Pruning worktrees…", cmd::worktree_prune, move |_, res, cx| {
                if res.is_ok()
                    && let Some(project) = weak.upgrade()
                {
                    cx.defer(move |cx| checkout(&project, b, cx));
                }
            }, cx)
        });
    });
    shell_toasts::show_with(cx, notice, None, vec![ToastAction { label: "Prune and check out".into(), run: again }]);
}

pub fn merge(project: &Entity<Project>, branch: String, no_ff: bool, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let title = format!("Merge {branch}");
    project.update(cx, |p, cx| {
        p.op("Merging…", move |s| cmd::merge(s, branch, Some(no_ff)), move |p, res, cx| {
            if let Ok(out) = res {
                show_outcome(p, &title, &out, cx);
            }
        }, cx)
    });
}

pub fn rebase(project: &Entity<Project>, onto: String, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let title = format!("Rebase onto {onto}");
    project.update(cx, |p, cx| {
        p.op("Rebasing…", move |s| cmd::rebase(s, onto), move |p, res, cx| {
            if let Ok(out) = res {
                show_outcome(p, &title, &out, cx);
            }
        }, cx)
    });
}

pub fn merge_into(project: &Entity<Project>, source: String, target: String, no_ff: bool, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let title = format!("Merge {source} into {target}");
    project.update(cx, |p, cx| {
        p.op("Merging…", move |s| cmd::merge_into(s, source, target, Some(no_ff)), move |p, res, cx| {
            if let Ok(out) = res {
                show_outcome(p, &title, &out, cx);
            }
        }, cx)
    });
}

pub fn rebase_branch(project: &Entity<Project>, branch: String, onto: String, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let title = format!("Rebase {branch} onto {onto}");
    project.update(cx, |p, cx| {
        p.op("Rebasing…", move |s| cmd::rebase_branch(s, branch, onto), move |p, res, cx| {
            if let Ok(out) = res {
                show_outcome(p, &title, &out, cx);
            }
        }, cx)
    });
}

pub fn abort_merge(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    confirm(window, cx, "Abort the merge?", "Everything goes back to how it was before the merge started.", "Abort merge", true, move |_, cx| {
        run_msg(&project, "Abort merge", cx, cmd::abort_merge)
    });
}

pub fn abort_rebase(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    confirm(window, cx, "Abort the rebase?", "The branch goes back to where it was before the rebase started.", "Abort rebase", true, move |_, cx| {
        run_msg(&project, "Abort rebase", cx, cmd::abort_rebase)
    });
}

pub fn continue_rebase(project: &Entity<Project>, cx: &mut App) {
    project.update(cx, |p, cx| {
        p.op("Continuing rebase…", cmd::continue_rebase, |p, res, cx| {
            if let Ok(out) = res {
                show_outcome(p, "Rebase", &out, cx);
            }
        }, cx)
    });
}

/// Continue / skip / abort a cherry-pick or revert sequence.
pub fn sequence(project: &Entity<Project>, what: &'static str, cx: &mut App) {
    project.update(cx, |p, cx| {
        p.op(
            "Working…",
            move |s| match what {
                "continue" => cmd::sequence_continue(s),
                "skip" => cmd::sequence_skip(s),
                _ => cmd::sequence_abort(s),
            },
            |p, res, cx| {
                let Ok(out) = res else { return };
                let said = first_line(out.message.trim()).to_string();
                if let Some(first) = out.conflicts.first() {
                    let n = out.conflicts.len();
                    p.notify(Notice::warning(format!("Stopped again: {n} file{} to resolve", if n == 1 { "" } else { "s" })), cx);
                    p.open(CenterItem::Conflict { path: first.clone() }, cx);
                } else if out.finished {
                    p.notify(Notice::success(if said.is_empty() { "Done".into() } else { said }), cx);
                } else {
                    p.notify(Notice::warning(if said.is_empty() { "Not finished yet".into() } else { said }), cx);
                }
            },
            cx,
        )
    });
}

pub fn cherry_pick(project: &Entity<Project>, oids: Vec<String>, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    run_msg(project, "Cherry-pick", cx, move |s| cmd::cherry_pick(s, oids, None));
}

pub fn revert(project: &Entity<Project>, oid: String, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    run_msg(project, "Revert", cx, move |s| cmd::revert(s, oid));
}

pub fn create_branch(project: &Entity<Project>, name: String, start: Option<String>, checkout: bool, cx: &mut App) {
    run_msg(project, "Create branch", cx, move |s| cmd::create_branch(s, name, start, Some(checkout)));
}

pub fn start_work(project: &Entity<Project>, name: String, from: Option<String>, cx: &mut App) {
    run_msg(project, "Start work", cx, move |s| cmd::start_work(s, name, from));
}

pub fn update_from_trunk(project: &Entity<Project>, branch: String, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let how = state::config(cx).global.update_from_trunk.clone();
    let title = format!("Update {branch}");
    project.update(cx, |p, cx| {
        p.op("Updating from main…", move |s| cmd::update_from_trunk(s, branch, Some(how)), move |p, res, cx| {
            if let Ok(out) = res {
                show_outcome(p, &title, &out, cx);
            }
        }, cx)
    });
}

pub fn rename_branch(project: &Entity<Project>, from: String, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let f = from.clone();
    prompt(window, cx, Prompt::new(format!("Rename {from}")).label("New name").initial(from).ok("Rename"), move |to, _, cx| {
        let f = f.clone();
        run_msg(&project, "Rename branch", cx, move |s| cmd::rename_branch(s, f, to));
    });
}

pub fn set_trunk(project: &Entity<Project>, name: Option<String>, cx: &mut App) {
    run_msg(project, "Main branch", cx, move |s| cmd::set_trunk_branch(s, name));
}

pub fn set_upstream(project: &Entity<Project>, branch: String, upstream: String, cx: &mut App) {
    run_msg(project, "Set upstream", cx, move |s| cmd::set_upstream(s, branch, upstream));
}

pub fn unset_upstream(project: &Entity<Project>, branch: String, cx: &mut App) {
    run_msg(project, "Unset upstream", cx, move |s| cmd::unset_upstream(s, branch));
}

/// Deletes a remote branch after the name is typed to confirm.
pub fn delete_remote_branch(project: &Entity<Project>, remote: String, branch: String, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    prompt(
        window,
        cx,
        Prompt::new(format!("Delete {branch} on {remote}"))
            .label("Type the branch name to confirm")
            .hint("This removes the branch for everyone, not just here.")
            .must_equal(branch.clone())
            .ok("Delete on remote")
            .danger(),
        move |_, _, cx| {
            let (r, b) = (remote.clone(), branch.clone());
            project.update(cx, |p, cx| {
                p.op("Deleting on remote…", move |s| cmd::delete_remote_branch(s, r, b), |p, res, cx| {
                    if let Ok(out) = res
                        && report(p, "Delete on remote", &out, cx)
                    {
                        p.notify(Notice::success("Deleted on the remote"), cx);
                    }
                }, cx)
            });
        },
    );
}

pub fn deletion_toast(p: &mut Project, r: &gitnoob_core::refs::Removal, cx: &mut Context<Project>) {
    let names: Vec<&str> = r.removed.iter().map(|x| x.name.as_str()).collect();
    if !names.is_empty() {
        let mut n = Notice::success(if names.len() == 1 { format!("Deleted {}", names[0]) } else { format!("Deleted {} branches", names.len()) });
        n.undo_step = r.step.map(|s| s.to_string());
        p.notify(n, cx);
    }
    if !r.refused.is_empty() {
        p.notify(Notice::error("Some branches were kept", r.refused.join("\n")), cx);
    }
}

// ------------------------------------------------------------------------------------ tags

pub fn create_tag(project: &Entity<Project>, name: String, oid: String, message: Option<String>, push_to: Option<String>, cx: &mut App) {
    project.update(cx, |p, cx| {
        p.op(
            "Tagging…",
            move |s| {
                let said = cmd::create_tag(s, name.clone(), oid, message)?;
                if let Some(remote) = push_to {
                    let out = cmd::push_tag(s, remote, name)?;
                    if !out.ok {
                        return Err(out.stderr);
                    }
                }
                Ok(said)
            },
            |p, res, cx| {
                if let Ok(m) = res
                    && !m.trim().is_empty()
                {
                    p.notify(Notice::info(first_line(m.trim()).to_string()), cx);
                }
            },
            cx,
        )
    });
}

pub fn delete_tag(project: &Entity<Project>, name: String, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let n = name.clone();
    confirm(window, cx, format!("Delete tag {name}?"), "The tag is removed here; a copy on a remote stays.", "Delete tag", true, move |_, cx| {
        let n = n.clone();
        run_msg(&project, "Delete tag", cx, move |s| cmd::delete_tag(s, n));
    });
}

pub fn push_tag(project: &Entity<Project>, remote: String, tag: String, cx: &mut App) {
    project.update(cx, |p, cx| {
        p.op("Pushing tag…", move |s| cmd::push_tag(s, remote, tag), |p, res, cx| {
            if let Ok(out) = res
                && report(p, "Push tag", &out, cx)
            {
                p.notify(Notice::success("Tag pushed"), cx);
            }
        }, cx)
    });
}

pub fn delete_remote_tag(project: &Entity<Project>, remote: String, tag: String, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let (r, t) = (remote.clone(), tag.clone());
    confirm(window, cx, format!("Delete {tag} on {remote}?"), "This removes the tag for everyone.", "Delete on remote", true, move |_, cx| {
        let (r, t) = (r.clone(), t.clone());
        project.update(cx, |p, cx| {
            p.op("Deleting tag on remote…", move |s| cmd::delete_remote_tag(s, r, t), |p, res, cx| {
                if let Ok(out) = res {
                    report(p, "Delete tag on remote", &out, cx);
                }
            }, cx)
        });
    });
}

// ------------------------------------------------------------------------------------ stashes

pub fn stash_push(project: &Entity<Project>, message: Option<String>, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    run_msg(project, "Stash", cx, move |s| cmd::stash_push(s, message, Some(true)));
}

pub fn stash_apply(project: &Entity<Project>, index: usize, pop: bool, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    if pop {
        run_msg(project, "Stash pop", cx, move |s| cmd::stash_pop(s, index));
    } else {
        run_msg(project, "Stash apply", cx, move |s| cmd::stash_apply(s, index));
    }
}

pub fn stash_apply_many(project: &Entity<Project>, indexes: Vec<usize>, drop_after: bool, cx: &mut App) {
    let n = indexes.len();
    project.update(cx, |p, cx| {
        p.op(format!("{} {n} stashes…", if drop_after { "Popping" } else { "Applying" }), move |s| cmd::stash_apply_many(s, indexes, Some(drop_after)), |p, res, cx| {
            if let Ok(run) = res {
                if let Some(stop) = run.stopped {
                    p.notify(Notice::warning(format!("Stopped at {}: {}", stop.message, stop.reason)), cx);
                } else {
                    p.notify(Notice::success(format!("Applied {} stashes", run.applied.len())), cx);
                }
                if let Some(first) = run.conflicted.first() {
                    p.open(CenterItem::Conflict { path: first.clone() }, cx);
                }
            }
        }, cx)
    });
}

pub fn stash_rename(project: &Entity<Project>, index: usize, current: String, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    prompt(
        window,
        cx,
        Prompt::new("Rename stash").label("What is in it").hint("The branch it was made on stays as it is.").initial(current).ok("Rename"),
        move |msg, _, cx| run_msg(&project, "Rename stash", cx, move |s| cmd::stash_rename(s, index, msg)),
    );
}

pub fn stash_branch(project: &Entity<Project>, index: usize, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    prompt(
        window,
        cx,
        Prompt::new("Turn the stash into a branch").label("Branch name").hint("Applies the stash onto a new branch and removes the entry.").ok("Create branch"),
        move |name, _, cx| run_msg(&project, "Branch from stash", cx, move |s| cmd::stash_branch(s, index, name)),
    );
}

// ------------------------------------------------------------------------------------ history

pub fn undo(project: &Entity<Project>, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    if project.read(cx).history.as_ref().is_some_and(|h| h.undo.is_empty()) {
        shell_toasts::info(cx, "Nothing to undo");
        return;
    }
    run_msg(project, "Undo", cx, cmd::undo);
}

pub fn redo(project: &Entity<Project>, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    if project.read(cx).history.as_ref().is_some_and(|h| h.redo.is_empty()) {
        shell_toasts::info(cx, "Nothing to redo");
        return;
    }
    run_msg(project, "Redo", cx, cmd::redo);
}

pub fn undo_step(project: &Entity<Project>, id: usize, cx: &mut App) {
    run_msg(project, "Undo", cx, move |s| cmd::undo_step(s, id));
}

/// Takes a step that can no longer be undone off the history.
pub fn forget_step(project: &Entity<Project>, id: usize, cx: &mut App) {
    run_msg(project, "Forget step", cx, move |s| cmd::history_forget(s, id));
}

// ------------------------------------------------------------------------------------ drag & drop

/// A branch, commit or stash was dropped on branch `target`: offer merge / fast-forward /
/// rebase, cherry-pick, or applying the stash (as the Vue app's drop menu did).
pub fn drop_on_branch(project: &Entity<Project>, dropped: Dropped, target: &str, window: &mut Window, cx: &mut App) {
    if busy_note(project, cx) {
        return;
    }
    let target = target.to_string();
    let head = project.read(cx).head_branch().unwrap_or_default();
    let target_remote = project.read(cx).refs.as_ref().is_some_and(|r| r.remotes.iter().any(|b| format!("{}/{}", b.remote, b.name) == target) && !r.locals.iter().any(|b| b.name == target));
    match dropped {
        Dropped::Commit(c) => {
            let (p, t, oid) = (project.clone(), target.clone(), c.oid.clone());
            let checkout_first = target != head;
            let short: String = c.oid.chars().take(7).collect();
            choose(
                window,
                cx,
                format!("Cherry-pick {short} onto {target}"),
                format!("“{}”{}", c.summary, if checkout_first { format!("\n\nChecks out {target} first.") } else { String::new() }),
                vec![(
                    "Cherry-pick".into(),
                    false,
                    Rc::new(move |_, cx| {
                        let (t, oid) = (t.clone(), oid.clone());
                        run_msg(&p, "Cherry-pick", cx, move |s| {
                            if checkout_first {
                                cmd::checkout(s, t)?;
                            }
                            cmd::cherry_pick(s, vec![oid], None)
                        });
                    }),
                )],
            );
        }
        Dropped::Stash(index, message) => {
            let (p, t) = (project.clone(), target.clone());
            let checkout_first = target != head;
            choose(
                window,
                cx,
                format!("Apply this stash on {target}"),
                format!("“{message}”{}", if checkout_first { format!("\n\nChecks out {target} first.") } else { String::new() }),
                vec![(
                    "Apply".into(),
                    false,
                    Rc::new(move |_, cx| {
                        let t = t.clone();
                        run_msg(&p, "Stash apply", cx, move |s| {
                            if checkout_first {
                                cmd::checkout(s, t)?;
                            }
                            cmd::stash_apply(s, index)
                        });
                    }),
                )],
            );
        }
        Dropped::Branch(b) => {
            let source = b.name.clone();
            if source == target {
                return;
            }
            if target_remote {
                shell_toasts::info(cx, "Drop onto a local branch to merge or rebase");
                return;
            }
            let task = project.read(cx).call(cx, {
                let (s0, t0) = (source.clone(), target.clone());
                move |s| cmd::branch_relation(s, s0, t0)
            });
            let project = project.clone();
            cx.spawn(async move |cx| {
                let rel = task.await.ok();
                cx.update(|cx| {
                    with_window(cx, move |window, cx| offer_branch_drop(&project, source, target, rel, window, cx));
                });
            })
            .detach();
        }
    }
}

fn offer_branch_drop(
    project: &Entity<Project>,
    source: String,
    target: String,
    rel: Option<gitnoob_core::remote::BranchRelation>,
    window: &mut Window,
    cx: &mut App,
) {
    let (ahead, behind) = rel.as_ref().map(|r| (r.ahead, r.behind)).unwrap_or((0, 0));
    if rel.is_some() && ahead == 0 {
        crate::shell_toasts::info(cx, format!("{target} already has everything from {source}"));
        return;
    }
    let ff = ahead > 0 && behind == 0;
    let trial = match rel.as_ref().and_then(|r| r.clean) {
        Some(true) => " Merges cleanly.".to_string(),
        Some(false) => {
            let n = rel.as_ref().map(|r| r.conflicts.len()).unwrap_or(0);
            format!(" Conflicts in {n} file{}.", if n == 1 { "" } else { "s" })
        }
        None => String::new(),
    };
    let mut description = format!("{source} is {ahead} ahead and {behind} behind {target}.{trial}");
    let mut choices: Vec<(SharedString, bool, Rc<dyn Fn(&mut Window, &mut App)>)> = Vec::new();
    if behind > 0 {
        // The direction goes in the text: two branch names do not fit on a button.
        description.push_str(&format!("\n\nRebase replays {target} onto {source}."));
        let (p, s, t) = (project.clone(), source.clone(), target.clone());
        choices.push(("Rebase".into(), true, Rc::new(move |_, cx| rebase_branch(&p, t.clone(), s.clone(), cx))));
    }
    if ff {
        let (p, s, t) = (project.clone(), source.clone(), target.clone());
        choices.push(("Fast-forward".into(), false, Rc::new(move |_, cx| merge_into(&p, s.clone(), t.clone(), false, cx))));
    }
    {
        let (p, s, t) = (project.clone(), source.clone(), target.clone());
        choices.push((
            if ff { "Merge commit".into() } else { "Merge".into() },
            false,
            Rc::new(move |_, cx| merge_into(&p, s.clone(), t.clone(), ff, cx)),
        ));
    }
    choose(
        window,
        cx,
        format!("{source} → {target}"),
        description,
        choices,
    );
}

/// Offers Undo for the newest history step in a toast (after an op that wrote one).
#[cfg(debug_assertions)]
pub fn undo_offer(project: &Entity<Project>, title: impl Into<SharedString>, cx: &mut App) {
    let p = project.read(cx);
    let Some(step) = p.history.as_ref().and_then(|h| h.undo.first()).map(|e| e.id) else { return };
    let mut n = Notice::success(title);
    n.undo_step = Some(step.to_string());
    let root = p.root.clone();
    shell_toasts::show_with(cx, n, Some(root), Vec::<ToastAction>::new());
}

/// New pull / merge request from `source` (the current branch when `None`).
pub fn create_review(project: &Entity<Project>, source: Option<String>, window: &mut Window, cx: &mut App) {
    crate::review_dialogs::open_create(project.clone(), source, window, cx)
}

#[cfg(test)]
mod tests {
    use super::failed_remotes;

    #[test]
    fn failed_remotes_are_read_from_the_fetch_output() {
        let all = "fatal: repository 'https://x/fork.git/' not found\nerror: could not fetch fork\nerror: could not fetch 'other'\n";
        assert_eq!(failed_remotes(all, None), vec!["fork", "other"]);
        assert_eq!(failed_remotes("fatal: unable to access", Some("origin".into())), vec!["origin"]);
        assert!(failed_remotes("", Some("origin".into())).is_empty());
    }
}
