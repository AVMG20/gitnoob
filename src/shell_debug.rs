//! Debug-only hooks for offscreen screenshots: `GITNOOB_DEBUG="step;step"`, each step
//! `cmd=arg` run 600ms apart. OWNER: shell agent.
use crate::app::GitnoobApp;
use crate::picker::PickerMode;
use crate::search_view::SearchMode;
use gpui::*;

pub fn run(app: WeakEntity<GitnoobApp>, window: &mut Window, cx: &mut App) {
    let Ok(script) = std::env::var("GITNOOB_DEBUG") else { return };
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(900)).await;
            // `repeat=N:a|b` runs the steps `a` and `b` N times (memory checks).
            let mut steps: Vec<String> = Vec::new();
            for step in script.split(';').filter(|s| !s.is_empty()) {
                match step.strip_prefix("repeat=").and_then(|r| r.split_once(':')) {
                    Some((n, inner)) => {
                        for _ in 0..n.parse().unwrap_or(1) {
                            steps.extend(inner.split('|').map(str::to_string));
                        }
                    }
                    None => steps.push(step.to_string()),
                }
            }
            let pause = std::env::var("GITNOOB_DEBUG_STEP_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(600u64);
            for step in &steps {
                let (cmd, arg) = step.split_once('=').unwrap_or((step, ""));
                let (cmd, arg) = (cmd.to_string(), arg.to_string());
                // `drag=x1,y,x2[,x3...]`: press at (x1, y), move through the x's, release.
                // `vdrag=x,y1,y2[,y3...]` the same vertically. Runs outside the app's update so
                // the handlers can update it.
                // `key=tab`: a key press, through the keymap like a real one.
                if cmd == "key" {
                    let key = Keystroke::parse(Box::leak(arg.clone().into_boxed_str())).ok();
                    if let Some(k) = key {
                        cx.update(|window, cx| window.dispatch_keystroke(k, cx)).ok();
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
                    continue;
                }
                if cmd == "drag" || cmd == "vdrag" {
                    let vertical = cmd == "vdrag";
                    let mut v: Vec<f32> = arg.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                    if vertical && v.len() >= 3 {
                        v.swap(0, 1);
                    }
                    let at = move |along: f32, across: Pixels| if vertical { point(across, px(along)) } else { point(px(along), across) };
                    if v.len() >= 3 {
                        let y = px(v[1]);
                        let send = |e: PlatformInput, cx: &mut AsyncWindowContext| {
                            cx.update(|window, cx| {
                                window.dispatch_event(e, cx);
                                window.draw(cx).clear(cx);
                            })
                            .ok();
                        };
                        send(PlatformInput::MouseMove(MouseMoveEvent { position: at(v[0], y), pressed_button: None, modifiers: Modifiers::default() }), cx);
                        send(PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position: at(v[0], y), modifiers: Modifiers::default(), click_count: 1, first_mouse: false }), cx);
                        let mut last = v[0];
                        for x in v.iter().skip(2) {
                            for t in 1..=4 {
                                let xx = last + (x - last) * t as f32 / 4.;
                                send(PlatformInput::MouseMove(MouseMoveEvent { position: at(xx, y), pressed_button: Some(MouseButton::Left), modifiers: Modifiers::default() }), cx);
                            }
                            last = *x;
                        }
                        send(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: at(last, y), modifiers: Modifiers::default(), click_count: 1 }), cx);
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    continue;
                }
                // `click=x,y[,shift][,cmd][,ctrl][,alt]`: a left click with those keys held;
                // `rclick=x,y` a right click (opens context menus).
                if cmd == "click" || cmd == "rclick" {
                    let parts: Vec<&str> = arg.split(',').map(str::trim).collect();
                    let (Some(x), Some(y)) = (parts.first().and_then(|n| n.parse::<f32>().ok()), parts.get(1).and_then(|n| n.parse::<f32>().ok())) else { continue };
                    let has = |k: &str| parts.iter().skip(2).any(|p| *p == k);
                    let m = Modifiers { shift: has("shift"), platform: has("cmd"), control: has("ctrl"), alt: has("alt"), ..Default::default() };
                    let button = if cmd == "rclick" { MouseButton::Right } else { MouseButton::Left };
                    let position = point(px(x), px(y));
                    // Hover first and give it a moment: a ⌘-hover looks the link up before the click.
                    cx.update(|window, cx| {
                        window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: m }), cx);
                        window.draw(cx).clear(cx);
                    })
                    .ok();
                    cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                    for e in [
                        PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers: m, click_count: 1, first_mouse: false }),
                        PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers: m, click_count: 1 }),
                    ] {
                        cx.update(|window, cx| {
                            window.dispatch_event(e, cx);
                            window.draw(cx).clear(cx);
                        })
                        .ok();
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    continue;
                }
                // `sdrag=x1,y1,x2,y2[,clicks]`: press at (x1, y1), drag to (x2, y2), release
                // (text selection); `clicks` sets the press's click count (2 = double-click).
                if cmd == "sdrag" {
                    let v: Vec<f32> = arg.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                    if v.len() >= 4 {
                        let clicks = v.get(4).map_or(1, |c| *c as usize);
                        let send = |e: PlatformInput, cx: &mut AsyncWindowContext| {
                            cx.update(|window, cx| {
                                window.dispatch_event(e, cx);
                                window.draw(cx).clear(cx);
                            })
                            .ok();
                        };
                        let p = |t: f32| point(px(v[0] + (v[2] - v[0]) * t), px(v[1] + (v[3] - v[1]) * t));
                        let m = Modifiers::default();
                        send(PlatformInput::MouseMove(MouseMoveEvent { position: p(0.), pressed_button: None, modifiers: m }), cx);
                        send(PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position: p(0.), modifiers: m, click_count: clicks, first_mouse: false }), cx);
                        for t in 1..=8 {
                            send(PlatformInput::MouseMove(MouseMoveEvent { position: p(t as f32 / 8.), pressed_button: Some(MouseButton::Left), modifiers: m }), cx);
                        }
                        send(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: p(1.), modifiers: m, click_count: clicks }), cx);
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    continue;
                }
                // `hover=x,y`: move the pointer there (no button).
                if cmd == "hover" {
                    let v: Vec<f32> = arg.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                    if v.len() == 2 {
                        cx.update(|window, cx| {
                            window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: point(px(v[0]), px(v[1])), pressed_button: None, modifiers: Modifiers::default() }), cx);
                            window.draw(cx).clear(cx);
                        })
                        .ok();
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    continue;
                }
                // `scroll=x,y,dy`: a wheel scroll at (x, y).
                if cmd == "scroll" {
                    let v: Vec<f32> = arg.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                    if v.len() == 3 {
                        cx.update(|window, cx| {
                            window.dispatch_event(
                                PlatformInput::Scroll(ScrollEvent { position: point(px(v[0]), px(v[1])), delta: ScrollDelta::Pixels(point(px(0.), px(v[2]))), modifiers: Modifiers::default(), touch_phase: TouchPhase::Moved, source: ScrollSource::Pointer }),
                                cx,
                            );
                            window.draw(cx).clear(cx);
                        })
                        .ok();
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    continue;
                }
                let app = app.clone();
                cx.update(|window, cx| {
                    let Some(app) = app.upgrade() else { return };
                    app.update(cx, |this, cx| step_run(this, &cmd, &arg, window, cx));
                })
                .ok();
                cx.background_executor().timer(std::time::Duration::from_millis(pause)).await;
                // Offscreen windows get no frames of their own: draw, so what renders (and
                // allocates while rendering) does.
                cx.update(|window, cx| window.draw(cx).clear(cx)).ok();
            }
            // Offscreen windows get no display-link frames: draw by hand so animations finish.
            for _ in 0..40 {
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                cx.update(|window, cx| window.draw(cx).clear(cx)).ok();
            }
        })
        .detach();
}

fn step_run(this: &mut GitnoobApp, cmd: &str, arg: &str, window: &mut Window, cx: &mut Context<GitnoobApp>) {
    let project = this.active_project();
    match cmd {
        "projects" | "branches" | "recent" | "find" => {
            let mode = match cmd {
                "projects" => PickerMode::Projects,
                "branches" => PickerMode::Branches,
                "find" => PickerMode::Find,
                _ => PickerMode::RecentFiles,
            };
            this.toggle_picker(mode, window, cx);
            if let Some((p, _)) = &this.picker {
                let a = arg.to_string();
                p.update(cx, |p, cx| p.set_query(&a, window, cx));
            }
        }
        "search" => {
            let (m, q) = arg.split_once(':').unwrap_or((arg, ""));
            let mode = match m {
                "files" => SearchMode::Files,
                "symbols" => SearchMode::Symbols,
                _ => SearchMode::Text,
            };
            this.open_search(mode, window, cx);
            if let Some((s, _)) = &this.search {
                let q = q.to_string();
                s.update(cx, |s, cx| s.set_query(&q, window, cx));
            }
        }
        "settings" => crate::settings_view::open(Some(arg), window, cx),
        // `settings-search=rerere`: settings with that in the search box; `settings-at=theme`:
        // settings opened at one setting, as ⌘K does.
        "settings-search" => crate::settings_view::open_search(arg, window, cx),
        "settings-at" => crate::settings_view::open_at(arg, window, cx),
        "home" => this.activate(None, window, cx),
        "tab" => this.activate(arg.parse().ok(), window, cx),
        "mode" => window.dispatch_action(if arg == "files" { Box::new(crate::actions::ShowFiles) } else { Box::new(crate::actions::ShowBranches) }, cx),
        "log" => window.dispatch_action(Box::new(crate::actions::ToggleActivityLog), cx),
        "theme" => {
            let t = arg.to_string();
            let _ = crate::state::update_config(cx, |c| c.global.ui_theme = t);
        }
        "zoom" => {
            let z: f32 = arg.parse().unwrap_or(1.);
            let _ = crate::state::update_config(cx, |c| c.global.ui_zoom = z);
        }
        "toast" => crate::shell_toasts::error(cx, "Push failed", arg.to_string()),
        "info" => crate::shell_toasts::info(cx, arg.to_string()),
        "undo-toast" => {
            if let Some(p) = &project {
                crate::ops::undo_offer(p, "Deleted feature/x", cx);
            }
        }
        "dialog" => {
            let Some(p) = project else { return };
            match arg {
                "branch" => crate::dialogs::branch_dialog(&p, None, window, cx),
                "start" => crate::dialogs::start_work_dialog(&p, window, cx),
                "tag" => crate::dialogs::tag_dialog(&p, "HEAD".into(), window, cx),
                "clone" => crate::dialogs::clone_dialog(window, cx),
                "init" => crate::dialogs::init_dialog(window, cx),
                "remote" => crate::dialogs::remote_dialog(&p, None, window, cx),
                "stash" => crate::dialogs::stash_dialog(&p, window, cx),
                "tidy" => crate::dialogs::tidy_dialog(&p, window, cx),
                "reset" => crate::dialogs::reset_dialog(&p, "HEAD~2".into(), window, cx),
                "worktree" => crate::dialogs::worktree_dialog(&p, Some("feature/login".into()), None, window, cx),
                "submodule" => crate::dialogs::submodule_dialog(&p, window, cx),
                "delete" => crate::dialogs::delete_branch_dialog(&p, "feature/login".into(), window, cx),
                "reflog" => crate::dialogs::reflog_dialog(&p, window, cx),
                "drop" => crate::ops::drop_on_branch(&p, crate::ops::Dropped::Branch(crate::views::DragBranch { name: "feature/login".into(), remote: false }), "main", window, cx),
                "rename" => crate::ops::rename_branch(&p, "feature/login".into(), window, cx),
                _ => {}
            }
        }
        "sbsel" => {
            if let Some(t) = this.active.and_then(|ix| this.tabs.get(ix)) {
                let a = arg.to_string();
                t.sidebar.update(cx, |s, cx| s.debug_select(&a, window, cx));
            }
        }
        "reveal" => {
            if let Some(t) = this.active.and_then(|ix| this.tabs.get(ix)) {
                let a = arg.to_string();
                t.sidebar.update(cx, |s, cx| s.reveal_in_files(&a, window, cx));
            }
        }
        "name" => {
            if let Some(t) = this.active.and_then(|ix| this.tabs.get(ix)) {
                let graph = t.center.read(cx).graph().clone();
                graph.update(cx, |g, cx| g.begin_naming(None, window, cx));
            }
        }
        "action" => match cx.build_action(arg, None) {
            Ok(a) => window.dispatch_action(a, cx),
            Err(e) => eprintln!("debug: no action {arg}: {e}"),
        },
        "conflict-discard" => {
            if let Some(p) = project {
                let paths = p.read(cx).status.as_ref().map(|s| s.conflicted.clone()).unwrap_or_default();
                crate::conflict_dialogs::open_discard(p, paths, window, cx);
            }
        }
        "compare" => crate::conflict_dialogs::open_compare("src/main.rs", "fn a() {}\nfn mine() {}\nfn c() {}\n".into(), "fn a() {}\nfn theirs() {}\nfn c() {}\n".into(), |_, _, _| {}, window, cx),
        "pr" => {
            if let Some(p) = project {
                crate::review_dialogs::open_create(p, None, window, cx);
            }
        }
        "rewrite" => {
            let Some(p) = project else { return };
            let rows: Vec<String> = p.read(cx).graph.as_ref().map(|g| g.rows.iter().filter(|r| r.parents.len() == 1).map(|r| r.oid.clone()).collect()).unwrap_or_default();
            let head = rows.get(1).cloned().unwrap_or_default();
            let what = match arg {
                "reword" => crate::rewrite_dialogs::Rewrite::Reword { oid: head },
                "fixup" => crate::rewrite_dialogs::Rewrite::Fixup { oid: head },
                "split" => crate::rewrite_dialogs::Rewrite::Split { oid: head },
                "absorb" => crate::rewrite_dialogs::Rewrite::Absorb,
                _ => {
                    crate::rewrite_dialogs::Rewrite::Squash { oids: rows.iter().skip(1).take(2).cloned().collect() }
                }
            };
            crate::rewrite_dialogs::open(&p, what, window, cx);
        }
        // Memory checks: `rss=label` prints the resident size and the live projects.
        "rss" => {
            let pid = std::process::id().to_string();
            let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &pid]).output().ok();
            let kb = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            eprintln!("rss {arg}: {kb} KB, projects {}", crate::project::LIVE.load(std::sync::atomic::Ordering::Relaxed));
        }
        "open" => this.open_path(arg.into(), true, window, cx),
        "closelast" => {
            if !this.tabs.is_empty() {
                let ix = this.tabs.len() - 1;
                this.close_project(ix, window, cx);
            }
        }
        "closetab" => {
            if let Some(t) = this.active.and_then(|ix| this.tabs.get(ix)) {
                t.center.clone().update(cx, |c, cx| c.close_active(window, cx));
            }
        }
        "review" => {
            if let Some(p) = &project {
                let n = arg.parse().unwrap_or(0);
                p.update(cx, |p, cx| p.open(crate::views::CenterItem::Review { number: n }, cx));
            }
        }
        "refresh" => {
            if let Some(p) = &project {
                p.update(cx, |p, cx| p.refresh(crate::project::Refresh::ALL, cx));
            }
        }
        // `selnext`: selects the commit under the selected one (walks the graph).
        "selnext" => {
            if let Some(p) = &project {
                let next = {
                    let pr = p.read(cx);
                    let rows = pr.graph.as_ref().map(|g| g.rows.as_slice()).unwrap_or_default();
                    let at = pr.selected_commit.as_ref().and_then(|o| rows.iter().position(|r| r.oid == *o)).map(|i| i + 1).unwrap_or(0);
                    rows.get(at % rows.len().max(1)).map(|r| r.oid.clone())
                };
                if let Some(oid) = next {
                    p.update(cx, |p, cx| p.select_commit(Some(oid), cx));
                }
            }
        }
        "checkout" => {
            if let Some(p) = &project {
                crate::ops::checkout(p, arg.to_string(), cx)
            }
        }
        "fetch" => {
            if let Some(p) = &project {
                crate::ops::fetch(p, None, cx)
            }
        }
        _ => eprintln!("debug: unknown step {cmd}"),
    }
    cx.notify();
}
