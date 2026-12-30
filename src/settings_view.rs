//! Settings (⌘,): Profiles (identity, forge token, SSH key, signing), AI (CLI providers and
//! OpenRouter, models, prompt), Appearance (theme, zoom), Shortcuts (rebindable), Behaviour,
//! Editor, Updates. Every change is saved as it is made (the profile form has a
//! Save button).
//!
//! Every setting is listed once in `SETTINGS` (label, section, search keywords); the sections
//! draw their rows from it, the search box at the top of the nav filters it, and ⌘K finds
//! settings in it (`finder.rs`).
use crate::assets::Lucide;
use crate::finder;
use crate::shell_menu;
use crate::shell_toasts;
use crate::shell_widgets::{hairline, keycap, section_label, segmented, text_input};
use crate::shortcuts::{self, SHORTCUTS};
use crate::state;
use crate::theme::{u, ui};
use gitnoob_core::commands as cmd;
use gitnoob_core::config::{AiProvider, ForgeKind, Global, Profile};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::Disableable as _;
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp, Textarea, TextareaState};
use gpui_component::menu::DropdownMenu as _;
use gpui_component::switch::Switch;
use gpui_component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use std::rc::Rc;

const SECTIONS: &[(&str, &str, &str)] = &[
    ("profiles", "Profiles", "user-cog"),
    ("ai", "AI", "sparkles"),
    ("appearance", "Appearance", "palette"),
    ("shortcuts", "Shortcuts", "keyboard"),
    ("behaviour", "Behaviour", "git-branch"),
    ("editor", "Editor", "code"),
    ("updates", "Updates", "download"),
];

/// The display name of a section id.
pub fn section_name(id: &str) -> &'static str {
    SECTIONS.iter().find(|s| s.0 == id).map(|s| s.1).unwrap_or("")
}

/// One setting as the sections and the search see it. `group` is the small header above it in
/// its section, `hint` the muted line under the label, `keywords` extra words search matches.
pub struct Setting {
    pub id: &'static str,
    pub section: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub keywords: &'static str,
}

macro_rules! setting {
    ($id:literal, $section:literal, $group:literal, $label:literal, $hint:literal, $keywords:literal) => {
        Setting { id: $id, section: $section, group: $group, label: $label, hint: $hint, keywords: $keywords }
    };
}

/// Every setting, in the order the sections show them. The Profiles entries point into the
/// profile form (search jumps there); the rest are drawn by `SettingsView::body`.
pub const SETTINGS: &[Setting] = &[
    setting!("profiles", "profiles", "", "Profiles", "", "profile account identity forge switch new add delete"),
    setting!("profile.name", "profiles", "", "Profile name", "", "rename"),
    setting!("profile.forge", "profiles", "", "Forge", "", "github gitlab"),
    setting!("profile.host", "profiles", "", "Host", "", "github.com gitlab.com enterprise self-hosted server domain"),
    setting!("profile.token", "profiles", "", "Access token", "", "token pat personal access api key forge github gitlab password"),
    setting!("profile.git_name", "profiles", "Commit identity", "Name", "", "user.name author identity commit name"),
    setting!("profile.git_email", "profiles", "Commit identity", "Email", "", "user.email author identity commit email"),
    setting!("profile.ssh", "profiles", "SSH", "SSH key", "", "ssh key agent id_ed25519 id_rsa test connection"),
    setting!("profile.signing", "profiles", "Signing", "Signing key", "", "gpg ssh openpgp x509 sign signing format key"),
    setting!("profile.sign_commits", "profiles", "Signing", "Sign commits", "", "gpg ssh signing signature gpgsign"),
    setting!("profile.sign_tags", "profiles", "Signing", "Sign tags", "", "gpg ssh signing signature gpgsign"),
    setting!("profile.owners", "profiles", "", "Owners this profile is for", "", "organisation organization owner match account"),
    setting!("ai.provider", "ai", "", "Provider", "", "claude cli openrouter ai llm model"),
    setting!("ai.key", "ai", "", "API key", "", "openrouter token key secret"),
    setting!("ai.model", "ai", "", "Model", "", "claude openrouter llm opus sonnet haiku"),
    setting!("ai.effort", "ai", "", "Effort", "", "claude thinking reasoning"),
    setting!("ai.thinking", "ai", "", "Thinking", "How hard the model thinks before answering", "reasoning effort openrouter"),
    setting!("ai.tokens", "ai", "", "Answer length", "Tokens, thinking included", "max tokens limit openrouter"),
    setting!("ai.prompt", "ai", "", "Commit message instructions", "", "prompt ai template commit message generate"),
    setting!("ai.ticket", "ai", "", "Put the ticket from the branch name in front", "feature/ABC-12-login → “ABC-12 …”", "jira ticket issue prefix commit message"),
    setting!("ai.review_prompt", "ai", "", "Pull / merge request instructions", "", "prompt ai template pull merge request pr mr review title description generate"),
    setting!("theme", "appearance", "", "Theme", "", "dark light system mode colors colours appearance"),
    setting!("zoom", "appearance", "", "Zoom", "⌘= / ⌘- / ⌘0 anywhere", "font size scale bigger larger smaller text ui"),
    setting!("avatars", "appearance", "", "Show avatars", "", "pictures gravatar faces photos"),
    setting!("file_icons", "appearance", "", "File icons by type", "", "icons files"),
    setting!("shortcuts", "shortcuts", "", "Keyboard shortcuts", "", "keys keybindings bindings hotkeys rebind keymap"),
    setting!("fetch_open", "behaviour", "Fetching", "Fetch when a repository opens", "", "auto fetch open"),
    setting!("fetch_every", "behaviour", "Fetching", "Fetch in the background every", "Minutes; 0 never", "auto fetch interval minutes timer"),
    setting!("trunk_current", "behaviour", "Fetching", "Keep the main branch up to date after a fetch", "Only by fast-forward, and only when nobody has it checked out", "trunk master fast-forward"),
    setting!("announce", "behaviour", "Fetching", "Say when a remote branch moved", "", "notify remote changes"),
    setting!("tidy", "behaviour", "Fetching", "Suggest deleting branches that are merged", "", "tidy cleanup prune delete merged"),
    setting!("auto_stash", "behaviour", "Switching branches", "Carry open changes along when switching", "Stashes and brings them back on the other branch", "auto stash checkout switch changes"),
    setting!("diverged", "behaviour", "Switching branches", "When my branch and the remote both moved", "", "diverged rebase merge checkout pull"),
    setting!("update_trunk", "behaviour", "Switching branches", "Update from main", "", "trunk master rebase merge"),
    setting!("post_merge", "behaviour", "Switching branches", "Switch to the main branch after a review is merged", "", "pull request merge request pr mr trunk"),
    setting!("update_refs", "behaviour", "Switching branches", "Move stacked branches along when rebasing (--update-refs)", "", "stacked rebase update-refs"),
    setting!("rerere", "behaviour", "Switching branches", "Remember how conflicts were resolved in this repository (rerere)", "", "conflicts rerere reuse recorded resolution merge"),
    setting!("warn_trunk", "behaviour", "Pushing and committing", "Ask before pushing straight to the main branch", "", "push trunk master protect warn confirm"),
    setting!("offer_review", "behaviour", "Pushing and committing", "Offer to open a pull request after pushing a new branch", "", "pull request merge request pr mr push"),
    setting!("guard", "behaviour", "Pushing and committing", "Check what is staged before committing", "Secrets, debug leftovers, conflict markers", "commit guard secrets passwords keys"),
    setting!("guard_debug", "behaviour", "Pushing and committing", "Also flag debug statements (var_dump, console.log…)", "", "commit guard debug dd dump"),
    setting!("verify", "behaviour", "Pushing and committing", "Show signature marks in the graph", "", "gpg ssh signing signature verify"),
    setting!("profile_match", "behaviour", "Profiles and repositories", "When a repository belongs to another profile", "", "profile switch account owner"),
    setting!("notify", "behaviour", "Profiles and repositories", "Notify about checks and reviews on my pull requests", "", "notifications ci checks reviews pr mr"),
    setting!("wt_tab", "behaviour", "Profiles and repositories", "Open a worktree in the tab it was clicked from", "", "worktree tab swap replace switch same current new tab"),
    setting!("sidebar_tab", "behaviour", "Profiles and repositories", "Same sidebar tab in every project", "Branches or Files; off: each project remembers its own", "sidebar branches files tab switch remember per project all projects"),
    setting!("graph_page", "behaviour", "The graph", "Commits to load at a time", "", "graph history page size limit"),
    setting!("code_size", "editor", "", "Code font size", "", "editor text mono monospace"),
    setting!("code_font", "editor", "", "Code font", "", "font family typeface monospace jetbrains fira"),
    setting!("ligatures", "editor", "", "Ligatures", "", "font"),
    setting!("whitespace", "editor", "", "Show whitespace", "", "invisibles tabs spaces"),
    setting!("indent_style", "editor", "", "Indent with", "", "tabs spaces indentation"),
    setting!("indent_size", "editor", "", "Indent size", "", "tabs spaces indentation"),
    setting!("tab_width", "editor", "", "Tab width", "", "tabs indentation"),
    setting!("autocomplete", "editor", "", "Suggest completions", "", "autocomplete intellisense"),
    setting!("autocomplete_typing", "editor", "", "While typing (off: only on Ctrl+Space)", "", "autocomplete completions"),
    setting!("usages", "editor", "", "Show how often a name is used", "", "usages references count"),
    setting!("version", "updates", "", "Version", "", "about"),
    setting!("check_updates", "updates", "", "Check for a new version at launch", "", "updates automatic"),
    setting!("check_now", "updates", "", "Check now", "", "updates new version"),
];

fn setting(id: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.id == id)
}

fn label(id: &str) -> &'static str {
    setting(id).map(|s| s.label).unwrap_or("")
}

/// The settings that match `query`, in registry order.
pub fn search(query: &str) -> impl Iterator<Item = &'static Setting> + '_ {
    SETTINGS.iter().filter(move |s| finder::text_match(query, s.label, &haystack(s)).is_some())
}

/// What a setting is found by besides its label: section, group and keywords.
pub fn haystack(s: &Setting) -> String {
    format!("{} {} {}", section_name(s.section), s.group, s.keywords)
}

pub fn open(section: Option<&str>, window: &mut Window, cx: &mut App) {
    let section = section.and_then(|s| SECTIONS.iter().find(|(id, _, _)| *id == s)).map(|s| s.0).unwrap_or("profiles");
    show(section, None, None, window, cx);
}

/// Opens settings at one setting (⌘K): its section, scrolled to it and marked.
pub fn open_at(id: &str, window: &mut Window, cx: &mut App) {
    let Some(s) = setting(id) else { return open(None, window, cx) };
    show(s.section, Some(s.id), None, window, cx);
}

/// Opens settings with `query` in the search box (debug hooks).
#[cfg(debug_assertions)]
pub fn open_search(query: &str, window: &mut Window, cx: &mut App) {
    show("profiles", None, Some(query.to_string()), window, cx);
}

fn show(section: &'static str, at: Option<&'static str>, query: Option<String>, window: &mut Window, cx: &mut App) {
    // Deferred: callers are often inside an update of the window's views.
    window.defer(cx, move |window, cx| {
        if window.has_active_dialog(cx) {
            window.close_all_dialogs(cx);
        }
        let view = cx.new(|cx| SettingsView::new(section, window, cx));
        window.open_dialog(cx, {
            let view = view.clone();
            move |dialog, window, _| {
                let width = (f32::from(window.viewport_size().width) - 48.).clamp(600., 920.);
                dialog.w(px(width)).p_0().child(view.clone())
            }
        });
        view.update(cx, |v, cx| match at {
            Some(id) => v.mark(id, window, cx),
            None => {
                let q = query.unwrap_or_default();
                v.search.update(cx, |i, cx| {
                    i.set_value(q.clone(), window, cx);
                    i.focus(window, cx);
                });
                v.query = q;
            }
        });
    });
}

/// What a setting's place shows: a row with this control, a block of its own, a link to where
/// it is edited (the profile form, the shortcut list), or nothing (does not apply right now).
enum Body {
    Row(AnyElement),
    Block(AnyElement),
    Jump,
    Hidden,
}

/// A search result: a setting, or a shortcut from Settings › Shortcuts.
#[derive(Clone, Copy)]
enum Found {
    Setting(&'static Setting),
    Shortcut(&'static shortcuts::Shortcut),
}

impl Found {
    fn target(self) -> (&'static str, &'static str) {
        match self {
            Found::Setting(s) => (s.section, s.id),
            Found::Shortcut(s) => ("shortcuts", s.id),
        }
    }
}

struct ProfileForm {
    id: String,
    name: Entity<InputState>,
    host: Entity<InputState>,
    token: Entity<InputState>,
    git_name: Entity<InputState>,
    git_email: Entity<InputState>,
    signing_key: Entity<InputState>,
    owners: Entity<InputState>,
    forge: ForgeKind,
    ssh_key: Option<String>,
    signing_format: Option<String>,
    sign_commits: Option<bool>,
    sign_tags: Option<bool>,
    token_saved: bool,
    is_new: bool,
}

pub struct SettingsView {
    section: &'static str,
    profile: Option<ProfileForm>,
    ssh_keys: Vec<gitnoob_core::ssh::SshKey>,
    ssh_test: Option<(bool, String)>,
    cli: Vec<gitnoob_core::ai::CliInfo>,
    cli_models: Vec<gitnoob_core::ai::CliModel>,
    models: Vec<gitnoob_core::ai::Model>,
    ai_status: Option<gitnoob_core::ai::AiStatus>,
    openrouter_key: Entity<InputState>,
    openrouter_saved: bool,
    prompt: Entity<TextareaState>,
    review_prompt: Entity<TextareaState>,
    shortcut_filter: Entity<InputState>,
    recording: Option<&'static str>,
    update: Option<Result<Option<gitnoob_core::update::Update>, String>>,
    checking: bool,
    /// Downloading and putting an update in place; then what went wrong, if anything.
    installing: bool,
    install_error: Option<String>,
    /// The search box at the top of the nav, and what is in it.
    search: Entity<InputState>,
    query: String,
    /// The last results drawn, for ↑ ↓ ↵, and the one the arrows are on.
    results: Vec<Found>,
    cursor: Option<usize>,
    /// The setting a search result or ⌘K led to: marked, and scrolled to once.
    marked: Option<&'static str>,
    scroll_to: Option<&'static str>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl SettingsView {
    fn new(section: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let g = state::config(cx).global.clone();
        let openrouter_key = cx.new(|cx| InputState::new(window, cx).placeholder("sk-or-…").masked(true));
        let prompt = cx.new(|cx| TextareaState::new(window, cx).rows(6).default_value(g.ai.commit_prompt.clone().unwrap_or_else(|| gitnoob_core::ai::DEFAULT_COMMIT_PROMPT.to_string())));
        let review_prompt = cx.new(|cx| TextareaState::new(window, cx).rows(6).default_value(g.ai.review_prompt.clone().unwrap_or_else(|| gitnoob_core::ai::DEFAULT_REVIEW_PROMPT.to_string())));
        let shortcut_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter shortcuts…"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        let subs = vec![
            cx.subscribe_in(&search, window, |this: &mut SettingsView, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.query = input.read(cx).value().trim().to_string();
                    this.cursor = None;
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(found) = this.results.get(this.cursor.unwrap_or(0)).copied() {
                        let (section, id) = found.target();
                        this.jump(section, Some(id), window, cx);
                    }
                }
                _ => {}
            }),
            cx.subscribe_in(&prompt, window, |this: &mut SettingsView, input, ev: &InputEvent, _, cx| {
                if let InputEvent::Blur = ev {
                    let v = input.read(cx).value().to_string();
                    let default = this.ai_status.as_ref().map(|s| s.default_commit_prompt.trim().to_string()).unwrap_or_default();
                    // The built-in text unchanged stays "no custom prompt", so it follows app updates.
                    set_global(cx, |g| g.ai.commit_prompt = Some(v).filter(|s| !s.trim().is_empty() && s.trim() != default));
                }
            }),
            cx.subscribe_in(&review_prompt, window, |_: &mut SettingsView, input, ev: &InputEvent, _, cx| {
                if let InputEvent::Blur = ev {
                    let v = input.read(cx).value().to_string();
                    let default = gitnoob_core::ai::DEFAULT_REVIEW_PROMPT.trim();
                    set_global(cx, |g| g.ai.review_prompt = Some(v).filter(|s| !s.trim().is_empty() && s.trim() != default));
                }
            }),
            cx.subscribe_in(&openrouter_key, window, |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.save_openrouter(input.read(cx).value().to_string(), window, cx);
                }
            }),
            cx.observe(&shortcut_filter, |_, _, cx| cx.notify()),
        ];
        let mut this = SettingsView {
            section,
            profile: None,
            ssh_keys: Vec::new(),
            ssh_test: None,
            cli: Vec::new(),
            cli_models: Vec::new(),
            models: Vec::new(),
            ai_status: None,
            openrouter_key,
            openrouter_saved: false,
            prompt,
            review_prompt,
            shortcut_filter,
            recording: None,
            update: None,
            checking: false,
            installing: false,
            install_error: None,
            search,
            query: String::new(),
            results: Vec::new(),
            cursor: None,
            marked: None,
            scroll_to: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _subs: subs,
        };
        let active = state::config(cx).active().cloned();
        if let Some(p) = active {
            this.edit_profile(p, false, window, cx);
        }
        this.load_background(cx);
        this
    }

    fn load_background(&mut self, cx: &mut Context<Self>) {
        let task = state::run(cx, |s| (cmd::ssh_keys(), cmd::ai_cli_info().unwrap_or_default(), cmd::ai_status(s), cmd::secret_status(gitnoob_core::config::OPENROUTER_KEY.into())));
        cx.spawn(async move |this, cx| {
            let (keys, cli, status, or_saved) = task.await;
            this.update(cx, |this, cx| {
                this.openrouter_saved = or_saved;
                this.ssh_keys = keys;
                this.cli = cli;
                this.ai_status = Some(status);
                this.load_models(false, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_models(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let provider = state::config(cx).global.ai.provider;
        if provider == AiProvider::OpenRouter {
            let task = state::call(cx, move |s| cmd::ai_models(s, Some(refresh)));
            cx.spawn(async move |this, cx| {
                let res = task.await;
                this.update(cx, |this, cx| {
                    this.models = res.unwrap_or_default();
                    cx.notify();
                })
                .ok();
            })
            .detach();
        } else {
            let task = state::call(cx, move |s| cmd::ai_cli_models(s, provider, Some(refresh)));
            cx.spawn(async move |this, cx| {
                let res = task.await;
                this.update(cx, |this, cx| {
                    this.cli_models = res.unwrap_or_default();
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn save_openrouter(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let key = key.trim().to_string();
        match cmd::secret_set(gitnoob_core::config::OPENROUTER_KEY.into(), key.clone()) {
            Ok(()) => {
                self.openrouter_saved = !key.is_empty();
                self.openrouter_key.update(cx, |i, cx| i.set_value("", window, cx));
                shell_toasts::success(cx, if key.is_empty() { "OpenRouter key removed" } else { "OpenRouter key saved" });
                self.load_models(true, cx);
            }
            Err(e) => shell_toasts::error(cx, "Could not save the key", e),
        }
        cx.notify();
    }

    fn edit_profile(&mut self, p: Profile, is_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut input = |cx: &mut Context<Self>, v: &str, ph: &str, masked: bool| {
            let (v, ph) = (v.to_string(), ph.to_string());
            cx.new(|cx| InputState::new(window, cx).placeholder(ph).default_value(v).masked(masked))
        };
        let token_saved = false;
        let key = gitnoob_core::config::forge_key(&p.id);
        let pid = p.id.clone();
        let task = cx.background_spawn(async move { cmd::secret_status(key) });
        cx.spawn(async move |this, cx| {
            let saved = task.await;
            this.update(cx, |this, cx| {
                if let Some(f) = &mut this.profile
                    && f.id == pid
                {
                    f.token_saved = saved;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        self.ssh_test = None;
        self.profile = Some(ProfileForm {
            id: p.id.clone(),
            name: input(cx, &p.name, "Work", false),
            host: input(cx, &p.host, "github.com", false),
            token: input(cx, "", if token_saved { "Saved. Paste a new one to replace it." } else { "Paste a personal access token" }, true),
            git_name: input(cx, p.git_name.as_deref().unwrap_or(""), "Your Name", false),
            git_email: input(cx, p.git_email.as_deref().unwrap_or(""), "you@example.com", false),
            signing_key: input(cx, p.signing_key.as_deref().unwrap_or(""), "Key id or ~/.ssh/id_ed25519.pub", false),
            owners: input(cx, &p.owners.join(", "), "my-company, my-user", false),
            forge: p.forge,
            ssh_key: p.ssh_key.clone(),
            signing_format: p.signing_format.clone(),
            sign_commits: p.sign_commits,
            sign_tags: p.sign_tags,
            token_saved,
            is_new,
        });
        cx.notify();
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        let Some(f) = &self.profile else { return };
        let config = state::config(cx).clone();
        let existing = config.profiles.iter().find(|p| p.id == f.id).cloned();
        let read = |e: &Entity<InputState>| e.read(cx).value().trim().to_string();
        let name = read(&f.name);
        if name.is_empty() {
            shell_toasts::info(cx, "Name the profile first");
            return;
        }
        let mut p = existing.unwrap_or_else(|| {
            let mut p = Profile::new(&name, f.forge);
            p.id = f.id.clone();
            p
        });
        p.name = name;
        p.forge = f.forge;
        p.host = read(&f.host);
        if p.host.is_empty() {
            p.host = f.forge.default_host().to_string();
        }
        p.git_name = Some(read(&f.git_name)).filter(|s| !s.is_empty());
        p.git_email = Some(read(&f.git_email)).filter(|s| !s.is_empty());
        p.ssh_key = f.ssh_key.clone();
        p.signing_key = Some(read(&f.signing_key)).filter(|s| !s.is_empty());
        p.signing_format = f.signing_format.clone();
        p.sign_commits = f.sign_commits;
        p.sign_tags = f.sign_tags;
        p.owners = read(&f.owners).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let token = read(&f.token);
        let token_was_empty = token.is_empty();
        let id = p.id.clone();
        let res = state::guard(|| cmd::profile_save(&state::core(cx), p)).and_then(|r| r);
        match res {
            Ok(_) => {
                if !token.is_empty() {
                    let _ = cmd::secret_set(gitnoob_core::config::forge_key(&id), token);
                }
                state::reload_config(cx);
                shell_toasts::success(cx, "Profile saved");
                if let Some(f) = &mut self.profile {
                    f.is_new = false;
                    f.token_saved = f.token_saved || !token_was_empty;
                }
                crate::shell_forge::restart(cx);
                // A new token: the sidebars and toolbar read the pull requests again.
                if !token_was_empty {
                    crate::app::reload_reviews(cx);
                }
            }
            Err(e) => shell_toasts::error(cx, "Could not save the profile", e),
        }
        cx.notify();
    }

    fn test_ssh(&mut self, cx: &mut Context<Self>) {
        let Some(f) = &self.profile else { return };
        let host = f.host.read(cx).value().trim().to_string();
        let key = f.ssh_key.clone();
        let host = if host.is_empty() { f.forge.default_host().to_string() } else { host };
        self.ssh_test = Some((true, "Testing…".into()));
        cx.notify();
        let pid = f.id.clone();
        let task = state::call(cx, move |s| cmd::ssh_test(s, Some(host), key));
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                // Another profile is open by now: the answer was about the one before.
                if this.profile.as_ref().is_none_or(|f| f.id != pid) {
                    return;
                }
                this.ssh_test = Some(match res {
                    Ok(t) => (t.ok, t.message),
                    Err(e) => (false, e),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn install_update(&mut self, update: gitnoob_core::update::Update, cx: &mut Context<Self>) {
        self.installing = true;
        self.install_error = None;
        cx.notify();
        let task = state::call(cx, move |_| cmd::install_update(&update));
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                this.installing = false;
                match res {
                    Ok(restart) => crate::app::quit_and_restart(restart, cx),
                    Err(e) => this.install_error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn check_now(&mut self, cx: &mut Context<Self>) {
        self.checking = true;
        cx.notify();
        let task = state::call(cx, |s| cmd::check_update(s, Some(true)));
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                this.checking = false;
                this.update = Some(res);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Goes to `section`, leaving the search, and marks `id` there.
    fn jump(&mut self, section: &'static str, id: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        self.recording = None;
        self.query.clear();
        self.cursor = None;
        self.search.update(cx, |i, cx| i.set_value("", window, cx));
        self.scroll.set_offset(point(px(0.), px(0.)));
        match id {
            Some(id) => self.mark(id, window, cx),
            None => {
                self.marked = None;
                window.focus(&self.focus, cx);
                cx.notify();
            }
        }
    }

    /// Marks setting (or shortcut) `id` in the current section and scrolls to it.
    fn mark(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = setting(id) {
            self.section = s.section;
        }
        self.marked = Some(id);
        self.scroll_to = Some(id);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn move_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.results.is_empty() {
            return;
        }
        let len = self.results.len() as isize;
        let at = match self.cursor {
            None if delta > 0 => 0,
            None => len - 1,
            Some(c) => (c as isize + delta).rem_euclid(len),
        };
        self.cursor = Some(at as usize);
        self.scroll_to = Some(self.results[at as usize].target().1);
        cx.notify();
    }

    // ------------------------------------------------------------------------ sections

    fn render_profiles(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let config = state::config(cx).clone();
        let active = config.active_profile.clone();
        let editing = self.profile.as_ref().map(|f| f.id.clone());
        let mut list = h_flex().gap(u(6.)).flex_wrap();
        for p in &config.profiles {
            let on = editing.as_deref() == Some(p.id.as_str());
            let p2 = p.clone();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("prof-{}", p.id)))
                    .h(u(30.))
                    .px(u(12.))
                    .gap(u(6.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if on { c.accent } else { c.border })
                    .when(on, |el| el.bg(c.accent_soft))
                    .cursor_pointer()
                    .text_size(u(13.5))
                    .child(p.name.clone())
                    .when(active.as_deref() == Some(p.id.as_str()), |el| el.child(div().text_size(u(11.5)).text_color(c.muted).child("active")))
                    .on_click(cx.listener(move |this, _, window, cx| this.edit_profile(p2.clone(), false, window, cx))),
            );
        }
        list = list.child(Button::new("prof-new").label("New profile").icon(Icon::new(Lucide("plus"))).ghost().on_click(cx.listener(|this, _, window, cx| {
            let p = Profile::new("New profile", ForgeKind::GitHub);
            this.edit_profile(p, true, window, cx);
        })));

        let Some(f) = &self.profile else {
            return v_flex().gap(u(16.)).child(list).into_any_element();
        };
        let forge_ix = match f.forge {
            ForgeKind::None => 0,
            ForgeKind::GitHub => 1,
            ForgeKind::GitLab => 2,
        };
        let weak = cx.entity().downgrade();
        let w2 = weak.clone();
        let ssh_label = f.ssh_key.clone().map(|k| k.rsplit('/').next().unwrap_or(&k).to_string()).unwrap_or_else(|| "Let ssh choose (agent or ~/.ssh/config)".into());
        let keys = self.ssh_keys.clone();
        let current_key = f.ssh_key.clone();
        let ssh_select = Button::new("ssh-key").label(ssh_label).outline().dropdown_caret(true).w(u(320.)).h(u(32.)).dropdown_menu(move |menu, _, _| {
            let mut menu = shell_menu::menu(menu);
            let w = w2.clone();
            menu = menu.item(shell_menu::item("Let ssh choose (agent or ~/.ssh/config)").checked(current_key.is_none()).on_click(move |_, _, cx| {
                w.update(cx, |this, cx| {
                    if let Some(f) = &mut this.profile {
                        f.ssh_key = None;
                    }
                    cx.notify();
                })
                .ok();
            }));
            for k in &keys {
                let (w, path) = (w2.clone(), k.path.clone());
                menu = menu.item(shell_menu::item(format!("{}  ·  {}", k.name, k.kind)).checked(current_key.as_deref() == Some(k.path.as_str())).on_click(move |_, _, cx| {
                    w.update(cx, |this, cx| {
                        if let Some(f) = &mut this.profile {
                            f.ssh_key = Some(path.clone());
                        }
                        cx.notify();
                    })
                    .ok();
                }));
            }
            menu
        });
        let fmt_current = f.signing_format.clone().unwrap_or_default();
        let fmt_label = match fmt_current.as_str() {
            "ssh" => "SSH",
            "openpgp" => "GPG",
            "x509" => "X.509",
            _ => "Leave as is",
        };
        let w3 = weak.clone();
        let fmt_select = Button::new("sign-fmt").label(fmt_label).outline().dropdown_caret(true).w(u(160.)).h(u(32.)).dropdown_menu(move |menu, _, _| {
            let mut menu = shell_menu::menu(menu);
            for (v, l) in [("", "Leave as is"), ("ssh", "SSH"), ("openpgp", "GPG"), ("x509", "X.509")] {
                let w = w3.clone();
                menu = menu.item(shell_menu::item(l).checked(fmt_current == v).on_click(move |_, _, cx| {
                    w.update(cx, |this, cx| {
                        if let Some(f) = &mut this.profile {
                            f.signing_format = Some(v.to_string()).filter(|s| !s.is_empty());
                        }
                        cx.notify();
                    })
                    .ok();
                }));
            }
            menu
        });
        let token_url = cmd::forge_token_url(f.forge, f.host.read(cx).value().to_string());
        let is_active = active.as_deref() == Some(f.id.as_str());
        let can_delete = config.profiles.len() > 1 && !f.is_new;
        let id = f.id.clone();
        v_flex()
            .gap(u(18.))
            .child(list)
            .child(hairline(cx))
            .child(row2(field_col(label("profile.name"), text_input(&f.name), cx), field_col(label("profile.forge"), segmented("forge", &["None", "GitHub", "GitLab"], forge_ix, move |ix, _, cx| {
                weak.update(cx, |this, cx| {
                    if let Some(f) = &mut this.profile {
                        f.forge = [ForgeKind::None, ForgeKind::GitHub, ForgeKind::GitLab][ix];
                    }
                    cx.notify();
                })
                .ok();
            }, cx), cx)))
            .when(f.forge != ForgeKind::None, |el| {
                el.child(row2(
                    field_col(label("profile.host"), text_input(&f.host), cx),
                    field_col(
                        &if f.token_saved { format!("{} (saved)", label("profile.token")) } else { label("profile.token").to_string() },
                        v_flex().gap(u(4.)).child(text_input(&f.token)).when_some(token_url.clone(), |el, url| {
                            el.child(div().id("token-url").text_size(u(12.5)).text_color(c.match_fg).cursor_pointer().hover(|s| s.underline()).child("Create a token on the forge").on_click(move |_, _, cx| cx.open_url(&url)))
                        }),
                        cx,
                    ),
                ))
            })
            .child(section_label("Commit identity", cx))
            .child(row2(field_col(label("profile.git_name"), text_input(&f.git_name), cx), field_col(label("profile.git_email"), text_input(&f.git_email), cx)))
            .child(section_label("SSH", cx))
            .child(
                h_flex()
                    .gap(u(8.))
                    .child(ssh_select)
                    .child(Button::new("ssh-test").label("Test connection").outline().h(u(32.)).on_click(cx.listener(|this, _, _, cx| this.test_ssh(cx))))
                    .when_some(self.ssh_test.clone(), |el, (ok, msg)| el.child(div().flex_1().text_size(u(12.5)).text_color(if ok { c.success } else { c.danger }).whitespace_normal().child(msg))),
            )
            .child(section_label("Signing", cx))
            .child(h_flex().gap(u(8.)).child(fmt_select).child(div().flex_1().child(text_input(&f.signing_key))))
            .child(
                h_flex()
                    .gap(u(20.))
                    .child(tri_switch("sign-commits", label("profile.sign_commits"), f.sign_commits, cx, |f, v| f.sign_commits = v))
                    .child(tri_switch("sign-tags", label("profile.sign_tags"), f.sign_tags, cx, |f, v| f.sign_tags = v)),
            )
            .child(field_col(label("profile.owners"), text_input(&f.owners), cx))
            .child(hairline(cx))
            .child(
                h_flex()
                    .gap(u(8.))
                    .child(Button::new("prof-save").label(if f.is_new { "Create profile" } else { "Save profile" }).primary().on_click(cx.listener(|this, _, _, cx| this.save_profile(cx))))
                    .when(!is_active && !f.is_new, |el| {
                        let id = id.clone();
                        el.child(Button::new("prof-activate").label("Switch to it").outline().on_click(move |_, window, cx| {
                            if let Some(s) = crate::app::shell(cx) {
                                let id = id.clone();
                                s.update(cx, |s, cx| s.switch_profile(id, window, cx));
                            }
                        }))
                    })
                    .child(div().flex_1())
                    .when(can_delete, |el| {
                        let id = f.id.clone();
                        el.child(Button::new("prof-delete").label("Delete profile").danger().ghost().on_click(cx.listener(move |_, _, window, cx| {
                            let id = id.clone();
                            let weak = cx.entity().downgrade();
                            crate::shell_dialogs::confirm(window, cx, "Delete this profile?", "Its token is removed from the keychain. Repositories stay where they are.", "Delete", true, move |window, cx| {
                                let res = state::guard(|| cmd::profile_delete(&state::core(cx), id.clone())).and_then(|r| r);
                                state::reload_config(cx);
                                if let Err(e) = res {
                                    shell_toasts::error(cx, "Could not delete the profile", e);
                                }
                                let p = state::config(cx).active().cloned();
                                weak.update(cx, |this, cx| {
                                    this.profile = None;
                                    if let Some(p) = p {
                                        this.edit_profile(p, false, window, cx);
                                    }
                                })
                                .ok();
                            });
                        })))
                    }),
            )
            .into_any_element()
    }

    /// What setting `s` shows in its place (see `Body`). `g` is the global config.
    fn body(&mut self, s: &'static Setting, g: &Global, cx: &mut Context<Self>) -> Body {
        let c = ui(cx);
        let id = s.id;
        let open_router = g.ai.provider == AiProvider::OpenRouter;
        let toggle = |on: bool, set: fn(&mut Global, bool)| {
            Body::Row(Switch::new(id).checked(on).on_click(move |v: &bool, _, cx| {
                let v = *v;
                set_global(cx, |g| set(g, v));
            }).into_any_element())
        };
        let row = |el: AnyElement| Body::Row(el);
        match id {
            _ if s.section == "profiles" || s.section == "shortcuts" => Body::Jump,
            "ai.provider" => {
                const PROVIDERS: [AiProvider; 2] = [AiProvider::Claude, AiProvider::OpenRouter];
                let ix = PROVIDERS.iter().position(|p| *p == g.ai.provider).unwrap_or(0);
                let weak = cx.entity().downgrade();
                let control = segmented(id, &["Claude CLI", "OpenRouter"], ix, move |ix, _, cx| {
                    let p = PROVIDERS[ix];
                    set_global(cx, |g| g.ai.provider = p);
                    weak.update(cx, |this, cx| {
                        this.cli_models.clear();
                        this.load_models(false, cx);
                    })
                    .ok();
                }, cx);
                // Only worth a line when something is wrong.
                let missing = self.cli.iter().find(|i| i.provider == g.ai.provider && !i.available).map(|i| format!("`{}` is not installed or not on PATH", i.binary));
                row(v_flex().items_end().gap(u(4.)).child(control).when_some(missing, |el, m| el.child(div().text_size(u(12.5)).text_color(c.warning).child(m))).into_any_element())
            }
            "ai.key" if open_router => row(
                h_flex()
                    .gap(u(8.))
                    .when(self.openrouter_saved, |el| el.child(div().text_size(u(12.5)).text_color(c.muted).child("saved")))
                    .child(div().w(u(260.)).child(text_input(&self.openrouter_key)))
                    .child(Button::new("or-save").label("Save key").outline().h(u(32.)).on_click(cx.listener(|this, _, window, cx| {
                        let v = this.openrouter_key.read(cx).value().to_string();
                        this.save_openrouter(v, window, cx);
                    })))
                    .into_any_element(),
            ),
            "ai.model" if open_router => {
                let current = g.ai.model.clone().unwrap_or_default();
                let models = self.models.clone();
                let label = models.iter().find(|m| m.id == current).map(|m| m.name.clone()).unwrap_or_else(|| if current.is_empty() { "Choose a model".into() } else { current.clone() });
                let model_select = Button::new("or-model").label(label).outline().dropdown_caret(true).w(u(320.)).h(u(32.)).dropdown_menu(move |menu, _, _| {
                    let mut menu = shell_menu::menu(menu).max_h(px(420.)).scrollable(true);
                    for m in models.iter().take(300) {
                        let id = m.id.clone();
                        let price = format!("${:.2} / ${:.2} per M", m.prompt_price * 1_000_000., m.completion_price * 1_000_000.);
                        menu = menu.item(shell_menu::item(format!("{}  ·  {price}", m.name)).checked(m.id == current).on_click(move |_, _, cx| {
                            let id = id.clone();
                            set_global(cx, |g| g.ai.model = Some(id));
                        }));
                    }
                    menu
                });
                row(h_flex().gap(u(4.)).child(model_select).child(Button::new("or-refresh").icon(Icon::new(Lucide("refresh-cw"))).ghost().tooltip("Refresh the list").on_click(cx.listener(|this, _, _, cx| this.load_models(true, cx)))).into_any_element())
            }
            "ai.model" => {
                let mut opts: Vec<(String, String)> = vec![(String::new(), "The CLI's default".into())];
                opts.extend(self.cli_models.iter().map(|m| (m.id.clone(), if m.note.is_empty() { m.name.clone() } else { format!("{} · {}", m.name, m.note) })));
                let cur = g.ai.claude_model.clone().unwrap_or_default();
                let refs: Vec<(&str, &str)> = opts.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
                row(select(id, &cur, &refs, 300., move |v, cx| {
                    let v = Some(v).filter(|s| !s.is_empty());
                    set_global(cx, |g| g.ai.claude_model = v)
                }).into_any_element())
            }
            "ai.effort" if !open_router => {
                let cur_model = g.ai.claude_model.clone().unwrap_or_default();
                let efforts: Vec<String> = self.cli_models.iter().find(|m| m.id == cur_model).map(|m| m.effort_levels.clone()).unwrap_or_default();
                if efforts.is_empty() {
                    return Body::Hidden;
                }
                let mut opts: Vec<(String, String)> = vec![(String::new(), "Default".into())];
                opts.extend(efforts.iter().map(|e| (e.clone(), e.clone())));
                let refs: Vec<(&str, &str)> = opts.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
                row(select(id, g.ai.claude_effort.as_deref().unwrap_or(""), &refs, 200., move |v, cx| {
                    let v = Some(v).filter(|s| !s.is_empty());
                    set_global(cx, |g| g.ai.claude_effort = v)
                }).into_any_element())
            }
            "ai.thinking" if open_router => row(select(id, &g.ai.reasoning, &[("off", "Off"), ("minimal", "Minimal"), ("low", "Low"), ("medium", "Medium"), ("high", "High")], 160., |v, cx| set_global(cx, |g| g.ai.reasoning = v)).into_any_element()),
            "ai.tokens" if open_router => row(stepper(id, g.ai.max_tokens as i64, 256, 32_000, 256, |v, cx| set_global(cx, |g| g.ai.max_tokens = v as u32)).into_any_element()),
            "ai.key" | "ai.effort" | "ai.thinking" | "ai.tokens" => Body::Hidden,
            "ai.prompt" => {
                let default_prompt = gitnoob_core::ai::DEFAULT_COMMIT_PROMPT.to_string();
                let custom = g.ai.commit_prompt.is_some();
                Body::Block(
                    v_flex()
                        .pt(u(8.))
                        .gap(u(8.))
                        .child(
                            h_flex()
                                .min_h(u(28.))
                                .gap(u(8.))
                                .child(div().text_size(u(14.)).child(s.label))
                                .child(div().flex_1())
                                .when(custom, |el| {
                                    el.child(Button::new("prompt-reset").label("Reset").ghost().small().tooltip("Put the built-in instructions back").on_click(cx.listener(move |this, _, window, cx| {
                                        let d = default_prompt.clone();
                                        this.prompt.update(cx, |i, cx| i.set_value(d, window, cx));
                                        set_global(cx, |g| g.ai.commit_prompt = None);
                                    })))
                                }),
                        )
                        .child(Textarea::new(&self.prompt).h(u(160.)))
                        .into_any_element(),
                )
            }
            "ai.ticket" => toggle(g.commit.ticket_prefix, |g, v| g.commit.ticket_prefix = v),
            "ai.review_prompt" => {
                let default_prompt = gitnoob_core::ai::DEFAULT_REVIEW_PROMPT.to_string();
                let custom = g.ai.review_prompt.is_some();
                Body::Block(
                    v_flex()
                        .pt(u(8.))
                        .gap(u(8.))
                        .child(
                            h_flex()
                                .min_h(u(28.))
                                .gap(u(8.))
                                .child(div().text_size(u(14.)).child(s.label))
                                .child(div().flex_1())
                                .when(custom, |el| {
                                    el.child(Button::new("review-prompt-reset").label("Reset").ghost().small().tooltip("Put the built-in instructions back").on_click(cx.listener(move |this, _, window, cx| {
                                        let d = default_prompt.clone();
                                        this.review_prompt.update(cx, |i, cx| i.set_value(d, window, cx));
                                        set_global(cx, |g| g.ai.review_prompt = None);
                                    })))
                                }),
                        )
                        .child(Textarea::new(&self.review_prompt).h(u(160.)))
                        .into_any_element(),
                )
            }
            "theme" => {
                let ix = match g.ui_theme.as_str() {
                    "dark" => 0,
                    "light" => 1,
                    _ => 2,
                };
                row(segmented(id, &["Dark", "Light", "System"], ix, |ix, _, cx| {
                    let t = ["dark", "light", "system"][ix].to_string();
                    set_global(cx, |g| g.ui_theme = t);
                }, cx).w(u(260.)).into_any_element())
            }
            "zoom" => row(stepper_f(id, g.ui_zoom).into_any_element()),
            "avatars" => toggle(g.show_avatars, |g, v| g.show_avatars = v),
            "file_icons" => toggle(g.file_icons, |g, v| g.file_icons = v),
            "fetch_open" => toggle(g.auto_fetch_on_open, |g, v| g.auto_fetch_on_open = v),
            "fetch_every" => row(stepper(id, g.auto_fetch_minutes as i64, 0, 240, 5, |v, cx| {
                set_global(cx, |g| g.auto_fetch_minutes = v as u32);
                if let Some(s) = crate::app::shell(cx) {
                    s.update(cx, |s, cx| s.schedule_fetch(cx));
                }
            }).into_any_element()),
            "trunk_current" => toggle(g.keep_trunk_current, |g, v| g.keep_trunk_current = v),
            "announce" => toggle(g.announce_remote_moves, |g, v| g.announce_remote_moves = v),
            "tidy" => toggle(g.suggest_tidy, |g, v| g.suggest_tidy = v),
            "auto_stash" => toggle(g.auto_stash, |g, v| g.auto_stash = v),
            "diverged" => row(select(id, &g.diverged_checkout, &[("ask", "Ask what to do"), ("rebase", "Rebase my commits onto the remote"), ("merge", "Merge the remote into my branch"), ("leave", "Just switch, and leave them diverged")], 300., |v, cx| set_global(cx, |g| g.diverged_checkout = v)).into_any_element()),
            "update_trunk" => row(select(id, &g.update_from_trunk, &[("auto", "Rebase branches only I have, merge into pushed ones"), ("rebase", "Always rebase onto main"), ("merge", "Always merge main in")], 340., |v, cx| set_global(cx, |g| g.update_from_trunk = v)).into_any_element()),
            "post_merge" => toggle(g.post_merge_switch, |g, v| g.post_merge_switch = v),
            "update_refs" => toggle(g.update_refs, |g, v| g.update_refs = v),
            "rerere" => {
                // Per repository: only with one open.
                let Some(root) = crate::app::active_project(cx).map(|p| p.read(cx).root.to_string_lossy().into_owned()) else { return Body::Hidden };
                let on = g.rerere_on.contains(&root);
                row(Switch::new(id).checked(on).on_click(move |_, _, cx| {
                    if let Some(p) = crate::app::active_project(cx) {
                        let t = p.read(cx).call(cx, move |s| cmd::set_rerere(s, !on).map(|_| ()));
                        t.detach();
                        state::reload_config(cx);
                    }
                }).into_any_element())
            }
            "warn_trunk" => toggle(g.warn_push_to_trunk, |g, v| g.warn_push_to_trunk = v),
            "offer_review" => toggle(g.offer_review_after_push, |g, v| g.offer_review_after_push = v),
            "guard" => toggle(g.commit.guard, |g, v| g.commit.guard = v),
            "guard_debug" => toggle(g.commit.guard_debug, |g, v| g.commit.guard_debug = v),
            "verify" => toggle(g.verify_signatures, |g, v| g.verify_signatures = v),
            "profile_match" => row(select(id, &g.profile_match, &[("ask", "Ask whether to use that profile for it"), ("switch", "Use that profile for it"), ("off", "Do nothing")], 320., |v, cx| set_global(cx, |g| g.profile_match = v)).into_any_element()),
            "notify" => toggle(g.check_notifications, |g, v| g.check_notifications = v),
            "wt_tab" => toggle(g.worktree_replaces_tab, |g, v| g.worktree_replaces_tab = v),
            "sidebar_tab" => {
                let on = g.shared_sidebar_tab;
                row(Switch::new(id).checked(on).on_click(move |_, _, cx| {
                    // Turned on, every project follows the one that is open now.
                    let open = crate::app::active_project(cx).map(|p| {
                        let root = p.read(cx).root.to_string_lossy().into_owned();
                        crate::shell_store::sidebar_mode(cx, &root)
                    });
                    if let (false, Some(mode)) = (on, open) {
                        crate::shell_store::update(cx, |s| s.sidebar_mode = mode.to_string());
                    }
                    set_global(cx, |g| g.shared_sidebar_tab = !on);
                }).into_any_element())
            }
            "graph_page" => row(stepper(id, g.graph_page_size as i64, 100, 20_000, 100, |v, cx| set_global(cx, |g| g.graph_page_size = v as usize)).into_any_element()),
            "code_size" => row(stepper(id, g.editor_font_size as i64, 9, 28, 1, |v, cx| set_global(cx, |g| g.editor_font_size = v as u32)).into_any_element()),
            "code_font" => row(select(id, &g.code_font, &[("jetbrains-mono", "JetBrains Mono"), ("fira-code", "Fira Code"), ("system", "The system’s monospace")], 240., |v, cx| set_global(cx, |g| g.code_font = v)).into_any_element()),
            "ligatures" => toggle(g.code_ligatures, |g, v| g.code_ligatures = v),
            "whitespace" => toggle(g.show_whitespace, |g, v| g.show_whitespace = v),
            "indent_style" => row(select(id, &g.indent_style, &[("detect", "Detect from file"), ("spaces", "Spaces"), ("tabs", "Tabs")], 200., |v, cx| set_global(cx, |g| g.indent_style = v)).into_any_element()),
            "indent_size" => row(stepper(id, g.indent_size as i64, 1, 8, 1, |v, cx| set_global(cx, |g| g.indent_size = v as u32)).into_any_element()),
            "tab_width" => row(stepper(id, g.tab_width as i64, 1, 8, 1, |v, cx| set_global(cx, |g| g.tab_width = v as u32)).into_any_element()),
            "autocomplete" => toggle(g.autocomplete, |g, v| g.autocomplete = v),
            "autocomplete_typing" => toggle(g.autocomplete_typing, |g, v| g.autocomplete_typing = v),
            "usages" => toggle(g.usage_counts, |g, v| g.usage_counts = v),
            "version" => row(div().text_size(u(14.)).child(cmd::app_version()).into_any_element()),
            "check_updates" => toggle(g.check_updates, |g, v| g.check_updates = v),
            "check_now" => {
                let mut body = v_flex().gap(u(14.)).child(h_flex().child(Button::new("check-now").label(if self.checking { "Checking…" } else { s.label }).outline().on_click(cx.listener(|this, _, _, cx| this.check_now(cx)))));
                // What the check at launch found, until "Check now" is pressed here.
                let known = self.update.clone().or_else(|| crate::app::shell(cx).and_then(|s| s.read(cx).update.clone()).map(|u| Ok(Some(u))));
                match &known {
                    Some(Ok(Some(u_))) => {
                        let page = u_.page.clone();
                        // A copy that can install the update itself offers that; the download is
                        // for one that cannot (a .deb install, say).
                        let asset = u_.asset_url.clone().filter(|_| u_.bundle.is_none());
                        let installable = u_.bundle.is_some().then(|| u_.clone());
                        let installing = self.installing;
                        body = body
                            .child(div().text_size(u(15.)).font_weight(FontWeight::SEMIBOLD).child(format!("gitnoob {} is available", u_.version)))
                            .child(div().id("notes").max_h(u(220.)).overflow_y_scroll().text_size(u(13.)).text_color(c.muted).whitespace_normal().child(u_.notes.clone()))
                            .child(
                                h_flex()
                                    .gap(u(8.))
                                    .when_some(installable, |el, up| {
                                        el.child(
                                            Button::new("install")
                                                .label(if installing { "Installing…" } else { "Install and restart" })
                                                .primary()
                                                .disabled(installing)
                                                .on_click(cx.listener(move |this, _, _, cx| this.install_update(up.clone(), cx))),
                                        )
                                    })
                                    .when_some(asset, |el, a| el.child(Button::new("dl").label("Download").primary().on_click(move |_, _, cx| cx.open_url(&a))))
                                    .child(Button::new("page").label("Release page").outline().on_click(move |_, _, cx| cx.open_url(&page))),
                            )
                            .when_some(self.install_error.clone(), |el, e| el.child(div().text_size(u(13.5)).text_color(c.danger).whitespace_normal().child(e)));
                    }
                    Some(Ok(None)) => body = body.child(div().text_size(u(13.5)).text_color(c.success).child("You have the latest version.")),
                    Some(Err(e)) => body = body.child(div().text_size(u(13.5)).text_color(c.danger).child(e.clone())),
                    None => {}
                }
                Body::Block(body.into_any_element())
            }
            _ => Body::Hidden,
        }
    }

    /// Setting `s` drawn in its place. In search results its label (or the whole row, for a
    /// link) goes to it in its section.
    fn setting_el(&mut self, s: &'static Setting, g: &Global, searching: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let weak = cx.entity().downgrade();
        let go = searching.then(|| {
            let (section, id) = (s.section, s.id);
            Rc::new(move |window: &mut Window, cx: &mut App| {
                weak.update(cx, |this, cx| this.jump(section, Some(id), window, cx)).ok();
            }) as Rc<dyn Fn(&mut Window, &mut App)>
        });
        Some(match self.body(s, g, cx) {
            Body::Row(control) => row(s.id, s.label, s.hint, control, go, cx).into_any_element(),
            Body::Block(el) => el,
            Body::Jump => jump_row(s.id, s.label, go, cx).into_any_element(),
            Body::Hidden => return None,
        })
    }

    /// Pushes a row, marked when it is the marked one, and scrolls to it when asked to.
    fn push(&mut self, out: &mut Vec<AnyElement>, id: &'static str, el: AnyElement, on: bool, cx: &App) {
        if self.scroll_to == Some(id) {
            if self.query.is_empty() {
                // Jumped here: near the top, with the row above it (often its group) in view.
                self.scroll.scroll_to_top_of_item(out.len().saturating_sub(1));
            } else {
                self.scroll.scroll_to_item(out.len());
            }
            self.scroll_to = None;
        }
        let c = ui(cx);
        out.push(div().mx(u(-10.)).px(u(10.)).rounded(px(4.)).when(on, |el| el.bg(c.accent_soft)).child(el).into_any_element());
    }

    /// The rows of a section drawn from `SETTINGS` (every section but Profiles and Shortcuts).
    fn section_rows(&mut self, section: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let g = state::config(cx).global.clone();
        let mut out = Vec::new();
        let mut group = "";
        for s in SETTINGS.iter().filter(|s| s.section == section) {
            let Some(el) = self.setting_el(s, &g, false, cx) else { continue };
            if s.group != group {
                group = s.group;
                out.push(div().pt(u(6.)).child(section_label(group, cx)).into_any_element());
            }
            let on = self.marked == Some(s.id);
            self.push(&mut out, s.id, el, on, cx);
        }
        out
    }

    /// Search results: matching settings, and shortcuts, under their section's name.
    fn search_rows(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let g = state::config(cx).global.clone();
        let q = self.query.clone();
        let ql = q.to_lowercase();
        let mut out = Vec::new();
        let mut results = Vec::new();
        for (section, name, _) in SECTIONS {
            let mut rows: Vec<(Found, AnyElement)> = Vec::new();
            for s in search(&q).filter(|s| s.section == *section) {
                if let Some(el) = self.setting_el(s, &g, true, cx) {
                    rows.push((Found::Setting(s), el));
                }
            }
            if *section == "shortcuts" {
                for s in SHORTCUTS {
                    let keys = shortcuts::label(&shortcuts::keys_for(s.id, cx)).to_lowercase();
                    if finder::text_match(&q, s.label, s.group).is_some() || keys == ql {
                        rows.push((Found::Shortcut(s), self.shortcut_row(s, true, cx)));
                    }
                }
            }
            if rows.is_empty() {
                continue;
            }
            out.push(div().pt(if out.is_empty() { u(0.) } else { u(10.) }).child(section_label(*name, cx)).into_any_element());
            for (found, el) in rows {
                let on = self.cursor == Some(results.len());
                results.push(found);
                self.push(&mut out, found.target().1, el, on, cx);
            }
        }
        self.results = results;
        out
    }

    fn render_shortcuts(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let q = self.shortcut_filter.read(cx).value().to_lowercase();
        let mut out = vec![div().pb(u(8.)).child(text_input(&self.shortcut_filter)).into_any_element()];
        let mut group = "";
        for s in SHORTCUTS {
            let keys = shortcuts::keys_for(s.id, cx);
            if !q.is_empty() && !s.label.to_lowercase().contains(&q) && !shortcuts::label(&keys).to_lowercase().contains(&q) {
                continue;
            }
            if s.group != group {
                group = s.group;
                out.push(div().pt(u(12.)).pb(u(4.)).child(section_label(s.group, cx)).into_any_element());
            }
            let el = self.shortcut_row(s, false, cx);
            let on = self.marked == Some(s.id);
            self.push(&mut out, s.id, el, on, cx);
        }
        out
    }

    /// One shortcut: its label, keys, and Change / Reset.
    fn shortcut_row(&mut self, s: &'static shortcuts::Shortcut, searching: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = ui(cx);
        let keys = shortcuts::keys_for(s.id, cx);
        let changed = state::config(cx).global.shortcuts.get(s.id).is_some_and(|k| !k.is_empty());
        let recording = self.recording == Some(s.id);
        let id = s.id;
        h_flex()
            .min_h(u(34.))
            .gap(u(10.))
            .child(
                div()
                    .id(SharedString::from(format!("sc-{id}")))
                    .flex_1()
                    .text_size(u(13.5))
                    .child(s.label)
                    .when(searching, |el| {
                        el.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| this.jump("shortcuts", Some(id), window, cx)))
                    }),
            )
            .when(recording, |el| el.child(div().text_size(u(12.5)).text_color(c.match_fg).child("Press the new keys… (Esc cancels)")))
            .when(!recording && !keys.is_empty(), |el| el.child(keycap(shortcuts::label(&keys), cx)))
            .when(shortcuts::rebindable(s), |el| {
                el.child(Button::new(SharedString::from(format!("rebind-{id}"))).label(if recording { "Cancel" } else { "Change" }).ghost().small().on_click(cx.listener(move |this, _, window, cx| {
                    this.recording = if this.recording == Some(id) { None } else { Some(id) };
                    window.focus(&this.focus, cx);
                    cx.notify();
                })))
                .when(changed, |el| {
                    el.child(Button::new(SharedString::from(format!("reset-{id}"))).label("Reset").ghost().small().on_click(cx.listener(move |_, _, _, cx| {
                        let old = shortcuts::keys_for(id, cx);
                        set_global(cx, |g| {
                            g.shortcuts.remove(id);
                        });
                        let new = shortcuts::keys_for(id, cx);
                        shortcuts::rebind(id, &old, &new, cx);
                        cx.notify();
                    })))
                })
            })
            .into_any_element()
    }
}

// ------------------------------------------------------------------------------ helpers

fn set_global(cx: &mut App, f: impl FnOnce(&mut Global)) {
    if let Err(e) = state::update_config(cx, |c| f(&mut c.global)) {
        shell_toasts::error(cx, "Could not save the setting", e);
    }
}

type Go = Rc<dyn Fn(&mut Window, &mut App)>;

/// A setting's row: label (and hint) on the left, its control on the right. With `go` the label
/// is a link to the setting in its section (search results).
fn row(id: &'static str, label: &str, hint_text: &str, control: impl IntoElement, go: Option<Go>, cx: &App) -> Stateful<Div> {
    let c = ui(cx);
    let text = v_flex()
        .id(SharedString::from(format!("label-{id}")))
        .min_w_0()
        .flex_1()
        .child(div().text_size(u(14.)).text_color(c.text).child(label.to_string()))
        .when(!hint_text.is_empty(), |el| el.child(div().text_size(u(12.5)).text_color(c.muted).child(hint_text.to_string())))
        .when_some(go, |el, go| el.cursor_pointer().on_click(move |_, window, cx| go(window, cx)));
    h_flex().id(SharedString::from(format!("row-{id}"))).w_full().min_h(u(40.)).gap(u(16.)).justify_between().child(text).child(div().flex_none().child(control))
}

/// A setting that is edited somewhere else in settings (the profile form, the shortcut list):
/// its label and an arrow; the whole row goes there.
fn jump_row(id: &'static str, label: &str, go: Option<Go>, cx: &App) -> Stateful<Div> {
    let c = ui(cx);
    h_flex()
        .id(SharedString::from(format!("row-{id}")))
        .w_full()
        .min_h(u(40.))
        .gap(u(16.))
        .cursor_pointer()
        .child(div().flex_1().min_w_0().text_size(u(14.)).text_color(c.text).child(label.to_string()))
        .child(Icon::new(Lucide("arrow-right")).size(u(15.)).text_color(c.muted))
        .when_some(go, |el, go| el.on_click(move |_, window, cx| go(window, cx)))
}

fn tri_switch(id: &'static str, label: &'static str, value: Option<bool>, cx: &mut Context<SettingsView>, set: fn(&mut ProfileForm, Option<bool>)) -> impl IntoElement {
    let weak = cx.entity().downgrade();
    Switch::new(id).label(label).checked(value.unwrap_or(false)).on_click(move |v: &bool, _, cx| {
        let v = *v;
        weak.update(cx, |this, cx| {
            if let Some(f) = &mut this.profile {
                set(f, Some(v));
            }
            cx.notify();
        })
        .ok();
    })
}

fn field_col(label: &str, child: impl IntoElement, cx: &App) -> Div {
    v_flex().gap(u(6.)).flex_1().min_w_0().child(div().text_size(u(12.5)).text_color(ui(cx).muted).child(label.to_string())).child(child)
}

fn row2(a: impl IntoElement, b: impl IntoElement) -> Div {
    h_flex().gap(u(16.)).items_start().child(a).child(b)
}

fn select(id: &'static str, current: &str, options: &[(&str, &str)], width: f32, on_pick: impl Fn(String, &mut App) + 'static) -> impl IntoElement {
    let label = options.iter().find(|(v, _)| *v == current).map(|(_, l)| l.to_string()).unwrap_or_else(|| current.to_string());
    let options: Vec<(String, String)> = options.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect();
    let current = current.to_string();
    let on_pick = Rc::new(on_pick);
    Button::new(id).label(label).outline().dropdown_caret(true).w(u(width)).h(u(32.)).dropdown_menu(move |menu, _, _| {
        let mut menu = shell_menu::menu(menu).max_h(px(420.)).scrollable(true);
        for (v, l) in &options {
            let (v2, pick) = (v.clone(), on_pick.clone());
            menu = menu.item(shell_menu::item(l.clone()).checked(*v == current).on_click(move |_, _, cx| pick(v2.clone(), cx)));
        }
        menu
    })
}

fn stepper(id: &'static str, value: i64, min: i64, max: i64, step: i64, set: impl Fn(i64, &mut App) + 'static) -> impl IntoElement {
    let set = Rc::new(set);
    let s2 = set.clone();
    h_flex()
        .gap(u(4.))
        .child(Button::new(SharedString::from(format!("{id}-minus"))).icon(Icon::new(Lucide("minus"))).ghost().small().w(u(28.)).h(u(28.)).on_click(move |_, _, cx| s2((value - step).max(min), cx)))
        .child(div().min_w(u(56.)).text_center().text_size(u(14.)).child(value.to_string()))
        .child(Button::new(SharedString::from(format!("{id}-plus"))).icon(Icon::new(Lucide("plus"))).ghost().small().w(u(28.)).h(u(28.)).on_click(move |_, _, cx| set((value + step).min(max), cx)))
}

fn stepper_f(id: &'static str, zoom: f32) -> impl IntoElement {
    h_flex()
        .gap(u(4.))
        .child(Button::new(SharedString::from(format!("{id}-minus"))).icon(Icon::new(Lucide("minus"))).ghost().small().w(u(28.)).h(u(28.)).on_click(|_, w, cx| w.dispatch_action(Box::new(crate::actions::ZoomOut), cx)))
        .child(div().min_w(u(56.)).text_center().text_size(u(14.)).child(format!("{}%", (zoom * 100.).round())))
        .child(Button::new(SharedString::from(format!("{id}-plus"))).icon(Icon::new(Lucide("plus"))).ghost().small().w(u(28.)).h(u(28.)).on_click(|_, w, cx| w.dispatch_action(Box::new(crate::actions::ZoomIn), cx)))
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        // 640px tall, or what a short window leaves around the dialog.
        let rem = f32::from(window.rem_size()) / crate::theme::BASE_FONT;
        let height = (f32::from(window.viewport_size().height) - 64.).min(640. * rem).max(300.);
        let searching = !self.query.is_empty();
        let (title, rows): (SharedString, Vec<AnyElement>) = if searching {
            let rows = self.search_rows(cx);
            let n = self.results.len();
            (if n == 1 { "1 result".into() } else { format!("{n} results").into() }, rows)
        } else {
            self.results.clear();
            let rows = match self.section {
                "profiles" => vec![self.render_profiles(cx)],
                "shortcuts" => self.render_shortcuts(cx),
                section => self.section_rows(section, cx),
            };
            (section_name(self.section).into(), rows)
        };
        // A target that is not drawn (a profile field) is not waited for.
        self.scroll_to = None;
        let hit_sections: Vec<&str> = if searching { self.results.iter().map(|f| f.target().0).collect() } else { Vec::new() };
        let search_box = div()
            .pb(u(8.))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if !this.query.is_empty() {
                    this.move_cursor(-1, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if !this.query.is_empty() {
                    this.move_cursor(1, cx);
                    cx.stop_propagation();
                }
            }))
            // The dialog binds ↵ to close itself: in the search box ↵ only goes to a result.
            .capture_action(cx.listener(|_, _: &gpui_component::dialog::Confirm, _, cx| cx.stop_propagation()))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                // Esc clears the search first; the next one closes settings.
                if !this.query.is_empty() {
                    this.jump(this.section, None, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(Input::new(&self.search).h(u(32.)).prefix(Icon::new(Lucide("search")).size(u(14.)).text_color(c.placeholder)).cleanable(true));
        let nav = v_flex().w(u(200.)).flex_none().h_full().p(u(10.)).gap(u(2.)).bg(c.sidebar).border_r_1().border_color(c.border).child(search_box).children(SECTIONS.iter().map(|(id, label, icon)| {
            let id = *id;
            let on = !searching && self.section == id;
            let dim = searching && !hit_sections.contains(&id);
            h_flex()
                .id(id)
                .h(u(32.))
                .px(u(10.))
                .gap(u(10.))
                .rounded(px(4.))
                .text_size(u(14.))
                .cursor_pointer()
                .when(on, |el| el.bg(c.selected).text_color(c.text))
                .when(!on, |el| el.text_color(if dim { c.placeholder } else { c.muted }).hover(|s| s.bg(c.hover).text_color(c.text)))
                .child(Icon::new(Lucide(icon)).size(u(15.)))
                .child(*label)
                .on_click(cx.listener(move |this, _, window, cx| this.jump(id, None, window, cx)))
        }));
        let empty = rows.is_empty();
        h_flex()
            .h(px(height))
            .w_full()
            .track_focus(&self.focus)
            // ⌘F: the search box, from anywhere in settings.
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                if this.recording.is_none() && k.key == "f" && (k.modifiers.platform || k.modifiers.control) && !k.modifiers.shift && !k.modifiers.alt {
                    this.search.update(cx, |i, cx| i.focus(window, cx));
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let Some(id) = this.recording else { return };
                cx.stop_propagation();
                if ev.keystroke.key == "escape" {
                    this.recording = None;
                    cx.notify();
                    return;
                }
                if let Some(keys) = shortcuts::from_keystroke(&ev.keystroke) {
                    let old = shortcuts::keys_for(id, cx);
                    set_global(cx, |g| {
                        g.shortcuts.insert(id.to_string(), keys.clone());
                    });
                    shortcuts::rebind(id, &old, &keys, cx);
                    this.recording = None;
                    cx.notify();
                }
            }))
            .child(nav)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(h_flex().h(u(52.)).flex_none().px(u(24.)).border_b_1().border_color(c.border).text_size(u(15.)).font_weight(FontWeight::MEDIUM).child(title))
                    .child(
                        div().flex_1().min_h_0().relative().child(
                            v_flex()
                                .id("settings-body")
                                .size_full()
                                .px(u(24.))
                                .py(u(18.))
                                .gap(u(14.))
                                .track_scroll(&self.scroll)
                                .overflow_y_scroll()
                                .children(rows)
                                .when(empty && searching, |el| el.child(div().text_size(u(14.)).text_color(c.placeholder).child("No settings match"))),
                        )
                        .vertical_scrollbar(&self.scroll),
                    ),
            )
    }
}
