//! The small dialogs: branch, start work, tag, clone, init, remote, submodule, worktree, stash
//! with a message, delete branch, drop stash, remove worktree, reset, tidy, dropped stashes,
//! reflog. Built on one form view (fields, checkboxes, a choice, notes). OWNER: shell agent.
use crate::assets::Lucide;
use crate::ops;
use crate::project::Project;
use crate::shell_toasts;
use crate::shell_widgets::{hairline, hint, text_input};
use crate::state;
use crate::theme::{u, ui};
use gitnoob_core::commands as cmd;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{Icon, WindowExt as _, h_flex, v_flex};
use std::rc::Rc;

// ------------------------------------------------------------------------------ form view

pub struct Values {
    pub fields: Vec<String>,
    pub checks: Vec<bool>,
    pub choice: usize,
    pub picked: Vec<bool>,
}

type Submit = Rc<dyn Fn(Values, &mut Window, &mut App) -> Result<(), String>>;

struct Field {
    label: SharedString,
    input: Entity<InputState>,
    hint: Option<SharedString>,
    browse: bool,
}

pub struct Form {
    fields: Vec<Field>,
    checks: Vec<(SharedString, bool, Option<SharedString>)>,
    choices: Vec<(SharedString, SharedString)>,
    choice: usize,
    /// A list of rows with checkboxes (tidy).
    picks: Vec<(SharedString, SharedString, bool)>,
    notes: Vec<(SharedString, bool)>,
    ok: SharedString,
    danger: bool,
    error: Option<SharedString>,
    submit: Submit,
    focused: bool,
    _subs: Vec<Subscription>,
}

pub struct FormSpec {
    pub title: SharedString,
    pub width: f32,
    pub fields: Vec<(&'static str, String, String, Option<&'static str>)>,
    pub browse_field: Option<usize>,
    pub checks: Vec<(String, bool, Option<String>)>,
    pub choices: Vec<(String, String)>,
    pub choice: usize,
    pub picks: Vec<(String, String, bool)>,
    pub notes: Vec<(String, bool)>,
    pub ok: &'static str,
    pub danger: bool,
}

impl FormSpec {
    pub fn new(title: impl Into<SharedString>, ok: &'static str) -> Self {
        FormSpec { title: title.into(), width: 480., fields: Vec::new(), browse_field: None, checks: Vec::new(), choices: Vec::new(), choice: 0, picks: Vec::new(), notes: Vec::new(), ok, danger: false }
    }
    pub fn field(mut self, label: &'static str, initial: impl Into<String>, placeholder: impl Into<String>, hint: Option<&'static str>) -> Self {
        self.fields.push((label, initial.into(), placeholder.into(), hint));
        self
    }
    pub fn check(mut self, label: impl Into<String>, on: bool, hint: Option<String>) -> Self {
        self.checks.push((label.into(), on, hint));
        self
    }
    pub fn choice(mut self, label: impl Into<String>, hint: impl Into<String>) -> Self {
        self.choices.push((label.into(), hint.into()));
        self
    }
    pub fn note(mut self, text: impl Into<String>, warn: bool) -> Self {
        self.notes.push((text.into(), warn));
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

pub fn open_form(spec: FormSpec, window: &mut Window, cx: &mut App, submit: impl Fn(Values, &mut Window, &mut App) -> Result<(), String> + 'static) {
    let submit: Submit = Rc::new(submit);
    let browse = spec.browse_field;
    let form = cx.new(|cx| {
        let mut subs = Vec::new();
        let fields: Vec<Field> = spec
            .fields
            .iter()
            .enumerate()
            .map(|(i, (label, initial, placeholder, hint))| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()).default_value(initial.clone()));
                subs.push(cx.subscribe_in(&input, window, |this: &mut Form, _, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        this.try_submit(window, cx);
                    }
                }));
                Field { label: (*label).into(), input, hint: hint.map(Into::into), browse: browse == Some(i) }
            })
            .collect();
        Form {
            fields,
            checks: spec.checks.iter().map(|(l, on, h)| (l.clone().into(), *on, h.clone().map(Into::into))).collect(),
            choices: spec.choices.iter().map(|(l, h)| (l.clone().into(), h.clone().into())).collect(),
            choice: spec.choice,
            picks: spec.picks.iter().map(|(l, h, on)| (l.clone().into(), h.clone().into(), *on)).collect(),
            notes: spec.notes.iter().map(|(t, w)| (t.clone().into(), *w)).collect(),
            ok: spec.ok.into(),
            danger: spec.danger,
            error: None,
            submit,
            focused: false,
            _subs: subs,
        }
    });
    let (title, width) = (spec.title.clone(), spec.width);
    window.open_dialog(cx, move |dialog, _, _| dialog.w(px(width)).title(title.clone()).child(form.clone()));
}

impl Form {
    fn values(&self, cx: &App) -> Values {
        Values {
            fields: self.fields.iter().map(|f| f.input.read(cx).value().trim().to_string()).collect(),
            checks: self.checks.iter().map(|c| c.1).collect(),
            choice: self.choice,
            picked: self.picks.iter().map(|p| p.2).collect(),
        }
    }

    fn try_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let values = self.values(cx);
        let submit = self.submit.clone();
        match submit(values, window, cx) {
            Ok(()) => window.close_dialog(cx),
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
            }
        }
    }
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        if !self.focused {
            self.focused = true;
            if let Some(f) = self.fields.first() {
                f.input.update(cx, |i, cx| {
                    i.focus(window, cx);
                    i.select_all(window, cx);
                });
            }
        }
        let mut body = v_flex().gap(u(14.)).pt(u(2.));
        for (text, warn) in &self.notes {
            body = body.child(
                h_flex()
                    .items_start()
                    .gap(u(8.))
                    .when(*warn, |el| el.child(div().pt(px(2.)).child(Icon::new(Lucide("triangle-alert")).size(u(14.)).text_color(c.warning))))
                    .child(div().flex_1().min_w_0().text_size(u(13.5)).text_color(if *warn { c.text } else { c.muted }).whitespace_normal().child(text.clone())),
            );
        }
        for (i, f) in self.fields.iter().enumerate() {
            let input = f.input.clone();
            body = body.child(
                v_flex()
                    .gap(u(6.))
                    .child(div().text_size(u(12.5)).text_color(c.muted).child(f.label.clone()))
                    .child(h_flex().gap(u(6.)).child(div().flex_1().child(text_input(&f.input))).when(f.browse, |el| {
                        el.child(Button::new(("browse", i)).label("Choose…").outline().h(u(32.)).on_click(move |_, window, cx| {
                            let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
                            let input = input.clone();
                            window
                                .spawn(cx, async move |cx| {
                                    if let Ok(Ok(Some(p))) = paths.await
                                        && let Some(p) = p.into_iter().next()
                                    {
                                        cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(p.display().to_string(), window, cx))).ok();
                                    }
                                })
                                .detach();
                        }))
                    }))
                    .when_some(f.hint.clone(), |el, h| el.child(hint(h, cx))),
            );
        }
        if !self.choices.is_empty() {
            let mut list = v_flex().gap(u(4.));
            for (i, (label, h)) in self.choices.iter().enumerate() {
                let on = i == self.choice;
                list = list.child(
                    h_flex()
                        .id(("choice", i))
                        .items_start()
                        .gap(u(10.))
                        .p(u(10.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if on { c.accent } else { c.border })
                        .when(on, |el| el.bg(c.accent_soft))
                        .cursor_pointer()
                        .child(div().pt(px(2.)).child(div().size(u(14.)).rounded_full().border_1().border_color(if on { c.accent } else { c.placeholder }).when(on, |el| el.border_4())))
                        .child(v_flex().gap(u(2.)).child(div().text_size(u(14.)).child(label.clone())).when(!h.is_empty(), |el| el.child(hint(h.clone(), cx))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choice = i;
                            cx.notify();
                        })),
                );
            }
            body = body.child(list);
        }
        if !self.picks.is_empty() {
            let mut list = v_flex().id("picks").max_h(u(320.)).overflow_y_scroll().gap(u(2.));
            for (i, (label, h, on)) in self.picks.iter().enumerate() {
                list = list.child(
                    h_flex()
                        .gap(u(10.))
                        .py(u(4.))
                        .child(Checkbox::new(("pick", i)).checked(*on).on_click(cx.listener(move |this, v: &bool, _, cx| {
                            this.picks[i].2 = *v;
                            cx.notify();
                        })))
                        .child(v_flex().min_w_0().child(div().text_size(u(14.)).truncate().child(label.clone())).child(div().text_size(u(12.5)).text_color(c.muted).child(h.clone()))),
                );
            }
            body = body.child(list);
        }
        for (i, (label, on, h)) in self.checks.iter().enumerate() {
            body = body.child(
                h_flex()
                    .when(h.is_some(), |el| el.items_start())
                    .gap(u(10.))
                    .child(Checkbox::new(("check", i)).checked(*on).on_click(cx.listener(move |this, v: &bool, _, cx| {
                        this.checks[i].1 = *v;
                        cx.notify();
                    })))
                    .child(v_flex().child(div().text_size(u(14.)).child(label.clone())).when_some(h.clone(), |el, h| el.child(hint(h, cx)))),
            );
        }
        if let Some(e) = &self.error {
            body = body.child(div().text_size(u(13.)).text_color(c.danger).whitespace_normal().child(e.clone()));
        }
        let ok = Button::new("form-ok").label(self.ok.clone());
        let ok = if self.danger { ok.danger() } else { ok.primary() };
        body.child(hairline(cx)).child(
            h_flex()
                .justify_end()
                .gap(u(8.))
                .child(Button::new("form-cancel").label("Cancel").outline().on_click(|_, w, cx| w.close_dialog(cx)))
                .child(ok.on_click(cx.listener(|this, _, window, cx| this.try_submit(window, cx)))),
        )
    }
}

fn need(v: &str, what: &str) -> Result<(), String> {
    if v.trim().is_empty() { Err(format!("{what} is empty")) } else { Ok(()) }
}

/// A branch name git accepts (roughly `git check-ref-format`).
pub fn branch_name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("Name the branch");
    }
    if name.contains(' ') {
        return Some("A branch name cannot have spaces");
    }
    if name.starts_with('-') || name.starts_with('/') || name.ends_with('/') || name.ends_with('.') || name.ends_with(".lock") {
        return Some("That is not a name git accepts");
    }
    if name.contains("..") || name.contains("//") || name.contains("@{") || name.chars().any(|c| matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\') || c.is_control()) {
        return Some("That is not a name git accepts");
    }
    None
}

// ------------------------------------------------------------------------------ dialogs

/// New branch (from HEAD, or from `start`), checked out.
pub fn branch_dialog(project: &Entity<Project>, start: Option<String>, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let from = start.clone().unwrap_or_else(|| project.read(cx).head_branch().unwrap_or_else(|| "HEAD".into()));
    let suggestion = start.as_ref().and_then(|s| s.split_once('/').map(|(_, b)| b.to_string())).filter(|_| start.as_ref().is_some_and(|s| project.read(cx).refs.as_ref().is_some_and(|r| r.remotes.iter().any(|b| format!("{}/{}", b.remote, b.name) == *s)))).unwrap_or_default();
    let spec = FormSpec::new("New branch", "Create branch")
        .field("Name", suggestion, "feature/my-change", None)
        .note(format!("Starts from {from}."), false)
        .check("Check it out", true, None);
    open_form(spec, window, cx, move |v, _, cx| {
        let name = v.fields[0].clone();
        if let Some(p) = branch_name_problem(&name) {
            return Err(p.into());
        }
        ops::create_branch(&project, name, start.clone(), v.checks[0], cx);
        Ok(())
    });
}

/// Start work: fetch, then a new branch from main as the remote has it.
pub fn start_work_dialog(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let trunk = project.read(cx).trunk.clone().unwrap_or_else(|| "main".into());
    let spec = FormSpec::new("Start work", "Start")
        .field("Branch name", "", "feature/my-change", Some("Fetches first, then branches from the main branch as the remote has it. Open changes come along."))
        .note(format!("From {trunk}."), false);
    open_form(spec, window, cx, move |v, _, cx| {
        let name = v.fields[0].clone();
        if let Some(p) = branch_name_problem(&name) {
            return Err(p.into());
        }
        ops::start_work(&project, name, None, cx);
        Ok(())
    });
}

/// New tag on `oid` ("HEAD" for the current commit), lightweight or annotated, optionally pushed.
pub fn tag_dialog(project: &Entity<Project>, oid: String, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let remote = project.read(cx).remotes.first().cloned();
    let short = if oid.len() > 12 { oid[..7].to_string() } else { oid.clone() };
    let mut spec = FormSpec::new(format!("Tag {short}"), "Create tag")
        .field("Name", "", "v1.2.0", None)
        .field("Message", "", "Optional: makes it an annotated tag", None);
    if let Some(r) = &remote {
        spec = spec.check(format!("Push it to {r}"), false, None);
    }
    open_form(spec, window, cx, move |v, _, cx| {
        let name = v.fields[0].clone();
        need(&name, "The name")?;
        if name.contains(' ') {
            return Err("A tag name cannot have spaces".into());
        }
        let message = Some(v.fields[1].clone()).filter(|m| !m.is_empty());
        let push = remote.clone().filter(|_| v.checks.first().copied().unwrap_or(false));
        ops::create_tag(&project, name, oid.clone(), message, push, cx);
        Ok(())
    });
}

fn default_parent(cx: &App) -> String {
    let config = state::config(cx);
    let last = config.active().and_then(|p| p.recents.first().or(p.projects.first())).map(|p| std::path::Path::new(&p.path).parent().map(|x| x.display().to_string()).unwrap_or_default());
    last.filter(|s| !s.is_empty()).unwrap_or_else(|| std::env::var("HOME").unwrap_or_default())
}

pub fn clone_dialog(window: &mut Window, cx: &mut App) {
    let mut spec = FormSpec::new("Clone a repository", "Clone")
        .field("Address", "", "git@github.com:owner/repo.git or https://…", Some("SSH or HTTPS. The active profile's key and your credential helper are used."))
        .field("Into folder", default_parent(cx), "~/code", Some("A folder named after the repository is made inside it."));
    spec.browse_field = Some(1);
    spec.width = 540.;
    open_form(spec, window, cx, move |v, window, cx| {
        let (url, parent) = (v.fields[0].clone(), expand_home(&v.fields[1]));
        need(&url, "The address")?;
        need(&parent, "The folder")?;
        shell_toasts::info(cx, format!("Cloning {url}…"));
        let task = state::call(cx, move |_| cmd::clone_repo(url, parent));
        window
            .spawn(cx, async move |cx| {
                let res = task.await;
                cx.update(|window, cx| match res {
                    Ok(r) => crate::app::open_repo(r.path.into(), window, cx),
                    Err(e) => shell_toasts::error(cx, "Clone failed", e),
                })
                .ok();
            })
            .detach();
        Ok(())
    });
}

pub fn init_dialog(window: &mut Window, cx: &mut App) {
    let mut spec = FormSpec::new("New repository", "Create")
        .field("Name", "", "my-project", None)
        .field("In folder", default_parent(cx), "~/code", Some("Gets a first commit with a starter .gitignore, as the active profile."));
    spec.browse_field = Some(1);
    spec.width = 540.;
    open_form(spec, window, cx, move |v, window, cx| {
        let (name, parent) = (v.fields[0].clone(), expand_home(&v.fields[1]));
        need(&name, "The name")?;
        let task = state::call(cx, move |s| cmd::init_repo(s, name, parent));
        window
            .spawn(cx, async move |cx| {
                let res = task.await;
                cx.update(|window, cx| match res {
                    Ok(r) => {
                        if let Some(n) = r.note {
                            shell_toasts::info(cx, n);
                        }
                        crate::app::open_repo(r.path.into(), window, cx)
                    }
                    Err(e) => shell_toasts::error(cx, "Could not create the repository", e),
                })
                .ok();
            })
            .detach();
        Ok(())
    });
}

fn expand_home(p: &str) -> String {
    match p.strip_prefix("~") {
        Some(rest) => format!("{}{}", std::env::var("HOME").unwrap_or_default(), rest),
        None => p.to_string(),
    }
}

/// Add a remote (`name` None) or change an existing remote's address.
pub fn remote_dialog(project: &Entity<Project>, name: Option<String>, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    match name {
        None => {
            let spec = FormSpec::new("Add remote", "Add remote").field("Name", if project.read(cx).remotes.is_empty() { "origin" } else { "" }, "upstream", None).field("Address", "", "git@github.com:owner/repo.git", None).check("Fetch it now", true, None);
            open_form(spec, window, cx, move |v, _, cx| {
                let (n, url, fetch) = (v.fields[0].clone(), v.fields[1].clone(), v.checks[0]);
                need(&n, "The name")?;
                need(&url, "The address")?;
                let n2 = n.clone();
                ops::run_msg(&project, "Add remote", cx, move |s| {
                    let said = cmd::remote_add(s, n2.clone(), url)?;
                    if fetch {
                        let _ = cmd::fetch(s, Some(n2));
                    }
                    Ok(said)
                });
                Ok(())
            });
        }
        Some(name) => {
            let current = state::guard(|| cmd::remote_url(&project.read(cx).state(cx), name.clone())).ok().and_then(|r| r.ok()).unwrap_or_default();
            let spec = FormSpec::new(format!("Address of {name}"), "Save").field("Address", current, "git@github.com:owner/repo.git", Some("Fetch and push use the new address from now on."));
            open_form(spec, window, cx, move |v, _, cx| {
                let url = v.fields[0].clone();
                need(&url, "The address")?;
                let n = name.clone();
                ops::run_msg(&project, "Change remote address", cx, move |s| cmd::remote_set_url(s, n, url));
                Ok(())
            });
        }
    }
}

pub fn submodule_dialog(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let spec = FormSpec::new("Add submodule", "Add submodule").field("Address", "", "git@github.com:owner/lib.git", None).field("Folder", "", "lib/name", Some("Inside this repository. Commit afterwards to record it."));
    open_form(spec, window, cx, move |v, _, cx| {
        let (url, path) = (v.fields[0].clone(), v.fields[1].clone());
        need(&url, "The address")?;
        let path = if path.is_empty() { url.trim_end_matches('/').trim_end_matches(".git").rsplit(['/', ':']).next().unwrap_or("submodule").to_string() } else { path };
        ops::run_msg(&project, "Add submodule", cx, move |s| cmd::submodule_add(s, url, path));
        Ok(())
    });
}

pub fn stash_dialog(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let spec = FormSpec::new("Stash", "Stash").field("What is in it", "", "half-done login form", None).check("Untracked files too", true, None);
    open_form(spec, window, cx, move |v, _, cx| {
        let msg = Some(v.fields[0].clone()).filter(|m| !m.is_empty());
        let untracked = v.checks[0];
        ops::run_msg(&project, "Stash", cx, move |s| cmd::stash_push(s, msg, Some(untracked)));
        Ok(())
    });
}

/// New worktree: a second folder on this repository with `branch` checked out (a new branch
/// when it does not exist; `track` makes it follow a remote branch).
pub fn worktree_dialog(project: &Entity<Project>, branch: Option<String>, track: Option<String>, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let root = project.read(cx).root.clone();
    let repo = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let b = branch.clone().unwrap_or_default();
    let suggestion = root.parent().map(|p| p.join(format!("{repo}-{}", b.replace('/', "-"))).display().to_string()).unwrap_or_default();
    let mut spec = FormSpec::new("New worktree", "Create worktree")
        .field("Branch", b, "feature/other-thing", Some("Made when it does not exist yet."))
        .field("Folder", suggestion, "~/code/repo-feature", Some("Outside this work tree. It opens as a tab of its own."));
    spec.browse_field = Some(1);
    spec.width = 540.;
    open_form(spec, window, cx, move |v, window, cx| {
        let (branch, path) = (v.fields[0].clone(), expand_home(&v.fields[1]));
        need(&branch, "The branch")?;
        need(&path, "The folder")?;
        let track = track.clone();
        let p2 = path.clone();
        let task = project.read(cx).call(cx, move |s| cmd::worktree_add(s, p2, branch, track));
        window
            .spawn(cx, async move |cx| {
                let res = task.await;
                cx.update(|window, cx| match res {
                    Ok(_) => crate::app::open_repo(path.into(), window, cx),
                    Err(e) => shell_toasts::error(cx, "Could not add the worktree", e),
                })
                .ok();
            })
            .detach();
        Ok(())
    });
}

pub fn remove_worktree_dialog(project: &Entity<Project>, path: String, name: String, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    let spec = FormSpec::new(format!("Remove worktree {name}"), "Remove")
        .note(format!("Deletes the folder {path}. Its commits stay in the repository."), false)
        .check("Even with uncommitted changes in it", false, Some("Those changes are deleted with the folder.".into()))
        .danger();
    open_form(spec, window, cx, move |v, _, cx| {
        let (p, force) = (path.clone(), v.checks[0]);
        ops::run_msg(&project, "Remove worktree", cx, move |s| cmd::worktree_remove(s, p, Some(force)));
        Ok(())
    });
}

pub fn drop_stash_dialog(project: &Entity<Project>, index: usize, message: String, window: &mut Window, cx: &mut App) {
    let project = project.clone();
    crate::shell_dialogs::confirm(window, cx, "Drop this stash?", format!("“{message}” is thrown away. Dropped stashes can usually still be found under Recover dropped stashes, until git cleans up."), "Drop", true, move |_, cx| {
        ops::run_msg(&project, "Drop stash", cx, move |s| cmd::stash_drop(s, index));
    });
}

/// Delete a local branch: reads what would be lost first (merged? only here? on a remote?).
pub fn delete_branch_dialog(project: &Entity<Project>, name: String, window: &mut Window, cx: &mut App) {
    let task = project.read(cx).call(cx, {
        let n = name.clone();
        move |s| cmd::delete_branch_preview(s, n)
    });
    let project = project.clone();
    window
        .spawn(cx, async move |cx| {
            let res = task.await;
            cx.update(|window, cx| match res {
                Err(e) => shell_toasts::error(cx, "Could not read the branch", e),
                Ok(d) => {
                    let mut spec = FormSpec::new(format!("Delete {name}"), "Delete branch").danger();
                    if d.merged || d.trunk_holds {
                        spec = spec.note(format!("Everything on {name} is already on {}.", d.against.clone().unwrap_or_else(|| "the main branch".into())), false);
                    } else if d.only_here > 0 {
                        spec = spec.note(format!("{} commit{} on {name} are on no other branch. They can be brought back from the undo history for a while.", d.only_here, if d.only_here == 1 { "" } else { "s" }), true);
                    }
                    if d.unpushed > 0 {
                        spec = spec.note(format!("{} commit{} were never pushed.", d.unpushed, if d.unpushed == 1 { "" } else { "s" }), true);
                    }
                    if let Some(l) = &d.landed {
                        spec = spec.note(format!("Landed: {l}"), false);
                    }
                    let remote = d.remote.clone();
                    if let Some(r) = &remote {
                        spec = spec.check(format!("Also delete {} on the remote", r.name), false, Some("For everyone, not just here.".into()));
                    }
                    let force = !(d.merged || d.trunk_holds);
                    let project = project.clone();
                    let name = name.clone();
                    let oid = project.read(cx).refs.as_ref().and_then(|r| r.locals.iter().find(|b| b.name == name).map(|b| b.oid.clone())).unwrap_or_default();
                    open_form(spec, window, cx, move |v, _, cx| {
                        let also = remote.clone().filter(|_| v.checks.first().copied().unwrap_or(false));
                        let (n, oid) = (name.clone(), oid.clone());
                        let _ = force;
                        project.update(cx, |p, cx| {
                            p.op(
                                "Deleting branch…",
                                move |s| {
                                    let removal = cmd::delete_branches(s, vec![gitnoob_core::refs::Doomed { name: n, oid }])?;
                                    if let Some(r) = also {
                                        let short = r.name.strip_prefix(&format!("{}/", r.remote)).unwrap_or(&r.name).to_string();
                                        let out = cmd::delete_remote_branch(s, r.remote, short)?;
                                        if !out.ok {
                                            return Err(out.stderr);
                                        }
                                    }
                                    Ok(removal)
                                },
                                |p, res, cx| {
                                    if let Ok(r) = res {
                                        ops::deletion_toast(p, &r, cx);
                                    }
                                },
                                cx,
                            )
                        });
                        Ok(())
                    });
                }
            })
            .ok();
        })
        .detach();
}

/// Reset the current branch to `oid`: soft / mixed / hard / keep, showing what it drops.
pub fn reset_dialog(project: &Entity<Project>, oid: String, window: &mut Window, cx: &mut App) {
    let task = project.read(cx).call(cx, {
        let o = oid.clone();
        move |s| cmd::reset_preview(s, o)
    });
    let project = project.clone();
    window
        .spawn(cx, async move |cx| {
            let res = task.await;
            cx.update(|window, cx| match res {
                Err(e) => shell_toasts::error(cx, "Could not read the reset", e),
                Ok(r) => {
                    let branch = r.branch.clone().unwrap_or_else(|| "HEAD".into());
                    let mut spec = FormSpec::new(format!("Reset {branch} to {}", r.short), "Reset")
                        .note(format!("{}  {}", r.short, r.summary), false)
                        .choice("Keep the changes, staged (soft)", "The commits after it come back as staged changes.")
                        .choice("Keep the changes, unstaged (mixed)", "The commits after it come back as changes to stage again.")
                        .choice("Throw everything away (hard)", format!("Commits after it and {} changed file{} are lost.", r.staged_files + r.unstaged_files, if r.staged_files + r.unstaged_files == 1 { "" } else { "s" }))
                        .choice("Keep uncommitted work, drop the commits (keep)", "Refuses when a changed file would be overwritten.");
                    spec.choice = 1;
                    spec.width = 540.;
                    if !r.dropped.is_empty() {
                        let list: Vec<String> = r.dropped.iter().take(8).map(|c| format!("{}  {}", c.short, c.summary)).collect();
                        spec = spec.note(format!("{} commit{} leave the branch:\n{}{}", r.dropped.len(), if r.dropped.len() == 1 { "" } else { "s" }, list.join("\n"), if r.dropped.len() > 8 { "\n…" } else { "" }), true);
                    }
                    if r.diverges {
                        spec = spec.note("That commit is not on this branch: the branch moves sideways.".to_string(), true);
                    }
                    let project = project.clone();
                    let oid = oid.clone();
                    open_form(spec, window, cx, move |v, _, cx| {
                        use gitnoob_core::work::ResetMode;
                        let mode = match v.choice {
                            0 => ResetMode::Soft,
                            2 => ResetMode::Hard,
                            3 => ResetMode::Keep,
                            _ => ResetMode::Mixed,
                        };
                        let o = oid.clone();
                        ops::run_msg(&project, "Reset", cx, move |s| cmd::reset(s, o, mode));
                        Ok(())
                    });
                }
            })
            .ok();
        })
        .detach();
}

/// Tidy: branches that look safe to delete (merged, squash-merged, rebased, upstream gone).
pub fn tidy_dialog(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let task = project.read(cx).call(cx, cmd::tidy_candidates);
    let project = project.clone();
    window
        .spawn(cx, async move |cx| {
            let res = task.await;
            cx.update(|window, cx| match res {
                Err(e) => shell_toasts::error(cx, "Could not look for branches", e),
                Ok(list) if list.is_empty() => shell_toasts::info(cx, "No branch looks safe to delete"),
                Ok(list) => {
                    let mut spec = FormSpec::new("Tidy branches", "Delete ticked branches").danger();
                    spec.width = 560.;
                    spec = spec.note("Ticked: proven to be on a main branch. The rest are worth a look first. Deleting can be undone.".to_string(), false);
                    spec.picks = list
                        .iter()
                        .map(|t| {
                            let into = t.into.clone().unwrap_or_else(|| "main".into());
                            let why = match t.reason.as_str() {
                                "merged" => format!("merged into {into}"),
                                "squash" => format!("squash-merged into {into}"),
                                "rebase" => format!("rebased onto {into}"),
                                _ => t.gone.clone().map(|g| format!("{g} was deleted; its work is on no main branch")).unwrap_or_else(|| "upstream deleted".into()),
                            };
                            (t.name.clone(), why, t.proven)
                        })
                        .collect();
                    let project = project.clone();
                    let list = list.clone();
                    open_form(spec, window, cx, move |v, _, cx| {
                        let head = project.read(cx).head_branch();
                        let doomed: Vec<gitnoob_core::refs::Doomed> = list
                            .iter()
                            .zip(v.picked.iter())
                            .filter(|(t, on)| **on && Some(&t.name) != head.as_ref())
                            .map(|(t, _)| gitnoob_core::refs::Doomed { name: t.name.clone(), oid: t.oid.clone() })
                            .collect();
                        if doomed.is_empty() {
                            return Err("Tick at least one branch".into());
                        }
                        project.update(cx, |p, cx| {
                            p.op("Deleting branches…", move |s| cmd::delete_branches(s, doomed), |p, res, cx| {
                                if let Ok(r) = res {
                                    ops::deletion_toast(p, &r, cx);
                                    p.tidy = std::sync::Arc::new(Vec::new());
                                }
                            }, cx)
                        });
                        Ok(())
                    });
                }
            })
            .ok();
        })
        .detach();
}

/// Deletes the local branches picked in the sidebar, after a look at the list.
pub fn delete_branches_dialog(project: &Entity<Project>, doomed: Vec<gitnoob_core::refs::Doomed>, window: &mut Window, cx: &mut App) {
    if doomed.is_empty() {
        return;
    }
    let mut spec = FormSpec::new(format!("Delete {} branches", doomed.len()), "Delete ticked branches").danger();
    spec.width = 520.;
    spec = spec.note("Only these local branches go; their remote copies stay. Deleting can be undone.".to_string(), false);
    spec.picks = doomed.iter().map(|d| (d.name.clone(), d.oid.chars().take(7).collect(), true)).collect();
    let project = project.clone();
    open_form(spec, window, cx, move |v, _, cx| {
        let picked: Vec<gitnoob_core::refs::Doomed> = doomed.iter().zip(v.picked.iter()).filter(|(_, on)| **on).map(|(d, _)| d.clone()).collect();
        if picked.is_empty() {
            return Err("Tick at least one branch".into());
        }
        project.update(cx, |p, cx| {
            p.op("Deleting branches…", move |s| cmd::delete_branches(s, picked), |p, res, cx| {
                if let Ok(r) = res {
                    ops::deletion_toast(p, &r, cx);
                }
            }, cx)
        });
        Ok(())
    });
}

/// Stashes dropped or popped but still in the object store.
pub fn lost_stashes_dialog(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let task = project.read(cx).call(cx, cmd::lost_stashes);
    let project = project.clone();
    window
        .spawn(cx, async move |cx| {
            let res = task.await;
            cx.update(|window, cx| match res {
                Err(e) => shell_toasts::error(cx, "Could not look for dropped stashes", e),
                Ok(list) if list.is_empty() => shell_toasts::info(cx, "No dropped stashes found"),
                Ok(list) => {
                    let list = Rc::new(list);
                    let project = project.clone();
                    window.open_dialog(cx, move |dialog, _, cx| {
                        let c = ui(cx);
                        let rows = list.iter().enumerate().map(|(i, s)| {
                            let (oid, p) = (s.oid.clone(), project.clone());
                            h_flex()
                                .gap(u(10.))
                                .py(u(6.))
                                .child(Icon::new(Lucide("archive")).size(u(14.)).text_color(c.muted))
                                .child(v_flex().flex_1().min_w_0().child(div().truncate().text_size(u(14.)).child(s.message.clone())).child(div().text_size(u(12.)).text_color(c.muted).child(format!("{} · {}", s.short, crate::shell_widgets::ago(s.time)))))
                                .child(Button::new(("restore", i)).label("Restore").outline().on_click(move |_, w, cx| {
                                    w.close_dialog(cx);
                                    let o = oid.clone();
                                    ops::run_msg(&p, "Restore stash", cx, move |s| cmd::restore_stash(s, o));
                                }))
                        });
                        dialog.w(px(560.)).title("Dropped stashes").child(v_flex().id("lost").max_h(u(420.)).overflow_y_scroll().children(rows))
                    });
                }
            })
            .ok();
        })
        .detach();
}

/// Earlier moments from the reflog: branch from one, or reset to it.
pub fn reflog_dialog(project: &Entity<Project>, window: &mut Window, cx: &mut App) {
    let task = project.read(cx).call(cx, |s| cmd::reflog_moments(s, Some(200)));
    let project = project.clone();
    window
        .spawn(cx, async move |cx| {
            let res = task.await;
            cx.update(|window, cx| match res {
                Err(e) => shell_toasts::error(cx, "Could not read the reflog", e),
                Ok(list) => {
                    let list = Rc::new(list);
                    let project = project.clone();
                    window.open_dialog(cx, move |dialog, _, cx| {
                        let c = ui(cx);
                        let rows = list.iter().enumerate().map(|(i, m)| {
                            let (o1, o2, o3, p1, p2, p3) = (m.oid.clone(), m.oid.clone(), m.oid.clone(), project.clone(), project.clone(), project.clone());
                            h_flex()
                                .gap(u(10.))
                                .py(u(6.))
                                .child(div().w(u(64.)).flex_none().text_size(u(12.)).text_color(c.muted).child(m.short.clone()))
                                .child(v_flex().flex_1().min_w_0().child(div().truncate().text_size(u(13.5)).child(m.subject.clone())).child(div().text_size(u(12.)).text_color(c.muted).child(format!("{} · {}", m.action, crate::shell_widgets::ago(m.time)))))
                                .child(Button::new(("rf-show", i)).label("Show").ghost().on_click(move |_, w, cx| {
                                    w.close_dialog(cx);
                                    let o = o3.clone();
                                    p3.update(cx, |p, cx| p.reveal_commit(o, cx));
                                }))
                                .child(Button::new(("rf-branch", i)).label("Branch").outline().on_click(move |_, w, cx| {
                                    w.close_dialog(cx);
                                    let o = o1.clone();
                                    let p = p1.clone();
                                    crate::shell_dialogs::prompt(w, cx, crate::shell_dialogs::Prompt::new("Branch from this moment").label("Branch name").ok("Create branch"), move |name, _, cx| {
                                        let o = o.clone();
                                        ops::run_msg(&p, "Create branch", cx, move |s| cmd::create_branch(s, name, Some(o), Some(false)));
                                    });
                                }))
                                .child(Button::new(("rf-reset", i)).label("Reset…").outline().on_click(move |_, w, cx| {
                                    w.close_dialog(cx);
                                    reset_dialog(&p2, o2.clone(), w, cx);
                                }))
                        });
                        dialog.w(px(720.)).title("Earlier moments").child(v_flex().id("reflog").max_h(u(480.)).overflow_y_scroll().children(rows))
                    });
                }
            })
            .ok();
        })
        .detach();
}
