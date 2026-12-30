//! The Home tab: a greeting, the week in numbers, a year of commits across every project, the
//! projects themselves, and what needs a look (reviews waiting on you from the forge inbox,
//! unpushed work, trunks behind, old stashes, branches whose upstream is gone). Loaded with
//! `home_summary` + `forge_inbox`; kept for a minute, refreshed on demand. OWNER: core agent.
use crate::project::Project;
use crate::review_model::{now_secs, Tone};
use crate::review_ui::*;
use crate::review_view::icon_btn;
use crate::state;
use crate::theme::{u, ui};
use crate::views::CenterItem;
use gitnoob_core::commands;
use gitnoob_core::forge::Inbox;
use gitnoob_core::home::{HomeSummary, RepoCard};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use std::path::PathBuf;

pub enum HomeEvent {
    /// Open this repository as a project tab.
    OpenRepo(std::path::PathBuf),
}

pub struct HomeView {
    focus: FocusHandle,
    summary: Option<HomeSummary>,
    inbox: Option<Inbox>,
    loading: bool,
    error: Option<String>,
    loaded_at: i64,
    filter: Entity<InputState>,
    tips_seed: usize,
    /// The wall-clock hour for the greeting, read when the page loads.
    hour: u32,
    _subs: Vec<Subscription>,
}

impl EventEmitter<HomeEvent> for HomeView {}

const TIPS: &[(&str, &str)] = &[
    ("⌘P", "Type part of a name to jump to any repository you have opened, tab or not."),
    ("Undo", "The undo button in the toolbar works on git itself: the merge, the reset, the branch you just deleted."),
    ("Tab", "Reading a diff and want the rest of the file? Tab shows the whole file with the changes still marked."),
    ("⌘F", "Search the commit list by message, author or hash — and step through the matches."),
    ("⇧⌘L", "Pull puts your uncommitted work aside first and hands it back afterwards."),
    ("⌥⌘S", "Stash everything, staged work included, without touching the command line."),
    ("⌘B", "Start a branch from wherever you are standing."),
    ("⇧-click", "Shift-click marks a run of commits in the list; hold ⌘ to add one on its own."),
    ("2×click", "Double-click a branch chip in the commit list to check that branch out."),
    ("⌘1…9", "Project tabs answer to their number, left to right."),
    ("⇧⌘F", "Fetch every remote at once — or let the app do it on a timer, in settings."),
    ("⌘+ / ⌘−", "The whole window scales, and it opens at the size and zoom you left it."),
    ("drag", "Drag a tab sideways to reorder your projects. The order is remembered."),
    ("drag", "Drag the edge of the sidebar or the panel to resize it."),
    ("blame", "Annotate an open file with Git Blame to see who last changed each line. Click a name to open its commit."),
    ("2×click", "Stashes sit in the sidebar. Double-click one to put it back and still keep it."),
    ("PR", "Pull requests from your forge open in the window — the conversation, the checks and the diff."),
    ("AI", "Point the app at a model in settings and it will write a commit message from what you staged."),
    ("profiles", "Profiles keep accounts apart: name, email, signing key and its own set of tabs."),
    ("Tab", "A failed merge opens the resolver, where Tab hops to the next conflict nobody has decided."),
    ("rebase", "Rebasing is a plan you can see: drag commits into order, squash or reword, then run it."),
];

impl HomeView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter projects"));
        let subs = vec![cx.subscribe(&filter, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        })];
        let mut this = HomeView {
            focus: cx.focus_handle(),
            summary: None,
            inbox: None,
            loading: false,
            error: None,
            loaded_at: 0,
            filter,
            tips_seed: (now_secs() as usize / 3600) % TIPS.len(),
            hour: local_hour(),
            _subs: subs,
        };
        this.load(false, cx);
        this
    }

    /// Reloads unless the data is under a minute old (or `force`).
    pub fn load(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.loading || (!force && now_secs() - self.loaded_at < 60) {
            return;
        }
        self.loading = true;
        self.error = None;
        self.hour = local_hour();
        cx.notify();
        let summary = state::call(cx, |s| commands::home_summary(s));
        cx.spawn(async move |this, cx| {
            let result = summary.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                this.loaded_at = now_secs();
                match result {
                    Ok(s) => this.summary = Some(s),
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
                // The inbox asks every account's forge: in the background, after the page.
                let inbox = state::call(cx, |s| commands::forge_inbox(s));
                cx.spawn(async move |this, cx| {
                    let inbox = inbox.await.ok();
                    this.update(cx, |this, cx| {
                        this.inbox = inbox;
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            })
            .ok();
        })
        .detach();
    }

    /// The next open reloads (something changed a repository). For the shell to call.
    pub fn stale(&mut self) {
        self.loaded_at = 0;
    }

    fn open(&mut self, path: &str, cx: &mut Context<Self>) {
        cx.emit(HomeEvent::OpenRepo(PathBuf::from(path)));
    }

    fn forget(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(s) = self.summary.as_mut() {
            s.repos.retain(|r| r.path != path);
        }
        cx.notify();
        let task = state::call(cx, move |s| commands::project_forget(s, path));
        cx.spawn(async move |_, cx| {
            if task.await.is_ok() {
                cx.update(state::reload_config);
            }
        })
        .detach();
    }

    fn render_heatmap(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let days: std::rc::Rc<Vec<u32>> = std::rc::Rc::new(self.summary.as_ref().map(|s| s.stats.days.clone()).unwrap_or_else(|| vec![0; 371]));
        let today = now_secs().div_euclid(86400);
        let weekday = ((today + 3).rem_euclid(7)) as usize; // Monday = 0
        let last = 52 * 7 + weekday;
        let level_color = |n: u32| -> Hsla {
            let a = match n {
                0 => return c.elevated,
                1 => 0.35,
                2..=3 => 0.55,
                4..=6 => 0.78,
                _ => 1.0,
            };
            c.success.opacity(a)
        };
        let cell = 11.;
        let columns = (0..53).map(|col| {
            let days = days.clone();
            v_flex().gap(px(3.)).children((0..7).map(move |row| {
                let k = col * 7 + row;
                if k > last {
                    return div().size(u(cell)).into_any_element();
                }
                let ago = (last - k) as i64;
                let idx = days.len() as i64 - 1 - ago;
                let n = if idx >= 0 { days[idx as usize] } else { 0 };
                let date = civil(today - ago);
                let tip = format!("{} commit{} · {}", if n == 0 { "No".to_string() } else { n.to_string() }, if n == 1 { "" } else { "s" }, date.label());
                div()
                    .id(("heat", k))
                    .size(u(cell))
                    .rounded(px(2.))
                    .bg(level_color(n))
                    .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                    .into_any_element()
            }))
        });
        // Month names under the first column of each month.
        let months = (0..53).map(|col| {
            let ago = (last - col * 7) as i64;
            let d = civil(today - ago);
            let first_col = d.day <= 7;
            div().w(u(cell)).flex_none().whitespace_nowrap().text_size(u(11.)).text_color(c.muted).when(first_col, |el| el.child(d.month_name()))
        });
        let legend = h_flex().gap(px(3.)).text_size(u(11.5)).text_color(c.muted).child("Less").children([0, 1, 2, 4, 7].map(|n| div().size(u(cell)).rounded(px(2.)).bg(level_color(n)))).child("More");
        let author = self.summary.as_ref().and_then(|s| s.author.clone());
        let uncounted = self.summary.as_ref().map(|s| s.uncounted.len()).unwrap_or(0);
        v_flex()
            .gap(u(10.))
            .child(
                h_flex()
                    .gap(u(10.))
                    .child(heading("A year of commits, across everything", cx))
                    .when_some(author, |el, a| el.child(div().text_size(u(12.)).text_color(c.placeholder).child(a)))
                    .when(uncounted > 0, |el| el.child(div().text_size(u(12.)).text_color(c.warning).child(format!("{uncounted} not counted: no commit email set"))))
                    .child(div().flex_1())
                    .child(legend),
            )
            .child(h_flex().gap(px(3.)).children(columns))
            .child(h_flex().gap(px(3.)).children(months))
            .into_any_element()
    }

    fn render_projects(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let q = self.filter.read(cx).value().to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let open: Vec<String> = state::config(cx).active().map(|p| p.projects.iter().map(|x| x.path.clone()).collect()).unwrap_or_default();
        let repos: Vec<RepoCard> = self
            .summary
            .as_ref()
            .map(|s| s.repos.iter().filter(|r| words.iter().all(|w| format!("{} {}", crate::shell_store::project_name(cx, &r.path), r.path).to_lowercase().contains(w))).cloned().collect())
            .unwrap_or_default();
        let total = self.summary.as_ref().map(|s| s.repos.len()).unwrap_or(0);
        let mono = cx.theme().mono_font_family.clone();
        let mut list = v_flex();
        if self.summary.is_none() {
            list = list.children((0..6).map(|i| h_flex().h(u(44.)).gap(u(10.)).px(u(10.)).child(div().size(u(26.)).rounded(px(6.)).bg(c.elevated)).child(skeleton_bar(140. + (i as f32 * 23.) % 90., cx))));
        } else if repos.is_empty() {
            list = list.child(div().p(u(12.)).text_size(u(13.5)).text_color(c.muted).child(if total == 0 { "Nothing opened yet — Open or Clone one." } else { "Nothing matches." }));
        }
        for (ix, r) in repos.into_iter().enumerate() {
            let is_open = open.contains(&r.path);
            let path = r.path.clone();
            let forget_path = r.path.clone();
            let exists = r.exists;
            let name = crate::shell_store::project_name(cx, &r.path);
            let tint = hsla(crate::review_model::hue(&name), 0.45, 0.55, 1.);
            list = list.child(
                h_flex()
                    .id(("home-repo", ix))
                    .group("home-repo")
                    .h(u(46.))
                    .px(u(10.))
                    .gap(u(10.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hover))
                    .child(
                        div()
                            .flex_none()
                            .size(u(28.))
                            .rounded(px(6.))
                            .bg(tint.opacity(0.18))
                            .text_color(tint)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(u(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap(u(8.))
                                    .child(div().text_size(u(14.)).text_color(c.text).child(name.clone()))
                                    .child(if exists {
                                        div().px(u(6.)).h(u(18.)).flex().items_center().rounded(px(3.)).bg(c.elevated).font_family(mono.clone()).text_size(u(11.5)).text_color(c.muted).child(r.branch.clone())
                                    } else {
                                        div().text_size(u(12.)).text_color(c.danger).child("not on disk")
                                    }),
                            )
                            .child(div().truncate().text_size(u(12.)).text_color(c.placeholder).child(r.path.clone())),
                    )
                    .when(r.dirty > 0, |el| el.child(h_flex().gap(u(3.)).text_size(u(12.)).text_color(c.warning).child(ico("pencil").size(u(11.))).child(r.dirty.to_string())))
                    .when(r.ahead > 0, |el| el.child(div().text_size(u(12.)).text_color(c.match_fg).child(format!("↑{}", r.ahead))))
                    .when(r.behind > 0, |el| el.child(div().text_size(u(12.)).text_color(c.muted).child(format!("↓{}", r.behind))))
                    .child(div().w(u(80.)).flex_none().text_right().text_size(u(12.)).text_color(c.muted).child(if is_open {
                        "open".to_string()
                    } else if r.last_commit > 0 {
                        crate::review_model::when_secs(r.last_commit)
                    } else {
                        String::new()
                    }))
                    .when(!is_open, |el| {
                        el.child(
                            div().invisible().group_hover("home-repo", |s| s.visible()).child(
                                icon_btn(("home-forget", ix), "x", format!("Take {name} off the list")).on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.forget(forget_path.clone(), cx);
                                })),
                            ),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if exists {
                            this.open(&path, cx);
                        }
                    })),
            );
        }
        v_flex()
            .gap(u(8.))
            .child(h_flex().gap(u(10.)).child(heading(format!("Projects · {total}"), cx)).child(div().flex_1()).child(div().w(u(220.)).child(crate::shell_widgets::text_input(&self.filter))))
            .child(list)
            .into_any_element()
    }

    fn render_needs(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        let gitlab_hosts = |host: &str| host.contains("gitlab");
        if let Some(inbox) = &self.inbox {
            for (ix, row) in inbox.rows.iter().enumerate() {
                let (icon, what, tone) = match row.kind.as_str() {
                    "requested" => ("eye", "Review requested", Tone::Wait),
                    "failing" => ("circle-x", "Checks failing", Tone::Bad),
                    _ => ("message-square", "Changes requested", Tone::Bad),
                };
                let title = format!("{what}: {}", row.review.title);
                let sub = format!("{} {}", row.repo, review_ref(row.review.number, gitlab_hosts(&row.host)));
                let action: AnyElement = match row.path.clone() {
                    Some(path) => {
                        let number = row.review.number;
                        Button::new(("home-review", ix))
                            .small()
                            .outline()
                            .label("Review")
                            .on_click(move |_, window, cx| with_project(PathBuf::from(&path), window, cx, move |p, _, cx| p.update(cx, |p, cx| p.open(CenterItem::Review { number: number as u64 }, cx))))
                            .into_any_element()
                    }
                    None => {
                        let url = row.review.url.clone();
                        Button::new(("home-review", ix)).small().ghost().label("Open").on_click(move |_, _, cx| open_url(&url, cx)).into_any_element()
                    }
                };
                rows.push(need_row(icon, tone, title, sub, action, cx));
            }
        }
        if let Some(summary) = &self.summary {
            for (rix, r) in summary.repos.iter().enumerate().filter(|(_, r)| r.exists) {
                let path = r.path.clone();
                let name = crate::shell_store::project_name(cx, &r.path);
                let id = |n: usize| rix * 100 + n;
                if !r.gone.is_empty() && r.dirty == 0 && r.ahead == 0 && r.behind == 0 && false {
                    continue;
                }
                if r.dirty > 0 {
                    let p = path.clone();
                    rows.push(need_row("pencil", Tone::Wait, format!("{} uncommitted change{}", r.dirty, if r.dirty == 1 { "" } else { "s" }), name.clone(), Button::new(("home-open", id(1))).small().ghost().label("Open").on_click(cx.listener(move |this, _, _, cx| this.open(&p, cx))).into_any_element(), cx));
                }
                if r.ahead > 0 {
                    let p = path.clone();
                    rows.push(need_row("arrow-up", Tone::Wait, format!("{} commit{} not pushed on {}", r.ahead, if r.ahead == 1 { "" } else { "s" }, r.branch), name.clone(), Button::new(("home-push", id(2))).small().outline().label("Push").on_click(move |_, window, cx| with_project(PathBuf::from(&p), window, cx, |p, window, cx| crate::ops::push_current(&p, window, cx))).into_any_element(), cx));
                }
                for (bix, b) in r.unpushed.iter().enumerate().filter(|(_, b)| b.name != r.branch) {
                    let p = path.clone();
                    let branch = b.name.clone();
                    rows.push(need_row("git-branch", Tone::Wait, format!("{} has {} commit{} no remote has", b.name, b.count, if b.count == 1 { "" } else { "s" }), name.clone(), Button::new(("home-push-b", id(10 + bix))).small().outline().label("Push").on_click(move |_, window, cx| {
                        let branch = branch.clone();
                        with_project(PathBuf::from(&p), window, cx, move |p, _, cx| crate::ops::push_branch(&p, branch, true, cx))
                    }).into_any_element(), cx));
                }
                if r.trunk_behind > 0 {
                    if let Some(trunk) = r.trunk.clone() {
                        let p = path.clone();
                        rows.push(need_row("arrow-down", Tone::None, format!("{trunk} is {} behind", r.trunk_behind), name.clone(), Button::new(("home-pull", id(3))).small().outline().label("Pull").on_click(move |_, window, cx| {
                            let trunk = trunk.clone();
                            with_project(PathBuf::from(&p), window, cx, move |p, _, cx| {
                                p.update(cx, |p, cx| p.op("Pulling…", move |s| commands::pull_branch(s, trunk, None).map(|_| ()), |_, _, _| {}, cx))
                            })
                        }).into_any_element(), cx));
                    }
                }
                if r.old_stashes > 0 {
                    let p = path.clone();
                    rows.push(need_row("archive", Tone::None, format!("{} stash{} older than two weeks (oldest {} days)", r.old_stashes, if r.old_stashes == 1 { "" } else { "es" }, r.oldest_stash_days), name.clone(), Button::new(("home-stash", id(4))).small().ghost().label("Open").on_click(cx.listener(move |this, _, _, cx| this.open(&p, cx))).into_any_element(), cx));
                }
                if !r.gone.is_empty() {
                    let p = path.clone();
                    let names = r.gone.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                    rows.push(need_row("git-branch", Tone::None, format!("Branches whose upstream is gone: {names}"), name.clone(), Button::new(("home-gone", id(5))).small().ghost().label("Open").on_click(cx.listener(move |this, _, _, cx| this.open(&p, cx))).into_any_element(), cx));
                }
            }
        }
        let more = rows.len().saturating_sub(8);
        rows.truncate(8);
        let errors: Vec<String> = self.inbox.as_ref().map(|i| i.errors.clone()).unwrap_or_default();
        v_flex()
            .gap(u(8.))
            .child(heading("Needs a look", cx))
            .when(rows.is_empty() && self.summary.is_some(), |el| el.child(div().py(u(6.)).text_size(u(13.5)).text_color(c.muted).child("Nothing waiting — everything is committed and pushed.")))
            .when(self.summary.is_none(), |el| el.children((0..3).map(|_| h_flex().h(u(44.)).gap(u(10.)).child(div().size(u(22.)).rounded_full().bg(c.elevated)).child(skeleton_bar(200., cx)))))
            .child(v_flex().gap(u(2.)).children(rows))
            .when(more > 0, |el| el.child(div().text_size(u(12.5)).text_color(c.muted).child(format!("and {more} more…"))))
            .children(errors.into_iter().map(|e| div().text_size(u(12.)).text_color(c.warning).child(format!("Could not ask {e}"))))
            .into_any_element()
    }
}

fn need_row(icon: &str, tone: Tone, title: String, sub: String, action: AnyElement, cx: &App) -> AnyElement {
    let c = ui(cx);
    let color = tone_color(tone, cx);
    h_flex()
        .min_h(u(46.))
        .gap(u(10.))
        .px(u(10.))
        .rounded(px(6.))
        .hover(|s| s.bg(c.hover))
        .child(div().flex_none().size(u(26.)).rounded_full().bg(color.opacity(0.14)).flex().items_center().justify_center().child(ico(icon).size(u(13.)).text_color(color)))
        .child(v_flex().flex_1().min_w_0().child(div().truncate().text_size(u(13.5)).text_color(c.text).child(title)).child(div().truncate().text_size(u(12.)).text_color(c.placeholder).child(sub)))
        .child(action)
        .into_any_element()
}

/// Opens the repository at `path` (or switches to its tab), then runs `f` with its project once
/// the tab exists.
pub fn with_project(path: PathBuf, window: &mut Window, cx: &mut App, f: impl FnOnce(Entity<Project>, &mut Window, &mut App) + 'static) {
    crate::app::open_repo(path.clone(), window, cx);
    let root = gitnoob_core::state::discover_workdir(&path).unwrap_or(path);
    window
        .spawn(cx, async move |cx| {
            // Opening is a background call; wait (briefly, bounded) for the tab to appear.
            for _ in 0..50 {
                let found = cx
                    .update(|_, cx| crate::app::shell(cx).and_then(|s| s.read(cx).tabs.iter().find(|t| t.project.read(cx).root == root).map(|t| t.project.clone())))
                    .ok()
                    .flatten();
                if let Some(project) = found {
                    cx.update(|window, cx| f(project, window, cx)).ok();
                    return;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            }
        })
        .detach();
}

/// A calendar date from days since the epoch.
struct Civil {
    year: i64,
    month: u32,
    day: u32,
    weekday: usize,
}

impl Civil {
    fn month_name(&self) -> &'static str {
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(self.month - 1) as usize]
    }
    fn label(&self) -> String {
        let wd = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][self.weekday];
        let _ = self.year;
        format!("{wd}, {} {}", self.day, self.month_name())
    }
}

fn civil(days: i64) -> Civil {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    Civil { year, month, day, weekday: ((days + 3).rem_euclid(7)) as usize }
}

fn short(n: u64) -> String {
    if n >= 1000 { format!("{:.1}k", n as f64 / 1000.).replace(".0k", "k") } else { n.to_string() }
}

impl Focusable for HomeView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HomeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let config = state::config(cx).clone();
        let first_name = config.active().and_then(|p| p.git_name.clone()).and_then(|n| n.split_whitespace().next().map(str::to_string));
        let hour = self.hour;
        let greeting = match hour {
            0..=5 => "Still up",
            6..=11 => "Good morning",
            12..=17 => "Good afternoon",
            _ => "Good evening",
        };
        let greeting = match first_name {
            Some(n) => format!("{greeting}, {n}"),
            None => greeting.to_string(),
        };
        let open_count = config.active().map(|p| p.projects.len()).unwrap_or(0);
        let (repos, loose) = self
            .summary
            .as_ref()
            .map(|s| (s.repos.len(), s.repos.iter().filter(|r| r.dirty > 0 || r.ahead > 0 || !r.unpushed.is_empty() || !r.gone.is_empty()).count()))
            .unwrap_or((0, 0));
        let stats = self.summary.as_ref().map(|s| s.stats.clone());
        let tips: Vec<(&str, &str)> = (0..3).map(|i| TIPS[(self.tips_seed + i * 7) % TIPS.len()]).collect();

        div().id("home").size_full().bg(c.bg).overflow_y_scroll().child(
            v_flex()
                .w_full()
                .max_w(u(1080.))
                .mx_auto()
                .px(u(32.))
                .py(u(28.))
                .gap(u(26.))
                // Header.
                .child(
                    h_flex()
                        .gap(u(10.))
                        .child(
                            v_flex()
                                .flex_1()
                                .gap(u(4.))
                                .child(div().text_size(u(24.)).font_weight(FontWeight::SEMIBOLD).text_color(c.text).child(greeting))
                                .child(div().text_size(u(13.5)).text_color(c.muted).child(format!("{repos} repositor{} · {open_count} open · {loose} loose end{}", if repos == 1 { "y" } else { "ies" }, if loose == 1 { "" } else { "s" }))),
                        )
                        .child(icon_btn("home-settings", "settings", "Settings").on_click(|_, window, cx| crate::settings_view::open(Some("profiles"), window, cx)))
                        .child(icon_btn("home-refresh", "refresh-cw", "Refresh").loading(self.loading).on_click(cx.listener(|this, _, _, cx| this.load(true, cx))))
                        .child(Button::new("home-clone").outline().icon(ico("download")).label("Clone").on_click(|_, window, cx| crate::dialogs::clone_dialog(window, cx)))
                        .child(Button::new("home-init").outline().icon(ico("plus")).label("New").on_click(|_, window, cx| crate::dialogs::init_dialog(window, cx)))
                        .child(Button::new("home-open").primary().icon(ico("folder-open")).label("Open").on_click(|_, window, cx| {
                            if let Some(shell) = crate::app::shell(cx) {
                                shell.update(cx, |s, cx| s.prompt_open(window, cx));
                            }
                        })),
                )
                .when_some(self.error.clone(), |el, e| el.child(notice_bar(e, Tone::Bad, cx)))
                // The week in numbers.
                .child(
                    h_flex()
                        .gap(u(22.))
                        .text_size(u(14.))
                        .text_color(c.text)
                        .when_some(stats.clone(), |el, s| {
                            let diff = s.week as i64 - s.previous_week as i64;
                            el.child(stat(s.week.to_string(), "commits this week", cx))
                                .when(diff != 0, |el| el.child(div().text_size(u(13.)).text_color(if diff > 0 { c.success } else { c.danger }).child(format!("{}{} {} than last week", if diff > 0 { "↑" } else { "↓" }, diff.abs(), if diff > 0 { "more" } else { "fewer" }))))
                                .child(stat(s.streak.to_string(), "day streak", cx))
                                .child(stat(format!("+{} −{}", short(s.added), short(s.removed)), "lines", cx))
                        })
                        .when(stats.is_none(), |el| el.child(skeleton_bar(380., cx))),
                )
                .child(self.render_heatmap(cx))
                .child(
                    h_flex()
                        .items_start()
                        .gap(u(32.))
                        .child(div().flex_1().min_w_0().child(self.render_projects(cx)))
                        .child(div().w(u(380.)).flex_none().child(self.render_needs(cx))),
                )
                // Tips.
                .child(
                    v_flex()
                        .gap(u(8.))
                        .child(h_flex().child(div().flex_1().child(heading("Did you know", cx))).child(icon_btn("home-tips", "refresh-ccw", "Other tips").on_click(cx.listener(|this, _, _, cx| {
                            this.tips_seed = (this.tips_seed + 3) % TIPS.len();
                            cx.notify();
                        }))))
                        .child(h_flex().gap(u(12.)).items_start().children(tips.into_iter().map(|(keys, text)| {
                            v_flex().flex_1().min_w_0().gap(u(8.)).p(u(14.)).rounded(px(6.)).border_1().border_color(c.border).child(h_flex().child(crate::shell_widgets::keycap(keys, cx))).child(div().w_full().text_size(u(13.)).text_color(c.muted).child(text))
                        }))),
                )
                .when_some(stats, |el, s| {
                    el.child(div().text_size(u(12.5)).text_color(c.placeholder).child(format!("longest streak {} day{} · {} commits in the last year", s.best_streak, if s.best_streak == 1 { "" } else { "s" }, s.days.iter().sum::<u32>())))
                }),
        )
    }
}

fn stat(value: String, label: &'static str, cx: &App) -> Div {
    let c = ui(cx);
    h_flex().gap(u(6.)).items_baseline().child(div().text_size(u(18.)).font_weight(FontWeight::SEMIBOLD).text_color(c.text).child(value)).child(div().text_size(u(13.)).text_color(c.muted).child(label))
}

/// The hour on the wall clock, from the `date` the system keeps (no timezone crate here).
fn local_hour() -> u32 {
    std::process::Command::new("date")
        .arg("+%H")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(12)
}
