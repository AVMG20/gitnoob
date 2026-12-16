//! The conflict resolver: one center tab that walks every conflicted file of a merge, rebase,
//! pick or stash apply.
//!
//! Instead of three synced panes, each conflict is one card in the file's flow (Zed style):
//! ours and theirs side by side (the base as a third column when git wrote one), a checkbox per
//! side and per line, the order of both, an AI answer; context in between folds away. The
//! result the core would write is shown below, live. The bar on top says what is under way and
//! offers the ways out (abort, skip, put the stash back) and the whole-file and all-files moves.
//! OWNER: core agent.
use crate::conflict_grid::{self, Pick, Region, Remembered, Stance, fresh_pick, resolution, set_stance, stance};
use crate::project::{Project, ProjectEvent};
use crate::review_model::Tone;
use crate::review_ui::*;
use crate::review_view::icon_btn;
use crate::theme::{u, ui};
use crate::views::{Notice, ViewEvent};
use gitnoob_core::commands;
use gitnoob_core::conflict::{Block, ConflictFile};
use gitnoob_core::remote::InProgress;
use gitnoob_core::state::AppState;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenu};
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use std::collections::HashSet;

pub struct ConflictView {
    project: Entity<Project>,
    /// The pane's width (unzoomed px): a narrow pane hides the file rail (the right panel lists
    /// the conflicted files too) and lets the toolbars wrap.
    width: f32,
    path: String,
    focus: FocusHandle,
    file: Option<ConflictFile>,
    regions: Vec<Region>,
    picks: Vec<Pick>,
    active: usize,
    preview: Option<String>,
    loading: bool,
    error: Option<String>,
    resolved: Vec<String>,
    marked: Vec<String>,
    progress: Option<InProgress>,
    ai: bool,
    ai_busy: Option<usize>,
    busy: Option<&'static str>,
    show_base: bool,
    result_open: bool,
    /// Context blocks unfolded by the user.
    unfolded: HashSet<usize>,
    preview_generation: u64,
    /// Bumped per file read: a slow read of the file shown before never lands on the next one.
    load_generation: u64,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ViewEvent> for ConflictView {}

impl ConflictView {
    pub fn new(project: Entity<Project>, path: String, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.subscribe(&project, |this: &mut Self, _, ev: &ProjectEvent, cx| {
            if let ProjectEvent::Refreshed(r) = ev {
                if r.status {
                    this.load_side(cx);
                }
            }
        })];
        let mut this = ConflictView {
            width: 1000.,
            project,
            path,
            focus: cx.focus_handle(),
            file: None,
            regions: Vec::new(),
            picks: Vec::new(),
            active: 0,
            preview: None,
            loading: true,
            error: None,
            resolved: Vec::new(),
            marked: Vec::new(),
            progress: None,
            ai: false,
            ai_busy: None,
            busy: None,
            show_base: false,
            result_open: true,
            unfolded: HashSet::new(),
            preview_generation: 0,
            load_generation: 0,
            scroll: ScrollHandle::new(),
            _subs: subs,
        };
        this.load(cx);
        this.load_side(cx);
        this
    }

    pub fn title(&self, _cx: &App) -> SharedString {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        format!("Resolve {name}").into()
    }

    fn call<T: Send + 'static>(&self, cx: &App, f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static) -> Task<Result<T, String>> {
        self.project.read(cx).call(cx, f)
    }

    fn conflicted(&self, cx: &App) -> Vec<String> {
        self.project.read(cx).status.as_ref().map(|s| s.conflicted.clone()).unwrap_or_default()
    }

    fn memory_key(&self, cx: &App) -> String {
        let op = self.progress.as_ref().and_then(|p| p.operation.clone()).unwrap_or_default();
        format!("{}\u{0}{op}\u{0}{}", self.project.read(cx).root.display(), self.path)
    }

    /// Reads the file and starts every region off where it was left (this session) or fresh.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        cx.notify();
        let path = self.path.clone();
        self.load_generation += 1;
        let generation = self.load_generation;
        let task = self.call(cx, move |s| commands::conflict_read(s, path));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.load_generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(file) => {
                        let regions = conflict_grid::regions(&file);
                        let fp = conflict_grid::fingerprint(&regions);
                        let key = this.memory_key(cx);
                        let kept = cx.try_global::<Remembered>().and_then(|m| m.by_key.get(&key)).filter(|(f, p)| *f == fp && p.len() == regions.len()).map(|(_, p)| p.clone());
                        this.picks = kept.unwrap_or_else(|| regions.iter().map(fresh_pick).collect());
                        this.show_base = regions.iter().any(|r| r.has_base) && this.show_base;
                        this.regions = regions;
                        this.file = Some(file);
                        this.active = 0;
                        this.unfolded.clear();
                        this.refresh_preview(cx);
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.emit(ViewEvent::TitleChanged);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What is under way, what was resolved already, whether the model is set up.
    fn load_side(&mut self, cx: &mut Context<Self>) {
        let task = self.call(cx, |s| {
            let progress = commands::in_progress(s).ok();
            Ok((progress, commands::conflict_resolved(s).unwrap_or_default(), commands::conflict_marked(s).unwrap_or_default()))
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| {
                match r {
                    Ok((progress, resolved, marked)) => {
                        this.progress = progress;
                        this.resolved = resolved;
                        this.marked = marked;
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        if !self.ai {
            let ai = self.call(cx, |s| Ok(commands::ai_status(s).configured));
            cx.spawn(async move |this, cx| {
                let on = ai.await.unwrap_or(false);
                this.update(cx, |this, cx| {
                    this.ai = on;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn remember(&self, cx: &mut App) {
        let key = self.memory_key(cx);
        let fp = conflict_grid::fingerprint(&self.regions);
        if !cx.has_global::<Remembered>() {
            cx.set_global(Remembered::default());
        }
        cx.global_mut::<Remembered>().by_key.insert(key, (fp, self.picks.clone()));
    }

    fn choices(&self) -> Vec<gitnoob_core::conflict::Resolution> {
        self.regions.iter().zip(&self.picks).map(|(r, p)| resolution(r, p)).collect()
    }

    fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        if self.regions.is_empty() {
            self.preview = None;
            return;
        }
        self.preview_generation += 1;
        let generation = self.preview_generation;
        let (path, choices) = (self.path.clone(), self.choices());
        let task = self.call(cx, move |s| commands::conflict_preview(s, path, choices));
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| {
                if this.preview_generation == generation {
                    this.preview = r.ok();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.remember(cx);
        self.refresh_preview(cx);
        cx.notify();
    }

    fn edit_pick(&mut self, ix: usize, f: impl FnOnce(&mut Pick), cx: &mut Context<Self>) {
        if let Some(p) = self.picks.get_mut(ix) {
            f(p);
            p.touched = true;
        }
        self.active = ix;
        self.changed(cx);
    }

    fn set_all(&mut self, s: Stance, cx: &mut Context<Self>) {
        for p in &mut self.picks {
            set_stance(p, s);
        }
        self.changed(cx);
    }

    fn next_undecided(&mut self, cx: &mut Context<Self>) {
        let n = self.picks.len();
        if n == 0 {
            return;
        }
        if let Some(i) = (1..=n).map(|d| (self.active + d) % n).find(|i| !self.picks[*i].touched) {
            self.go(i, cx);
        }
    }

    fn go(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.active = ix.min(self.regions.len().saturating_sub(1));
        cx.notify();
    }

    /// A git write that ends (part of) the conflict; then on to the next file or close.
    fn write(&mut self, label: &'static str, f: impl FnOnce(&AppState) -> Result<String, String> + Send + 'static, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label);
        cx.notify();
        let view = cx.entity().downgrade();
        self.project.update(cx, |p, cx| {
            p.op(
                label,
                f,
                move |p, result, cx| {
                    let ok = result.is_ok();
                    if let Ok(msg) = &result {
                        if !msg.trim().is_empty() {
                            p.notify(Notice::success(msg.trim().lines().next().unwrap_or("").to_string()), cx);
                        }
                    }
                    let left = p.status.as_ref().map(|s| s.conflicted.clone()).unwrap_or_default();
                    view.update(cx, |v, cx| {
                        v.busy = None;
                        if ok {
                            v.after_write(left, cx);
                        }
                        cx.notify();
                    })
                    .ok();
                },
                cx,
            )
        });
    }

    fn after_write(&mut self, _stale: Vec<String>, cx: &mut Context<Self>) {
        // The status the project holds is from before the write; ask for the list itself.
        let task = self.call(cx, |s| commands::conflict_list(s));
        let current = self.path.clone();
        cx.spawn(async move |this, cx| {
            let left = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                match left.iter().find(|p| **p != current).or(left.first()) {
                    Some(next) if left.contains(&current) && next == &current => this.load(cx),
                    Some(next) => {
                        this.path = next.clone();
                        this.load(cx);
                    }
                    None => cx.emit(ViewEvent::Close),
                }
                this.load_side(cx);
            })
            .ok();
        })
        .detach();
    }

    fn mark_resolved(&mut self, cx: &mut Context<Self>) {
        let (path, choices) = (self.path.clone(), self.choices());
        let rerere_or_whole = self.file.as_ref().is_some_and(|f| f.rerere || f.conflict_count == 0);
        if rerere_or_whole {
            self.write("Keeping the file as it is…", move |s| commands::conflict_resolve_as_is(s, path), cx);
        } else {
            self.write("Marking resolved…", move |s| commands::conflict_resolve(s, path, choices), cx);
        }
    }

    fn open_file(&mut self, path: String, cx: &mut Context<Self>) {
        if path != self.path {
            self.remember(cx);
            self.path = path;
            self.load(cx);
        }
    }

    fn reopen(&mut self, path: String, cx: &mut Context<Self>) {
        let p = path.clone();
        let view = cx.entity().downgrade();
        self.project.update(cx, |pr, cx| {
            pr.op("Reopening the conflict…", move |s| commands::conflict_reopen(s, p), move |_, r, cx| {
                if r.is_ok() {
                    view.update(cx, |v, cx| {
                        v.path = path.clone();
                        v.load(cx);
                        v.load_side(cx);
                    })
                    .ok();
                }
            }, cx)
        });
    }

    /// Asks the model for one region.
    fn ai_region(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.ai_busy.is_some() {
            return;
        }
        let Some(index) = self.regions.get(ix).map(|r| r.index) else { return };
        self.ai_busy = Some(ix);
        cx.notify();
        let path = self.path.clone();
        let task = self.call(cx, move |s| commands::ai_resolve_conflict(s, path, index));
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| {
                this.ai_busy = None;
                match r {
                    Ok(lines) => {
                        this.edit_pick(ix, |p| p.custom = Some(lines), cx);
                        let project = this.project.clone();
                        project.update(cx, |p, cx| p.notify(Notice::info(format!("Model resolved conflict {} — check it before accepting", ix + 1)), cx));
                    }
                    Err(e) => {
                        let project = this.project.clone();
                        project.update(cx, |p, cx| p.notify(Notice::error("The model could not resolve it", e), cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks the model for every region of this file, one at a time.
    fn ai_file(&mut self, cx: &mut Context<Self>) {
        let todo: Vec<(usize, usize)> = self.regions.iter().enumerate().filter(|(i, _)| self.picks[*i].custom.is_none()).map(|(i, r)| (i, r.index)).collect();
        if todo.is_empty() || self.ai_busy.is_some() {
            return;
        }
        self.ai_busy = Some(todo[0].0);
        cx.notify();
        let path = self.path.clone();
        let task = self.call(cx, move |s| {
            let mut out = Vec::new();
            for (ix, index) in todo {
                out.push((ix, commands::ai_resolve_conflict(s, path.clone(), index)?));
            }
            Ok(out)
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            this.update(cx, |this, cx| {
                this.ai_busy = None;
                let project = this.project.clone();
                match r {
                    Ok(all) => {
                        let n = all.len();
                        for (ix, lines) in all {
                            if let Some(p) = this.picks.get_mut(ix) {
                                p.custom = Some(lines);
                                p.touched = true;
                            }
                        }
                        this.changed(cx);
                        project.update(cx, |p, cx| p.notify(Notice::info(format!("The model answered {n} conflict{} — check before accepting", if n == 1 { "" } else { "s" })), cx));
                    }
                    Err(e) => project.update(cx, |p, cx| p.notify(Notice::error("The model could not resolve the file", e), cx)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn abort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.progress.clone() else { return };
        let (what, run): (&'static str, Box<dyn FnOnce(&AppState) -> Result<String, String> + Send>) = if p.restoring {
            ("Put the work back", Box::new(|s| commands::undo_restore(s)))
        } else if p.rebasing {
            ("Abort the rebase", Box::new(|s| commands::abort_rebase(s)))
        } else if p.merging {
            ("Abort the merge", Box::new(|s| commands::abort_merge(s)))
        } else if p.sequencer.is_some() || p.cherry_picking || p.reverting {
            ("Abort", Box::new(|s| commands::sequence_abort(s).map(|o| o.message)))
        } else {
            return;
        };
        let view = cx.entity().downgrade();
        let go = move |cx: &mut App| {
            view.update(cx, |v, cx| v.write("Aborting…", move |s| run(s), cx)).ok();
        };
        if self.resolved.is_empty() || p.restoring {
            go(cx);
            return;
        }
        let go = std::rc::Rc::new(std::cell::RefCell::new(Some(go)));
        let n = self.resolved.len();
        window.open_dialog(cx, move |d, _, cx| {
            let go = go.clone();
            d.title(format!("{what}?")).w(px(460.)).child(
                v_flex()
                    .gap(u(14.))
                    .child(div().text_size(u(13.5)).text_color(ui(cx).muted).child(format!("{n} file{} already resolved will go back to how they were.", if n == 1 { "" } else { "s" })))
                    .child(
                        h_flex()
                            .gap(u(8.))
                            .justify_end()
                            .child(Button::new("abort-keep").ghost().label("Keep going").on_click(|_, window, cx| window.close_dialog(cx)))
                            .child(Button::new("abort-go").danger().label("Abort").on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                if let Some(go) = go.borrow_mut().take() {
                                    go(cx);
                                }
                            })),
                    ),
            )
        });
    }

    fn skip(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.progress.clone() else { return };
        if p.rebasing {
            self.write("Skipping the commit…", |s| commands::rebase_skip(s), cx);
        } else {
            self.write("Skipping the commit…", |s| commands::sequence_skip(s).map(|o| o.message), cx);
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "up" if ev.keystroke.modifiers.alt => self.go(self.active.saturating_sub(1), cx),
            "down" if ev.keystroke.modifiers.alt => self.go(self.active + 1, cx),
            "tab" if !ev.keystroke.modifiers.shift => self.next_undecided(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // --- drawing ----------------------------------------------------------------------------

    fn render_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let narrow = self.width < 900.;
        let c = ui(cx);
        let left = self.conflicted(cx).len();
        let p = self.progress.clone().unwrap_or_default();
        let busy = self.busy.is_some();
        let n = self.regions.len();
        let decided = self.picks.iter().filter(|p| p.touched).count();
        let dropped = self.picks.iter().filter(|p| stance(p) == Stance::Dropped).count();
        let whole = self.file.as_ref().is_some_and(|f| f.conflict_count == 0);
        let rerere = self.file.as_ref().is_some_and(|f| f.rerere);
        let stages = self.file.as_ref().map(|f| f.stages).unwrap_or_default();
        let marked = !self.marked.is_empty();
        let weak = cx.entity().downgrade();
        let path = self.path.clone();
        let what = if p.restoring {
            "Putting your work back".to_string()
        } else if p.rebasing {
            "Rebasing".to_string()
        } else if p.merging {
            "Merging".to_string()
        } else if let Some(seq) = &p.sequencer {
            format!("{} · {} left", if seq == "revert" { "Reverting" } else { "Cherry-picking" }, p.sequence_left)
        } else if p.cherry_picking {
            "Cherry-picking".into()
        } else if p.reverting {
            "Reverting".into()
        } else {
            "Resolving".into()
        };
        let chip = if self.loading {
            "reading…".to_string()
        } else if rerere {
            "resolved like last time".into()
        } else if whole {
            "whole file".into()
        } else if decided == n {
            format!("all {n} decided{}", if dropped > 0 { format!(" · {dropped} dropped") } else { String::new() })
        } else {
            format!("{n} conflict{} · {} left to look at", if n == 1 { "" } else { "s" }, n - decided)
        };
        let primary_label = if rerere { "Accept" } else if whole { "Keep as it is" } else { "Mark resolved" };
        let can_abort = p.restoring || p.rebasing || p.merging || p.sequencer.is_some() || p.cherry_picking || p.reverting;
        let can_skip = p.rebasing || p.sequencer.is_some();
        let ai = self.ai;
        v_flex()
            .flex_none()
            .bg(c.title_bar)
            .border_b_1()
            .border_color(c.border)
            .child(
                h_flex()
                    .when(!narrow, |el| el.h(u(48.)))
                    .when(narrow, |el| el.flex_wrap().py(u(8.)).gap_y(u(6.)))
                    .px(u(16.))
                    .gap_x(u(10.))
                    .child(ico("git-merge").size(u(16.)).text_color(c.warning))
                    .child(v_flex().min_w_0().flex_shrink(1.).when(narrow, |el| el.flex_1().min_w(u(180.))).child(div().truncate().text_size(u(14.)).text_color(c.text).child(path.clone())).child(div().truncate().text_size(u(12.)).text_color(c.muted).child(format!("{what} · {left} file{} left{}", if left == 1 { "" } else { "s" }, p.returns_to.as_ref().map(|r| format!(" · finishing or aborting goes back to {r}")).unwrap_or_default()))))
                    .child(pill(chip, if decided == n || rerere || whole { c.success } else { c.warning }).flex_none())
                    .when(!narrow, |el| el.child(div().flex_1()))
                    .when(can_skip, |el| el.child(Button::new("cf-skip").small().ghost().label("Skip this commit").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.skip(cx)))))
                    .when(can_abort, |el| {
                        el.child(Button::new("cf-abort").small().ghost().label(if p.restoring { "Put it back" } else { "Abort" }).disabled(busy).on_click(cx.listener(|this, _, window, cx| this.abort(window, cx))))
                    })
                    .child(
                        Button::new("cf-whole").small().outline().label("Whole file").dropdown_caret(true).dropdown_menu({
                            let weak = weak.clone();
                            let path = path.clone();
                            move |menu: PopupMenu, _, _| {
                                let w = weak.clone();
                                let item = |label: String, side: &'static str| {
                                    let w = w.clone();
                                    let path = path.clone();
                                    crate::shell_menu::item(label).on_click(move |_, _, cx| {
                                        let path = path.clone();
                                        w.update(cx, |v, cx| v.write("Taking a side…", move |s| commands::conflict_resolve_whole(s, path, side.to_string()), cx)).ok();
                                    })
                                };
                                let path2 = path.clone();
                                let w2 = w.clone();
                                crate::shell_menu::menu(menu)
                                    .item(item(if stages.ours { "Use our whole file".into() } else { "Leave it deleted".into() }, "ours"))
                                    .item(item(if stages.theirs { "Use their whole file".into() } else { "Let it go — delete the file".into() }, "theirs"))
                                    .separator()
                                    .item(crate::shell_menu::item("Keep the file exactly as it is on disk").on_click(move |_, _, cx| {
                                        let path = path2.clone();
                                        w2.update(cx, |v, cx| v.write("Keeping the file as it is…", move |s| commands::conflict_resolve_as_is(s, path), cx)).ok();
                                    }))
                            }
                        }),
                    )
                    .child(
                        Button::new("cf-all").small().outline().label(format!("All {left} files")).dropdown_caret(true).dropdown_menu({
                            let weak = weak.clone();
                            move |menu: PopupMenu, _, _| {
                                let w = weak.clone();
                                let side = |label: String, side: &'static str| {
                                    let w = w.clone();
                                    crate::shell_menu::item(label).on_click(move |_, _, cx| {
                                        w.update(cx, |v, cx| v.write("Taking a side everywhere…", move |s| commands::conflict_resolve_all(s, side.to_string()), cx)).ok();
                                    })
                                };
                                let w2 = w.clone();
                                crate::shell_menu::menu(menu)
                                    .item(side(format!("Take ours in all {left} files"), "ours"))
                                    .item(side(format!("Take theirs in all {left} files"), "theirs"))
                                    .separator()
                                    .item(crate::shell_menu::item(format!("Stage all {left} files as they stand")).disabled(marked).keys(if marked { "markers left" } else { "" }).on_click(move |_, _, cx| {
                                        w2.update(cx, |v, cx| v.write("Staging the files…", |s| commands::conflict_stage_all(s), cx)).ok();
                                    }))
                            }
                        }),
                    )
                    .child(Button::new("cf-done").small().primary().icon(ico("check")).label(primary_label).loading(busy).disabled(self.loading || self.file.is_none()).on_click(cx.listener(|this, _, _, cx| this.mark_resolved(cx)))),
            )
            .when(n > 0, |el| {
                let active = self.active;
                let current = self.picks.get(active).map(stance);
                el.child(
                    h_flex()
                        .when(!narrow, |el| el.h(u(40.)))
                        .when(narrow, |el| el.flex_wrap().py(u(6.)).gap_y(u(6.)))
                        .px(u(16.))
                        .gap_x(u(8.))
                        .border_t_1()
                        .border_color(c.border)
                        .child(icon_btn("cf-prev", "chevron-up", "Previous conflict (⌥↑)").disabled(active == 0).on_click(cx.listener(|this, _, _, cx| this.go(this.active.saturating_sub(1), cx))))
                        .child(icon_btn("cf-next", "chevron-down", "Next conflict (⌥↓)").disabled(active + 1 >= n).on_click(cx.listener(|this, _, _, cx| this.go(this.active + 1, cx))))
                        .child(div().flex_none().text_size(u(13.)).text_color(c.muted).child(format!("Conflict {} of {n}", active + 1)))
                        .child(Button::new("cf-undecided").small().ghost().label("Next undecided").tooltip("Tab").disabled(decided == n).on_click(cx.listener(|this, _, _, cx| this.next_undecided(cx))))
                        .when(matches!(current, Some(Stance::Mixed)), |el| el.child(pill("picked line by line", c.match_fg)))
                        .when(matches!(current, Some(Stance::Edited)), |el| el.child(pill("AI or hand edit", c.match_fg)))
                        .child(div().flex_1())
                        .when(!narrow, |el| el.child(div().text_size(u(12.5)).text_color(c.muted).child("Every conflict:")))
                        .child(crate::shell_widgets::segmented("cf-stance", &["Ours", "Theirs", "Both", "Neither"], 9, {
                            let w = weak.clone();
                            move |ix, _, cx| {
                                let s = [Stance::Ours, Stance::Theirs, Stance::Both, Stance::Dropped][ix];
                                w.update(cx, |v, cx| v.set_all(s, cx)).ok();
                            }
                        }, cx).w(u(if narrow { 250. } else { 280. })).flex_none())
                        .when(ai, |el| el.child(Button::new("cf-ai-file").small().ghost().icon(ico("sparkles")).label("Resolve with AI").loading(self.ai_busy.is_some()).on_click(cx.listener(|this, _, _, cx| this.ai_file(cx)))))
                        .when(self.regions.iter().any(|r| r.has_base), |el| {
                            el.child(gpui_component::checkbox::Checkbox::new("cf-base").checked(self.show_base).label("Base").on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.show_base = *v;
                                cx.notify();
                            })))
                        }),
                )
            })
            .into_any_element()
    }

    fn render_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let conflicted = self.conflicted(cx);
        let resolved = self.resolved.clone();
        let current = self.path.clone();
        let row = |ix: usize, path: &String, active: bool, cx: &mut Context<Self>| {
            let p = path.clone();
            let name = path.rsplit('/').next().unwrap_or(path).to_string();
            let dir = path.rsplit_once('/').map(|(d, _)| format!("{d}/")).unwrap_or_default();
            h_flex()
                .id(("cf-file", ix))
                .h(u(30.))
                .px(u(12.))
                .gap(u(6.))
                .cursor_pointer()
                .bg(if active { c.selected } else { transparent_black() })
                .hover(|s| if active { s } else { s.bg(c.hover) })
                .child(ico("triangle-alert").size(u(12.)).text_color(c.warning))
                .child(div().flex_none().text_size(u(13.)).child(name))
                .child(div().min_w_0().truncate().text_size(u(12.)).text_color(c.placeholder).child(dir))
                .on_click(cx.listener(move |this, _, _, cx| this.open_file(p.clone(), cx)))
        };
        let rows: Vec<_> = conflicted.iter().enumerate().map(|(ix, p)| row(ix, p, *p == current, cx)).collect();
        v_flex()
            .flex_none()
            .w(u(250.))
            .h_full()
            .bg(c.sidebar)
            .border_r_1()
            .border_color(c.border)
            .child(div().px(u(12.)).pt(u(12.)).pb(u(6.)).child(heading(format!("Conflicted files · {}", conflicted.len()), cx)))
            .child(div().id("cf-files").flex_1().min_h_0().overflow_y_scroll().child(v_flex().children(rows).when(conflicted.is_empty(), |el| el.child(div().px(u(12.)).text_size(u(13.)).text_color(c.muted).child("No conflicts left.")))))
            .when(!resolved.is_empty(), |el| {
                el.child(
                    v_flex()
                        .border_t_1()
                        .border_color(c.border)
                        .pb(u(8.))
                        .child(div().px(u(12.)).pt(u(10.)).pb(u(4.)).child(heading("Resolved", cx)))
                        .children(resolved.into_iter().enumerate().map(|(ix, p)| {
                            let path = p.clone();
                            h_flex()
                                .h(u(30.))
                                .px(u(12.))
                                .gap(u(6.))
                                .child(ico("circle-check").size(u(12.)).text_color(c.success))
                                .child(div().flex_1().min_w_0().truncate().text_size(u(13.)).text_color(c.muted).child(p.rsplit('/').next().unwrap_or(&p).to_string()))
                                .child(Button::new(("cf-reopen", ix)).small().ghost().label("Reopen").on_click(cx.listener(move |this, _, _, cx| this.reopen(path.clone(), cx))))
                        })),
                )
            })
            .into_any_element()
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        if let Some(e) = self.error.clone() {
            return v_flex().p(u(20.)).child(notice_bar(e, Tone::Bad, cx)).into_any_element();
        }
        let Some(file) = self.file.clone() else {
            return crate::review_view::skeleton_rows(5, cx).into_any_element();
        };
        let mut col = v_flex().p(u(16.)).gap(u(10.));
        // What the file as a whole is about, when there is nothing to pick line by line.
        let explain = if file.rerere {
            Some("Git remembered how a conflict like this was resolved before and did it again. Check it, then Accept.")
        } else if !file.stages.ours && file.conflict_count == 0 {
            Some("Your side deleted this file and theirs changed it. Keep it deleted, or take their file.")
        } else if !file.stages.theirs && file.conflict_count == 0 {
            Some("Their side deleted this file and yours changed it. Keep yours, or let it go.")
        } else if file.conflict_count == 0 {
            Some("There are no conflict markers to pick from (a binary file, or a merge driver). Take a whole side, or keep the file as it is on disk.")
        } else {
            None
        };
        if let Some(text) = explain {
            col = col.child(notice_bar(text, Tone::Wait, cx));
        }
        if file.lockfile {
            col = col.child(notice_bar("This is a lock file: take either side, then regenerate it with the package manager.", Tone::None, cx));
        }
        let font = crate::review_ui::code_font(cx);
        let size = crate::review_ui::code_size(cx);
        let row_h = crate::review_ui::code_row(cx);
        for (bix, block) in file.blocks.iter().enumerate() {
            match block {
                Block::Context { lines } => {
                    let fold = lines.len() > 8 && !self.unfolded.contains(&bix);
                    let shown: Vec<(usize, &String)> = if fold {
                        let first = if bix == 0 { 0 } else { 3 };
                        let last = if bix + 1 == file.blocks.len() { 0 } else { 3 };
                        lines.iter().enumerate().filter(|(i, _)| *i < first || *i >= lines.len() - last).collect()
                    } else {
                        lines.iter().enumerate().collect()
                    };
                    let hidden = lines.len() - shown.len();
                    let mut b = v_flex().rounded(px(4.)).bg(c.status_bar).font_family(font.clone()).text_size(size);
                    let split = shown.iter().position(|(i, _)| *i >= 3 && bix != 0).unwrap_or(shown.len());
                    for (k, (_, line)) in shown.iter().enumerate() {
                        if fold && k == split && hidden > 0 {
                            b = b.child(
                                h_flex()
                                    .id(("cf-unfold", bix))
                                    .h(row_h)
                                    .px(u(12.))
                                    .gap(u(6.))
                                    .cursor_pointer()
                                    .font_family(cx.theme().font_family.clone())
                                    .text_size(u(12.))
                                    .text_color(c.muted)
                                    .hover(|s| s.text_color(c.text))
                                    .child(ico("chevrons-up-down").size(u(12.)))
                                    .child(format!("{hidden} unchanged lines"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.unfolded.insert(bix);
                                        cx.notify();
                                    })),
                            );
                        }
                        b = b.child(div().h(row_h).px(u(12.)).flex().items_center().text_color(c.muted).whitespace_nowrap().child(SharedString::from((*line).clone())));
                    }
                    if fold && split == shown.len() && hidden > 0 {
                        b = b.child(div().id(("cf-unfold-end", bix)).h(row_h).px(u(12.)).cursor_pointer().text_size(u(12.)).text_color(c.muted).child(format!("⋯ {hidden} unchanged lines")).on_click(cx.listener(move |this, _, _, cx| {
                            this.unfolded.insert(bix);
                            cx.notify();
                        })));
                    }
                    col = col.child(b);
                }
                Block::Conflict { index, .. } => {
                    if let Some(rix) = self.regions.iter().position(|r| r.index == *index) {
                        col = col.child(self.render_region(rix, cx));
                    }
                }
            }
        }
        div().id("cf-body").size_full().overflow_y_scroll().track_scroll(&self.scroll).child(col).into_any_element()
    }

    fn render_region(&mut self, rix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let r = self.regions[rix].clone();
        let p = self.picks[rix].clone();
        let st = stance(&p);
        let active = rix == self.active;
        let edited = p.custom.is_some();
        let font = crate::review_ui::code_font(cx);
        let size = crate::review_ui::code_size(cx);
        let row_h = crate::review_ui::code_row(cx);
        let stages = self.file.as_ref().map(|f| f.stages).unwrap_or_default();
        let ai_busy = self.ai_busy == Some(rix);

        let side = |which: u8, cx: &mut Context<Self>| -> AnyElement {
            let (lines, keep, label, color, exists) = match which {
                0 => (&r.ours, &p.ours, format!("Ours · {}", r.ours_label), c.match_fg, stages.ours),
                1 => (&r.theirs, &p.theirs, format!("Theirs · {}", r.theirs_label), hsla(286. / 360., 0.6, 0.66, 1.), stages.theirs),
                _ => (&r.base, &Vec::new(), "Before either change".to_string(), c.muted, true),
            };
            let all = !keep.is_empty() && keep.iter().all(|x| *x);
            let any = keep.iter().any(|x| *x);
            let header = h_flex()
                .h(u(32.))
                .px(u(10.))
                .gap(u(8.))
                .bg(color.opacity(0.08))
                .border_b_1()
                .border_color(c.border)
                .when(which < 2, |el| {
                    el.child(
                        gpui_component::checkbox::Checkbox::new(SharedString::from(format!("cf-side-{rix}-{which}")))
                            .checked(all)
                            .indeterminate(any && !all)
                            .disabled(edited || lines.is_empty())
                            .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                let v = *v;
                                this.edit_pick(rix, |p| {
                                    let side = if which == 0 { &mut p.ours } else { &mut p.theirs };
                                    side.iter_mut().for_each(|x| *x = v);
                                }, cx);
                            })),
                    )
                })
                .child(div().flex_1().min_w_0().truncate().text_size(u(12.5)).text_color(color).child(label))
                .child(div().text_size(u(12.)).text_color(c.muted).child(format!("{} line{}", lines.len(), if lines.len() == 1 { "" } else { "s" })))
                .when(which == 0 && self.ai, |el| {
                    el.child(icon_btn(SharedString::from(format!("cf-ai-{rix}")), "sparkles", "Ask the model for this conflict").loading(ai_busy).on_click(cx.listener(move |this, _, _, cx| this.ai_region(rix, cx))))
                });
            let mut body = v_flex().font_family(font.clone()).text_size(size);
            if !exists {
                body = body.child(div().p(u(10.)).font_family(cx.theme().font_family.clone()).text_size(u(12.5)).text_color(c.muted).child("This file is not on this side — it was deleted."));
            } else if lines.is_empty() {
                body = body.child(div().h(row_h).px(u(10.)).flex().items_center().font_family(cx.theme().font_family.clone()).text_size(u(12.)).text_color(c.placeholder).child("(no lines)"));
            }
            for (li, line) in lines.iter().enumerate() {
                let kept = keep.get(li).copied().unwrap_or(false);
                body = body.child(
                    h_flex()
                        .h(row_h)
                        .px(u(6.))
                        .gap(u(6.))
                        .bg(if which < 2 && kept && !edited { color.opacity(0.10) } else { transparent_black() })
                        .when(which < 2, |el| {
                            el.child(
                                gpui_component::checkbox::Checkbox::new(SharedString::from(format!("cf-l-{rix}-{which}-{li}")))
                                    .checked(kept)
                                    .disabled(edited)
                                    .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                        let v = *v;
                                        this.edit_pick(rix, |p| {
                                            let side = if which == 0 { &mut p.ours } else { &mut p.theirs };
                                            if let Some(x) = side.get_mut(li) {
                                                *x = v;
                                            }
                                        }, cx);
                                    })),
                            )
                        })
                        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_color(if which < 2 && !kept { c.placeholder } else { c.text }).child(SharedString::from(line.clone()))),
                );
            }
            v_flex().flex_1().min_w_0().child(header).child(body).into_any_element()
        };

        let ours_col = side(0, cx);
        let theirs_col = side(1, cx);
        let base_col = (self.show_base && r.has_base).then(|| side(2, cx));
        let stance_label = match st {
            Stance::Ours => "keeps ours",
            Stance::Theirs => "keeps theirs",
            Stance::Both => "keeps both",
            Stance::Dropped => "drops both",
            Stance::Mixed => "picked line by line",
            Stance::Edited => "AI or hand edit",
        };
        v_flex()
            .id(("cf-region", rix))
            .rounded(px(6.))
            .border_1()
            .border_color(if active { c.accent.opacity(0.7) } else if p.touched { c.border } else { c.warning.opacity(0.5) })
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.active != rix {
                    this.active = rix;
                    cx.notify();
                }
            }))
            .child(
                h_flex()
                    .h(u(34.))
                    .px(u(10.))
                    .gap(u(8.))
                    .bg(c.title_bar)
                    .border_b_1()
                    .border_color(c.border)
                    .child(div().text_size(u(12.5)).font_weight(FontWeight::MEDIUM).text_color(c.text).child(format!("Conflict {}", rix + 1)))
                    .child(div().text_size(u(12.5)).text_color(if p.touched { c.muted } else { c.warning }).child(if p.touched { stance_label.to_string() } else { "not decided yet".to_string() }))
                    .when_some(r.trivial.clone(), |el, t| el.child(pill(if t == "whitespace" { "whitespace-only, took ours" } else { "same on both sides, took ours" }, c.success)))
                    .child(div().flex_1())
                    .when(edited, |el| el.child(Button::new(("cf-drop-edit", rix)).small().ghost().icon(ico("undo-2")).label("Drop the edit").on_click(cx.listener(move |this, _, _, cx| this.edit_pick(rix, |p| p.custom = None, cx)))))
                    .when(!edited && matches!(st, Stance::Both | Stance::Mixed), |el| {
                        el.child(Button::new(("cf-order", rix)).small().ghost().icon(ico("arrow-up-down")).label(if p.ours_first { "Ours first" } else { "Theirs first" }).on_click(cx.listener(move |this, _, _, cx| this.edit_pick(rix, |p| p.ours_first = !p.ours_first, cx))))
                    })
                    .child(Button::new(("cf-take-ours", rix)).small().ghost().label("Ours").on_click(cx.listener(move |this, _, _, cx| this.edit_pick(rix, |p| set_stance(p, Stance::Ours), cx))))
                    .child(Button::new(("cf-take-theirs", rix)).small().ghost().label("Theirs").on_click(cx.listener(move |this, _, _, cx| this.edit_pick(rix, |p| set_stance(p, Stance::Theirs), cx))))
                    .child(Button::new(("cf-take-both", rix)).small().ghost().label("Both").on_click(cx.listener(move |this, _, _, cx| this.edit_pick(rix, |p| set_stance(p, Stance::Both), cx)))),
            )
            .child(
                h_flex()
                    .items_start()
                    .child(ours_col)
                    .when_some(base_col, |el, b| el.child(div().w(px(1.)).h_full().bg(c.border)).child(b))
                    .child(div().w(px(1.)).self_stretch().bg(c.border))
                    .child(theirs_col),
            )
            .when_some(p.custom.clone(), |el, lines| {
                el.child(
                    v_flex()
                        .border_t_1()
                        .border_color(c.border)
                        .bg(c.accent_soft)
                        .child(div().px(u(10.)).py(u(6.)).text_size(u(12.)).text_color(c.muted).child("What gets written here"))
                        .child(v_flex().pb(u(6.)).font_family(font.clone()).text_size(size).children(lines.into_iter().map(|l| div().h(row_h).px(u(12.)).flex().items_center().whitespace_nowrap().child(SharedString::from(l))))),
                )
            })
            .into_any_element()
    }

    fn render_result(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let open = self.result_open;
        let edits = self.picks.iter().any(|p| p.custom.is_some());
        let text = self.preview.clone().unwrap_or_default();
        let lines = text.lines().count();
        let font = crate::review_ui::code_font(cx);
        let size = crate::review_ui::code_size(cx);
        let row_h = crate::review_ui::code_row(cx);
        v_flex()
            .flex_none()
            .when(open, |el| el.h(relative(0.3)))
            .border_t_1()
            .border_color(c.border)
            .child(
                h_flex()
                    .id("cf-result-head")
                    .h(u(34.))
                    .px(u(14.))
                    .gap(u(8.))
                    .cursor_pointer()
                    .bg(c.title_bar)
                    .child(ico(if open { "chevron-down" } else { "chevron-right" }).size(u(14.)).text_color(c.muted))
                    .child(div().text_size(u(13.)).text_color(c.text).child("Result — what gets written"))
                    .child(div().text_size(u(12.)).text_color(c.muted).child(format!("{lines} lines")))
                    .when(edits, |el| el.child(pill("includes AI or hand edits", c.match_fg)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.result_open = !this.result_open;
                        cx.notify();
                    })),
            )
            .when(open, |el| {
                el.child(
                    div().id("cf-result").flex_1().min_h_0().overflow_y_scroll().bg(c.status_bar).child(
                        v_flex().py(u(6.)).font_family(font).text_size(size).children(text.lines().enumerate().map(|(i, l)| {
                            h_flex()
                                .h(row_h)
                                .child(div().w(u(48.)).flex_none().pr(u(10.)).text_right().text_color(c.placeholder).child((i + 1).to_string()))
                                .child(div().whitespace_nowrap().text_color(c.text).child(SharedString::from(l.to_string())))
                        })),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Focusable for ConflictView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ConflictView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let bar = self.render_bar(cx);
        let rail = self.render_rail(cx);
        let body = self.render_body(cx);
        let result = (!self.regions.is_empty()).then(|| self.render_result(cx));
        v_flex()
            .id("conflict-view")
            .key_context("ConflictView")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .size_full()
            .bg(c.bg)
            .text_color(c.text)
            .child(crate::shell_widgets::width_probe(cx.entity().downgrade(), |this: &mut Self| &mut this.width))
            .child(bar)
            .child(h_flex().flex_1().min_h_0().items_start().when(self.width >= 760., |el| el.child(rail)).child(v_flex().flex_1().min_w_0().h_full().child(div().flex_1().min_h_0().child(body)).children(result)))
    }
}
