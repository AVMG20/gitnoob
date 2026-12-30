use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Which forge a profile talks to.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum ForgeKind {
    #[default]
    None,
    GitHub,
    GitLab,
}

impl ForgeKind {
    pub fn default_host(&self) -> &'static str {
        match self {
            ForgeKind::GitHub => "github.com",
            ForgeKind::GitLab => "gitlab.com",
            ForgeKind::None => "",
        }
    }
}

/// One repository in a profile's tab strip.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Project {
    pub path: String,
    pub name: String,
}

/// A profile is a working context: which forge, which identity, which
/// repositories are open. Switching profiles swaps all three at once.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub forge: ForgeKind,
    /// Host for the forge, so self-hosted GitLab works.
    #[serde(default)]
    pub host: String,
    /// Overrides `user.name` / `user.email` when set on a repository.
    #[serde(default)]
    pub git_name: Option<String>,
    #[serde(default)]
    pub git_email: Option<String>,
    /// Private key this profile authenticates with. Unset means ssh decides for
    /// itself, the way it did before profiles existed. Set, and every git
    /// command run under this profile uses that key and no other, which is what
    /// lets a work account and a personal account share one machine.
    #[serde(default)]
    pub ssh_key: Option<String>,
    /// The key commits and tags made under this profile are signed with —
    /// `user.signingkey`. Unset leaves whatever the machine already says.
    #[serde(default)]
    pub signing_key: Option<String>,
    /// `gpg.format`: `openpgp`, `ssh` or `x509`.
    #[serde(default)]
    pub signing_format: Option<String>,
    /// `commit.gpgsign`. `None` means the profile has no opinion and the
    /// repository's own configuration is left exactly as it is.
    #[serde(default)]
    pub sign_commits: Option<bool>,
    /// `tag.gpgsign`.
    #[serde(default)]
    pub sign_tags: Option<bool>,
    #[serde(default)]
    pub projects: Vec<Project>,
    /// Every repository opened under this profile, newest first — including
    /// the ones whose tabs have since been closed. This is what the switcher
    /// searches, so closing a tab does not mean hunting for the folder again.
    #[serde(default)]
    pub recents: Vec<Project>,
    #[serde(default)]
    pub active_project: Option<String>,
    /// The accounts, organisations or groups on its host this profile is for.
    /// Empty means anything on the host. Only read when a repository is opened,
    /// to tell which profile its remote belongs to when two share a host.
    #[serde(default)]
    pub owners: Vec<String>,
}

/// How many repositories a profile remembers having opened.
pub const RECENTS_KEPT: usize = 40;

impl Profile {
    pub fn new(name: &str, forge: ForgeKind) -> Self {
        Profile {
            id: new_id(),
            name: name.to_string(),
            host: forge.default_host().to_string(),
            forge,
            git_name: None,
            git_email: None,
            ssh_key: None,
            signing_key: None,
            signing_format: None,
            sign_commits: None,
            sign_tags: None,
            projects: Vec::new(),
            recents: Vec::new(),
            active_project: None,
            owners: Vec::new(),
        }
    }
}

/// Settings that are the same whichever profile is active.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Global {
    #[serde(default)]
    pub ai: Ai,
    #[serde(default = "default_page_size")]
    pub graph_page_size: usize,
    /// Fetch as soon as a project tab is opened, so the ahead/behind counts are
    /// true rather than whatever they were last session.
    #[serde(default = "yes")]
    pub auto_fetch_on_open: bool,
    /// Keep fetching this often while a project is open. Zero turns it off.
    #[serde(default = "default_fetch_minutes")]
    pub auto_fetch_minutes: u32,
    /// Stash uncommitted work before a branch switch or pull, then put it back.
    #[serde(default = "yes")]
    pub auto_stash: bool,
    /// What checking out a remote branch does when its local branch has
    /// commits of its own while the remote also moved on: `ask`, `rebase`,
    /// `merge` or `leave`. A branch that is merely behind is always
    /// fast-forwarded — that can lose nothing, so it is not a question.
    #[serde(default = "default_diverged_checkout")]
    pub diverged_checkout: String,
    /// Look up a picture for each commit author. Off, and the window draws
    /// initials instead and asks nobody anything.
    #[serde(default = "yes")]
    pub show_avatars: bool,
    /// Ask GitHub once at launch whether there is a newer release. Off, and the
    /// only check is the button in settings.
    #[serde(default = "yes")]
    pub check_updates: bool,
    /// "3 usages" over each function, method and class in the editor.
    #[serde(default = "yes")]
    pub usage_counts: bool,
    /// Suggestions in the editor: names from the file and the project, and
    /// what can follow `->`, `::` and `.`.
    #[serde(default = "yes")]
    pub autocomplete: bool,
    /// The list opens while typing. Off, it opens only on Ctrl+Space.
    #[serde(default = "yes")]
    pub autocomplete_typing: bool,
    /// Unused: framework support is on whenever a framework is detected.
    /// Kept so older config files load and keep their value.
    #[serde(default = "yes")]
    pub frameworks: bool,
    /// Unused: magequery support was removed. Kept so older config files
    /// load and keep their value.
    #[serde(default)]
    pub magequery_path: Option<String>,
    /// A small type icon (PHP, TypeScript, a folder…) before each file name.
    #[serde(default = "yes")]
    pub file_icons: bool,
    /// How the editor indents when neither `.editorconfig` nor the file says:
    /// `detect` (from the file, then the language), `spaces` or `tabs`.
    #[serde(default = "default_indent_style")]
    pub indent_style: String,
    /// Spaces per level when indenting with spaces.
    #[serde(default = "default_indent_size")]
    pub indent_size: u32,
    /// How wide a tab is drawn.
    #[serde(default = "default_indent_size")]
    pub tab_width: u32,
    /// The size of the code font, in pixels, in every view that shows code:
    /// the editor, the diff, the search preview, the conflict resolver. ⌘+
    /// and ⌘− over code change it. Kept between `CODE_FONT_MIN` and
    /// `CODE_FONT_MAX` on the way in, so a hand-edited file cannot make code
    /// unreadable.
    #[serde(default = "default_code_font", deserialize_with = "code_font_in_range")]
    pub editor_font_size: u32,
    /// The face code is set in: `jetbrains-mono` (bundled, the default),
    /// `fira-code` (bundled), `system` (the platform's monospace), or the name
    /// of a font installed on the machine. Trimmed and cut to 64 characters on
    /// the way in; an empty one is the default.
    #[serde(default = "default_code_face", deserialize_with = "code_face_trimmed")]
    pub code_font: String,
    /// Ligatures in code, for the faces that have them. Off by default, as in
    /// the JetBrains IDEs.
    #[serde(default)]
    pub code_ligatures: bool,
    /// Dots for spaces and arrows for tabs in the editor. Whitespace at the end
    /// of a line is marked either way.
    #[serde(default)]
    pub show_whitespace: bool,
    /// Check the signature on every commit the graph draws. Off by default:
    /// it is a `git log` that runs gpg or ssh-keygen once per commit, and on a
    /// large page that is the slowest thing on the screen.
    #[serde(default)]
    pub verify_signatures: bool,
    /// Clicking a worktree in the sidebar turns the current tab into it,
    /// instead of opening it as a tab of its own.
    #[serde(default)]
    pub worktree_replaces_tab: bool,
    /// Branches or Files in the sidebar is one choice for every project. Off,
    /// each project keeps its own.
    #[serde(default = "yes")]
    pub shared_sidebar_tab: bool,
    /// How big the window was when it was last closed.
    #[serde(default)]
    pub window: Option<WindowSize>,
    /// After a fetch, fast-forward the local trunk to its upstream when no
    /// worktree has it checked out. Fast-forward only, so it can lose nothing.
    #[serde(default = "yes")]
    pub keep_trunk_current: bool,
    /// How "Update from main" joins the trunk into a branch: `auto` rebases a
    /// branch nobody else has and merges into one already pushed, `rebase` and
    /// `merge` always do the one thing.
    #[serde(default = "default_update_from_trunk")]
    pub update_from_trunk: String,
    /// Ask before a plain push straight to the trunk.
    #[serde(default)]
    pub warn_push_to_trunk: bool,
    /// After a fetch on the timer, say when the branch you are on, or the
    /// trunk, has new commits on the remote.
    #[serde(default = "yes")]
    pub announce_remote_moves: bool,
    /// After a fetch, list the local branches that look merged or whose
    /// upstream was deleted. Nothing is deleted without a click.
    #[serde(default = "yes")]
    pub suggest_tidy: bool,
    /// What the commit box does on its own.
    #[serde(default)]
    pub commit: CommitFlow,
    /// Keys the user moved, by shortcut id. Anything not in here keeps the
    /// key it ships with.
    #[serde(default)]
    pub shortcuts: std::collections::BTreeMap<String, String>,
    /// Repositories where the app asks git to remember conflict resolutions
    /// (`rerere`). Off unless turned on: once git has an `rr-cache` it turns
    /// rerere on by itself, so a terminal `git merge` in that repository
    /// starts filling files in from old answers too — not something to start
    /// on anybody's behalf. An older config listed the repositories turned
    /// *off* under `rerere_off`; that list is no longer read.
    #[serde(default)]
    pub rerere_on: Vec<String>,
    /// Move stacked branches along with a rebase (`--update-refs`, git 2.38
    /// and later). An older git simply rebases without it. Off unless turned
    /// on: it moved backup branches and local copies of colleagues' branches
    /// that happened to sit on the commits being replayed.
    #[serde(default)]
    pub update_refs: bool,
    /// After a review merged from here: switch off the merged branch to the
    /// trunk and fast-forward it, when the working tree is clean. Deleting the
    /// branch is always offered, never done.
    #[serde(default = "yes")]
    pub post_merge_switch: bool,
    /// What opening a repository whose remote belongs to another profile does:
    /// `switch` to that profile for the repository, `ask`, or `off`.
    #[serde(default = "default_profile_match")]
    pub profile_match: String,
    /// Watch the checks and reviews on your pull requests and say so when they
    /// change, with a notification from the system.
    #[serde(default = "yes")]
    pub check_notifications: bool,
    /// After the first push of a branch, offer to open a pull request for it.
    #[serde(default = "yes")]
    pub offer_review_after_push: bool,
    /// The native window's theme: `system` (follows the OS), `dark` or
    /// `light`. Added with the GPUI window; the web window kept its theme in
    /// the browser's storage and ignores this.
    #[serde(default = "default_ui_theme")]
    pub ui_theme: String,
    /// The native window's zoom, 1.0 is 14px text. Kept between 0.7 and 1.6
    /// when read.
    #[serde(default = "default_ui_zoom")]
    pub ui_zoom: f32,
}

fn default_ui_theme() -> String {
    "system".to_string()
}

fn default_ui_zoom() -> f32 {
    1.0
}

fn default_update_from_trunk() -> String {
    "auto".to_string()
}

/// The commit box's own habits, each one a switch.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CommitFlow {
    /// Start an empty message with the ticket the branch is named after:
    /// `ABC-123: ` on `feature/ABC-123-thing`.
    #[serde(default = "yes")]
    pub ticket_prefix: bool,
    /// Look over the staged diff for conflict markers, keys and files like
    /// `.env` before committing, and say so. It warns; it never refuses.
    #[serde(default = "yes")]
    pub guard: bool,
    /// Also point out `console.log`, `dbg!` and the like. Off by default:
    /// in plenty of codebases those are meant to be there.
    #[serde(default)]
    pub guard_debug: bool,
}

impl Default for CommitFlow {
    fn default() -> Self {
        CommitFlow {
            ticket_prefix: true,
            guard: true,
            guard_debug: false,
        }
    }
}

/// The size the window is reopened at.
///
/// Kept in the config rather than left to the platform, because the platform
/// only remembers it on one of the three this app runs on. Read back through
/// [`WindowSize::sane`], which is what stands between a stored number and a
/// window nobody can get hold of.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct WindowSize {
    pub width: f64,
    pub height: f64,
    /// Full screen is a state rather than a size: restoring the size a window
    /// had while maximised would give a window exactly covering the screen but
    /// not maximised, which is not the same thing to drag or to unmaximise.
    #[serde(default)]
    pub maximized: bool,
}

impl WindowSize {
    /// The floor. Below this there is not enough window to find the corner of.
    pub const MIN: f64 = 700.0;
    /// The ceiling, when nothing is known about the screen: past this it is a
    /// number that came from somewhere other than a person resizing a window.
    pub const MAX: f64 = 8000.0;

    /// The stored size, made safe to open a window at.
    ///
    /// `screen` is what the display can actually show, when that is known: a
    /// window saved on a 5K monitor and reopened on a laptop is the commonest
    /// way to end up with a title bar somewhere off the top right of the world.
    /// Anything that is not a number at all — a hand-edited config, a crash
    /// mid-write — is refused outright rather than clamped, since there is no
    /// telling what it was meant to be.
    pub fn sane(&self, screen: Option<(f64, f64)>) -> Option<WindowSize> {
        if !self.width.is_finite() || !self.height.is_finite() {
            return None;
        }
        let (max_w, max_h) = screen
            .map(|(w, h)| (w.min(Self::MAX), h.min(Self::MAX)))
            .unwrap_or((Self::MAX, Self::MAX));
        Some(WindowSize {
            width: self.width.clamp(Self::MIN, max_w.max(Self::MIN)),
            height: self.height.clamp(Self::MIN, max_h.max(Self::MIN)),
            maximized: self.maximized,
        })
    }
}

/// How AI requests are answered: OpenRouter over HTTPS, or a local CLI already
/// installed and signed in on this machine.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum AiProvider {
    #[default]
    OpenRouter,
    /// The Codex and Antigravity CLIs were supported once; a config that still
    /// names one of them answers with Claude.
    #[serde(alias = "codex", alias = "antigravity")]
    Claude,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Ai {
    /// Which backend answers AI requests.
    #[serde(default)]
    pub provider: AiProvider,
    /// An OpenRouter model id, e.g. `anthropic/claude-sonnet-4.5`.
    #[serde(default)]
    pub model: Option<String>,
    /// Model passed to `claude --model`. Defaults to `haiku`.
    #[serde(default = "default_claude_model")]
    pub claude_model: Option<String>,
    /// Thinking/effort level passed to `claude --effort`. `None` uses the CLI default.
    #[serde(default)]
    pub claude_effort: Option<String>,
    /// Left over from the removed Codex CLI provider. Unused, but carried
    /// through so saving the config does not drop what an older build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_effort: Option<String>,
    /// Left over from the removed Antigravity CLI provider, carried through
    /// like the Codex fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity_effort: Option<String>,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// How hard the model should think before answering, in OpenRouter's own
    /// terms: `off`, `minimal`, `low`, `medium` or `high`. A model that cannot
    /// reason ignores it.
    #[serde(default = "default_reasoning")]
    pub reasoning: String,
    /// `conventional` or `plain`. Only read now to migrate a config written
    /// before the instructions became a box the user types in; see
    /// [`settle_ai`].
    #[serde(default = "default_commit_style")]
    pub commit_style: String,
    /// What the model is told before it is shown a diff. `None` means the
    /// built-in default, which is what a fresh config carries.
    #[serde(default)]
    pub commit_prompt: Option<String>,
    /// The same for the title and description of a pull or merge request.
    #[serde(default)]
    pub review_prompt: Option<String>,
}

impl Ai {
    /// The model name in force for the active provider, or `None` when the
    /// provider either has none chosen (OpenRouter) or uses its CLI default.
    pub fn active_model(&self) -> Option<String> {
        let non_empty = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        match self.provider {
            AiProvider::OpenRouter => non_empty(&self.model),
            AiProvider::Claude => non_empty(&self.claude_model).or_else(default_claude_model),
        }
    }

    /// The thinking/effort level in force for the active CLI provider.
    pub fn active_effort(&self) -> Option<String> {
        let non_empty = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        match self.provider {
            AiProvider::OpenRouter => None,
            AiProvider::Claude => non_empty(&self.claude_effort),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Config {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub active_profile: Option<String>,
    #[serde(default)]
    pub global: Global,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    /// Repositories that answer to a profile other than the active one, by
    /// path: a GitLab project opened while a GitHub profile is active talks to
    /// GitLab with the profile that fits it.
    #[serde(default)]
    pub repo_profiles: HashMap<String, String>,
}

fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}
fn default_indent_style() -> String {
    "detect".into()
}
fn default_indent_size() -> u32 {
    4
}

/// The smallest and largest code font, in pixels.
pub const CODE_FONT_MIN: u32 = 9;
pub const CODE_FONT_MAX: u32 = 28;

fn default_code_font() -> u32 {
    13
}

fn code_font_in_range<'de, D: serde::Deserializer<'de>>(from: D) -> Result<u32, D::Error> {
    let size = <u32 as Deserialize>::deserialize(from)?;
    Ok(size.clamp(CODE_FONT_MIN, CODE_FONT_MAX))
}

fn default_code_face() -> String {
    "jetbrains-mono".into()
}

/// The longest font name kept. Nothing real is longer, and the window puts
/// the name into a style.
const CODE_FACE_MAX: usize = 64;

fn code_face_trimmed<'de, D: serde::Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    let face = <String as Deserialize>::deserialize(from)?;
    let face: String = face.trim().chars().take(CODE_FACE_MAX).collect();
    Ok(if face.is_empty() {
        default_code_face()
    } else {
        face
    })
}
fn default_page_size() -> usize {
    500
}
/// Room for the answer, thinking included: OpenRouter counts reasoning
/// tokens against this cap, so a model that thinks first needs it above what
/// the answer alone would take. Shown in Settings › AI.
fn default_max_tokens() -> u32 {
    3000
}
/// What the cap was before it was a setting. A config still carrying it never
/// chose it, so it moves up with the default.
const OLD_MAX_TOKENS: u32 = 1500;
/// Off by default: a commit message does not need a reasoning budget, and
/// thinking tokens are billed.
fn default_reasoning() -> String {
    "off".to_string()
}
fn default_commit_style() -> String {
    "plain".to_string()
}
fn default_fetch_minutes() -> u32 {
    10
}
/// Ask by default: the app is for people learning git, and quietly rebasing a
/// branch they did not know had diverged teaches nothing.
fn default_diverged_checkout() -> String {
    "ask".to_string()
}
/// Ask: a repository quietly answering to another account is exactly the
/// surprise profiles exist to prevent.
fn default_profile_match() -> String {
    "ask".to_string()
}

/// Fast and cheap enough for commit messages and small conflict merges.
fn default_claude_model() -> Option<String> {
    Some("haiku".to_string())
}

impl Default for Ai {
    fn default() -> Self {
        Ai {
            provider: AiProvider::OpenRouter,
            model: None,
            claude_model: default_claude_model(),
            claude_effort: None,
            codex_model: None,
            codex_effort: None,
            antigravity_model: None,
            antigravity_effort: None,
            max_tokens: default_max_tokens(),
            reasoning: default_reasoning(),
            commit_style: default_commit_style(),
            commit_prompt: None,
            review_prompt: None,
        }
    }
}

impl Default for Global {
    fn default() -> Self {
        Global {
            ai: Ai::default(),
            graph_page_size: default_page_size(),
            auto_fetch_on_open: true,
            auto_fetch_minutes: default_fetch_minutes(),
            auto_stash: true,
            diverged_checkout: default_diverged_checkout(),
            show_avatars: true,
            check_updates: true,
            usage_counts: true,
            autocomplete: true,
            autocomplete_typing: true,
            frameworks: true,
            magequery_path: None,
            file_icons: true,
            indent_style: default_indent_style(),
            indent_size: default_indent_size(),
            tab_width: default_indent_size(),
            editor_font_size: default_code_font(),
            code_font: default_code_face(),
            code_ligatures: false,
            show_whitespace: false,
            verify_signatures: false,
            worktree_replaces_tab: false,
            shared_sidebar_tab: true,
            window: None,
            keep_trunk_current: true,
            update_from_trunk: default_update_from_trunk(),
            warn_push_to_trunk: false,
            announce_remote_moves: true,
            suggest_tidy: true,
            commit: CommitFlow::default(),
            shortcuts: std::collections::BTreeMap::new(),
            rerere_on: Vec::new(),
            update_refs: false,
            post_merge_switch: true,
            profile_match: default_profile_match(),
            check_notifications: true,
            offer_review_after_push: true,
            ui_theme: default_ui_theme(),
            ui_zoom: default_ui_zoom(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        // A brand new install still needs somewhere to put open projects.
        let profile = Profile::new("Personal", ForgeKind::None);
        Config {
            version: 1,
            active_profile: Some(profile.id.clone()),
            global: Global::default(),
            profiles: vec![profile],
            repo_profiles: HashMap::new(),
        }
    }
}

impl Config {
    pub fn active(&self) -> Option<&Profile> {
        let id = self.active_profile.as_ref()?;
        self.profiles.iter().find(|p| &p.id == id)
    }

    /// The profile a repository answers to: the one it was given, while that
    /// profile still exists, and the active one otherwise.
    pub fn profile_for(&self, path: &str) -> Option<&Profile> {
        self.repo_profiles
            .get(path)
            .and_then(|id| self.profiles.iter().find(|p| &p.id == id))
            .or_else(|| self.active())
    }

    pub fn active_mut(&mut self) -> Option<&mut Profile> {
        let id = self.active_profile.clone()?;
        self.profiles.iter_mut().find(|p| p.id == id)
    }
}

pub fn file_path(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

/// The app's config directory is named after its bundle identifier, so renaming
/// the app from `gitui` to `gitnoob` moved it and left the old profiles behind.
/// On a first run under the new name, bring the old file across.
///
/// Copies rather than moves: if this turns out to be the wrong call, the
/// original is still where it was. Tokens cannot come along — they live in the
/// OS keychain under the old service name and have to be entered again.
fn adopt_previous_name(dir: &Path) {
    let Some(parent) = dir.parent() else { return };
    let previous = parent.join("dev.gitui.app").join("config.json");
    if !previous.is_file() {
        return;
    }
    if fs::create_dir_all(dir).is_ok() {
        let _ = fs::copy(&previous, file_path(dir));
    }
}

/// Reads the config, falling back to defaults for a missing or unreadable file.
///
/// A corrupt file is moved aside rather than overwritten, so a hand-edit that
/// went wrong is still recoverable.
pub fn load(dir: &Path) -> Config {
    let path = file_path(dir);
    if !path.exists() {
        adopt_previous_name(dir);
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return Config::default();
    };
    match serde_json::from_str::<Config>(&text) {
        Ok(mut config) => {
            tidy_projects(&mut config);
            settle_ai(&mut config);
            config
        }
        Err(_) => {
            let _ = fs::rename(&path, path.with_extension("json.broken"));
            Config::default()
        }
    }
}

/// Puts a repository at the top of a profile's recents, one entry per path.
/// Puts a project in the tab strip.
///
/// With `replace`, the tab open on that path becomes this project, in the same
/// place, and any other tab already showing it goes so it is not there twice.
/// Without it, or when there is no such tab, a project that has no tab yet gets
/// one at the end.
pub fn place_tab(profile: &mut Profile, path: &str, name: &str, replace: Option<&str>) {
    let project = Project {
        path: path.to_string(),
        name: name.to_string(),
    };
    if let Some(at) = replace
        .filter(|old| *old != path)
        .and_then(|old| profile.projects.iter().position(|p| p.path == old))
    {
        profile.projects[at] = project;
        let mut seen = false;
        profile.projects.retain(|p| {
            if p.path != path {
                return true;
            }
            let keep = !seen;
            seen = true;
            keep
        });
        return;
    }
    if !profile.projects.iter().any(|p| p.path == path) {
        profile.projects.push(project);
    }
}

pub fn remember_recent(profile: &mut Profile, path: &str, name: &str) {
    profile.recents.retain(|one| one.path != path);
    profile.recents.insert(
        0,
        Project {
            path: path.to_string(),
            name: name.to_string(),
        },
    );
    profile.recents.truncate(RECENTS_KEPT);
}

/// Carries an older config's commit-message choice into the box that replaced
/// it.
///
/// The style used to be one of two fixed sets of instructions picked from a
/// dropdown; it is now text the user can write. Somebody who had chosen
/// Conventional Commits gets those instructions put in the box, rather than
/// silently getting the other ones. Nothing is written back to disk here — the
/// box is filled the next time the settings are saved.
fn settle_ai(config: &mut Config) {
    // The cap was written to disk on every save while nothing showed it, so a
    // config that says the old number never chose it.
    if config.global.ai.max_tokens == OLD_MAX_TOKENS {
        config.global.ai.max_tokens = default_max_tokens();
    }
    if config.global.ai.commit_prompt.is_some() {
        return;
    }
    if config.global.ai.commit_style == "conventional" {
        config.global.ai.commit_prompt = Some(crate::ai::CONVENTIONAL_COMMIT_PROMPT.to_string());
    }
}

/// Settles a project list written by an earlier run, or by hand.
///
/// A work tree used to be recorded exactly as libgit2 handed it over, which is
/// with a separator on the end, while a path typed or restored from elsewhere
/// has none. The two were compared as strings, so one repository could be
/// listed twice and open as two identical tabs. Both spellings collapse to one
/// here, and the first entry keeps its place — the tab strip's order is the
/// user's, not the file's.
fn tidy_projects(config: &mut Config) {
    for profile in &mut config.profiles {
        let mut seen: Vec<String> = Vec::new();
        profile.projects.retain_mut(|project| {
            project.path = trim_separator(&project.path);
            if seen.contains(&project.path) {
                false
            } else {
                seen.push(project.path.clone());
                true
            }
        });
        if let Some(active) = profile.active_project.as_mut() {
            *active = trim_separator(active);
        }
        // An active project that is no longer in the list cannot be restored.
        if let Some(active) = profile.active_project.clone() {
            if !seen.contains(&active) {
                profile.active_project = None;
            }
        }

        let mut seen_recent: Vec<String> = Vec::new();
        profile.recents.retain_mut(|project| {
            project.path = trim_separator(&project.path);
            if seen_recent.contains(&project.path) {
                false
            } else {
                seen_recent.push(project.path.clone());
                true
            }
        });
        profile.recents.truncate(RECENTS_KEPT);
    }
}

/// The same path, without the separator some spellings of it end on.
fn trim_separator(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed.ends_with(':') {
        path.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn save(dir: &Path, config: &Config) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {}", dir.display(), e))?;
    let text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    let path = file_path(dir);
    // Write beside the target and rename, so an interrupted save cannot leave a
    // half-written config behind.
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, text).map_err(|e| format!("Could not write {}: {}", temp.display(), e))?;
    fs::rename(&temp, &path).map_err(|e| e.to_string())
}

/// A short unique id; enough for a local config file.
///
/// The clock alone is not enough. Two profiles made in the same tick of it —
/// the first run, which writes a default profile and can have another added
/// straight after — came out carrying the same id, and the one the config
/// points at is then whichever the search reaches first. The counter is what
/// makes them differ; the clock is what keeps them ordered and unlike the ids
/// from any earlier run.
pub fn new_id() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let count = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}{count:x}")
}

// --- secrets ---------------------------------------------------------------

const SERVICE: &str = "dev.gitnoob.app";

/// The config directory, for the development token file. Set once at startup.
static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Tells the secret store where the config lives.
pub fn use_dir(dir: &Path) {
    *DIR.lock().unwrap() = Some(dir.to_path_buf());
}

/// Secrets read since the app started, including the ones that were not there.
///
/// The keychain asks the user to authorise a read whenever it does not
/// recognise the program doing it, and one refresh reads the same token four
/// times over — the forge status, the account, the review list and the AI
/// settings all want it. That is four dialogs for one branch switch, which is
/// the difference between an app you can use and one you cannot. Reading each
/// key once a run makes it at most one.
static CACHED: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);

fn cached(key: &str) -> Option<Option<String>> {
    CACHED
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|seen| seen.get(key).cloned())
}

/// Records what the keychain said, so it is not asked again this run. Also the
/// write-through for [`secret_set`]: a token replaced in settings has to be the
/// one every later read sees.
fn cache(key: &str, value: Option<String>) {
    CACHED
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(key.to_string(), value);
}

/// Stores a secret. An empty value deletes it.
pub fn secret_set(key: &str, value: &str) -> Result<(), String> {
    let value = (!value.is_empty()).then(|| value.to_string());
    store_set(key, value.as_deref())?;
    cache(key, value);
    Ok(())
}

pub fn secret_get(key: &str) -> Option<String> {
    if let Some(known) = cached(key) {
        return known;
    }
    // Only an answer is remembered. A keychain that was locked, or a prompt
    // dismissed by reflex, said nothing about the token, and remembering that
    // as "no token" reported a stored one as missing until the next restart.
    let found = store_get(key)?.filter(|value| !value.is_empty());
    cache(key, found.clone());
    found
}

/// Whether a secret is stored under `key`, without handing it out: `Some(true)` stored,
/// `Some(false)` the keychain answered that nothing is, `None` the keychain would not answer
/// (locked, or its prompt was refused: an item an older build made asks again for this one).
pub fn secret_readable(key: &str) -> Option<bool> {
    if let Some(known) = cached(key) {
        return Some(known.is_some_and(|v| !v.is_empty()));
    }
    store_get(key).map(|found| found.is_some_and(|v| !v.is_empty()))
}

/// What a save says when the keychain would not open. On Linux that is
/// usually no Secret Service running at all, which the user can fix.
#[cfg_attr(debug_assertions, allow(dead_code))]
const KEYCHAIN_CLOSED: &str = if cfg!(target_os = "linux") {
    "The keychain would not open. gitnoob keeps tokens in the Secret Service: install and \
     unlock a keyring such as GNOME Keyring or KWallet, then try again."
} else {
    "The keychain would not open. Unlock it, or allow gitnoob when it asks, then try again."
};

/// Held across every read-modify-write of the stored secrets, so two saves at
/// once (a profile's token and the AI key) cannot each write a copy missing
/// the other's.
static WRITING: Mutex<()> = Mutex::new(());

/// The one keychain item every secret lives in, as a JSON object.
///
/// macOS ties an item's permission to the code signature of the program that
/// made it, and the app is not signed, so each build is a program the keychain
/// has never seen and every update is a stranger asking. Nothing in the app can
/// stop that question; what it can decide is how many times it gets asked. One
/// item for all the tokens is one dialog per update instead of one per token,
/// which was three for a single profile with an AI key.
const ALL: &str = "secrets";

/// Whether the keychain may be asked at all.
///
/// Reading a secret on an unsigned build makes macOS put a password dialog on
/// screen. That is the right thing when somebody is using the app and the wrong
/// thing everywhere else: a test suite that stops to ask for a password is a
/// test suite nobody can run, and it asks once per test that touches a token.
/// Off by default under `cargo test`, and the end-to-end tests — which build
/// the library without `cfg(test)` — turn it off themselves.
static ASK_KEYCHAIN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(!cfg!(test));

/// Stops this process ever asking the keychain for anything. For tests.
pub fn silence_keychain() {
    ASK_KEYCHAIN.store(false, std::sync::atomic::Ordering::Relaxed);
}

fn may_ask() -> bool {
    ASK_KEYCHAIN.load(std::sync::atomic::Ordering::Relaxed)
}

fn entry(account: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, account).map_err(|e| e.to_string())
}

/// The item as it was last read or written, so the keychain is asked once a run.
static BLOB: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Reads the one item. `None` means the keychain would not answer.
///
/// A refusal is not remembered as an empty item: the next write would then save
/// a map missing every token it could not see, and deleting the item is what
/// that would come to.
fn blob() -> Option<HashMap<String, String>> {
    if !may_ask() {
        return Some(HashMap::new());
    }
    let mut held = BLOB.lock().unwrap();
    if let Some(known) = held.as_ref() {
        return Some(known.clone());
    }
    let all = match entry(ALL).map(|entry| entry.get_password()) {
        Ok(Ok(text)) => serde_json::from_str(&text).unwrap_or_default(),
        // No item yet, which is an answer: there are no secrets.
        Ok(Err(keyring::Error::NoEntry)) => HashMap::new(),
        _ => return None,
    };
    *held = Some(all.clone());
    Some(all)
}

/// Writes the one item, or removes it once nothing is left to keep.
#[cfg(not(debug_assertions))]
fn blob_set(all: HashMap<String, String>) -> Result<(), String> {
    let entry = entry(ALL)?;
    if all.is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(e) => return Err(e.to_string()),
        }
    } else {
        let text = serde_json::to_string(&all).map_err(|e| e.to_string())?;
        entry.set_password(&text).map_err(|e| e.to_string())?;
    }
    *BLOB.lock().unwrap() = Some(all);
    Ok(())
}

#[cfg(not(debug_assertions))]
fn store_set(key: &str, value: Option<&str>) -> Result<(), String> {
    let _writing = WRITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut all = blob().ok_or(KEYCHAIN_CLOSED)?;
    match value {
        Some(value) => all.insert(key.to_string(), value.to_string()),
        None => all.remove(key),
    };
    blob_set(all)
}

/// `None` when the keychain would not answer, `Some(None)` when it answered
/// that there is nothing under `key`.
#[cfg(not(debug_assertions))]
fn store_get(key: &str) -> Option<Option<String>> {
    if let Some(found) = blob()?.get(key) {
        return Some(Some(found.clone()));
    }
    // Every secret used to have an item of its own. One that is still there is
    // moved across the first time it is asked for, so an install that predates
    // the single item keeps its tokens; the old item goes only once the new one
    // holds the value.
    let Ok(old) = entry(key) else {
        return Some(None);
    };
    match old.get_password() {
        Ok(found) => {
            if store_set(key, Some(&found)).is_ok() {
                let _ = old.delete_credential();
            }
            Some(Some(found))
        }
        Err(keyring::Error::NoEntry) => Some(None),
        Err(_) => None,
    }
}

/// Where a development build keeps its tokens.
///
/// macOS ties a keychain item's permission to the exact binary that made it, so
/// every rebuild is a stranger asking for a password — and a rebuild happens
/// dozens of times a day. That question is worth asking of the app someone
/// installed, not of the one being written, so a debug build keeps its tokens
/// in a file beside the config, readable by its owner and nobody else. The
/// keychain code above is what a release build compiles.
#[cfg(debug_assertions)]
fn dev_file() -> Option<PathBuf> {
    Some(DIR.lock().unwrap().clone()?.join("secrets.dev.json"))
}

#[cfg(debug_assertions)]
fn dev_all() -> HashMap<String, String> {
    dev_file()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// What the installed app left in the keychain for a key: `None` when the
/// keychain would not answer, `Some(None)` when it answered that there is
/// nothing. Looks in the one item first, then under the key's own old name.
#[cfg(debug_assertions)]
fn keychain_get(key: &str) -> Option<Option<String>> {
    if !may_ask() {
        // Answered, and the answer is that there is nothing. `None` would mean
        // "the keychain would not say", which sends the caller back to ask
        // again on the next read.
        return Some(None);
    }
    if let Some(found) = blob()?.get(key) {
        return Some(Some(found.clone()));
    }
    match entry(key).ok()?.get_password() {
        Ok(found) => Some(Some(found)),
        Err(keyring::Error::NoEntry) => Some(None),
        Err(_) => None,
    }
}

/// Reads the development file, falling back to the keychain the first time.
///
/// A build that has never been asked for a key takes whatever the installed app
/// left there, so switching to the file store does not sign the user out of
/// profiles they set up. That costs one authorisation dialog per key, once. A
/// key that turns out not to be in the keychain either is written down as
/// empty, which counts as an answer: the question is not asked twice.
#[cfg(debug_assertions)]
fn store_get(key: &str) -> Option<Option<String>> {
    if let Some(known) = dev_all().get(key) {
        return Some(Some(known.clone()));
    }
    let adopted = match keychain_get(key) {
        Some(Some(found)) => found,
        // The keychain has nothing under that name, which is an answer.
        Some(None) => String::new(),
        // Refused, or no keychain at all. Write nothing down: the user may have
        // dismissed the dialog by reflex, and a token they own should not be
        // out of reach for the rest of the build's life because of it.
        None => return None,
    };
    let _ = store_set(key, Some(&adopted));
    Some(Some(adopted))
}

#[cfg(debug_assertions)]
fn store_set(key: &str, value: Option<&str>) -> Result<(), String> {
    let _writing = WRITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(path) = dev_file() else {
        return Err("No config directory to keep tokens in".to_string());
    };
    let mut all = dev_all();
    match value {
        Some(value) => all.insert(key.to_string(), value.to_string()),
        None => all.remove(key),
    };
    let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    fs::write(&path, text).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Keychain key for a profile's forge token.
/// A forge host as the API calls need it: `gitlab.example.com`, or with a
/// port. Typed as a web address (`https://gitlab.example.com/`), every call
/// went to `https://https://…` and failed with an error that never named it.
pub fn bare_host(typed: &str) -> String {
    let host = typed.trim();
    let lower = host.to_ascii_lowercase();
    let host = if lower.starts_with("https://") {
        &host[8..]
    } else if lower.starts_with("http://") {
        &host[7..]
    } else {
        host
    };
    host.trim_end_matches('/').to_string()
}

pub fn forge_key(profile_id: &str) -> String {
    format!("forge:{profile_id}")
}

pub const OPENROUTER_KEY: &str = "openrouter";

#[cfg(test)]
mod tests {
    fn tabs(profile: &super::Profile) -> Vec<&str> {
        profile.projects.iter().map(|p| p.path.as_str()).collect()
    }

    #[test]
    fn a_new_project_gets_a_tab_at_the_end() {
        let mut profile = super::Profile::new("Personal", super::ForgeKind::None);
        super::place_tab(&mut profile, "/a", "a", None);
        super::place_tab(&mut profile, "/b", "b", None);
        super::place_tab(&mut profile, "/a", "a", None);
        assert_eq!(tabs(&profile), vec!["/a", "/b"]);
    }

    #[test]
    fn replacing_a_tab_keeps_its_place() {
        let mut profile = super::Profile::new("Personal", super::ForgeKind::None);
        for path in ["/a", "/b", "/c"] {
            super::place_tab(&mut profile, path, "x", None);
        }
        super::place_tab(&mut profile, "/b-tree", "b-tree", Some("/b"));
        assert_eq!(tabs(&profile), vec!["/a", "/b-tree", "/c"]);
    }

    #[test]
    fn replacing_with_a_project_that_has_a_tab_leaves_one_of_it() {
        let mut profile = super::Profile::new("Personal", super::ForgeKind::None);
        for path in ["/a", "/b", "/c"] {
            super::place_tab(&mut profile, path, "x", None);
        }
        super::place_tab(&mut profile, "/c", "c", Some("/a"));
        assert_eq!(tabs(&profile), vec!["/c", "/b"]);
    }

    #[test]
    fn replacing_a_tab_that_is_not_there_adds_one() {
        let mut profile = super::Profile::new("Personal", super::ForgeKind::None);
        super::place_tab(&mut profile, "/a", "a", None);
        super::place_tab(&mut profile, "/b", "b", Some("/gone"));
        super::place_tab(&mut profile, "/a", "a", Some("/a"));
        assert_eq!(tabs(&profile), vec!["/a", "/b"]);
    }

    #[test]
    fn recents_keep_one_entry_per_repository_newest_first() {
        let mut profile = super::Profile::new("Personal", super::ForgeKind::None);
        super::remember_recent(&mut profile, "/a", "a");
        super::remember_recent(&mut profile, "/b", "b");
        super::remember_recent(&mut profile, "/a", "a");

        let paths: Vec<&str> = profile.recents.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(paths, vec!["/a", "/b"]);
    }

    #[test]
    fn recents_stop_growing_at_the_cap() {
        let mut profile = super::Profile::new("Personal", super::ForgeKind::None);
        for n in 0..super::RECENTS_KEPT + 10 {
            super::remember_recent(&mut profile, &format!("/r{n}"), "r");
        }
        assert_eq!(profile.recents.len(), super::RECENTS_KEPT);
        // The newest is the one just added, not the first one ever opened.
        assert_eq!(
            profile.recents[0].path,
            format!("/r{}", super::RECENTS_KEPT + 9)
        );
    }

    use super::{Config, ForgeKind, Profile, Project};

    /// One repository, spelled two ways, is one tab.
    #[test]
    fn a_project_listed_with_and_without_its_trailing_slash_is_one_project() {
        let mut config = Config {
            profiles: vec![Profile {
                projects: vec![
                    Project {
                        path: "C:/repos/thing".to_string(),
                        name: "thing".to_string(),
                    },
                    Project {
                        path: "C:/repos/thing/".to_string(),
                        name: "thing".to_string(),
                    },
                    Project {
                        path: "C:/repos/other".to_string(),
                        name: "other".to_string(),
                    },
                ],
                active_project: Some("C:/repos/thing/".to_string()),
                ..Profile::new("Personal", ForgeKind::None)
            }],
            ..Config::default()
        };

        super::tidy_projects(&mut config);

        let profile = &config.profiles[0];
        assert_eq!(
            profile
                .projects
                .iter()
                .map(|p| p.path.as_str())
                .collect::<Vec<_>>(),
            vec!["C:/repos/thing", "C:/repos/other"]
        );
        // The one that was open is still the one that is open.
        assert_eq!(profile.active_project.as_deref(), Some("C:/repos/thing"));
    }

    /// A root is all separator, and trimming it away leaves nothing usable.
    #[test]
    fn a_root_path_keeps_its_separator() {
        assert_eq!(super::trim_separator("C:/"), "C:/");
        assert_eq!(super::trim_separator("/"), "/");
        assert_eq!(
            super::trim_separator("/home/robin/repo/"),
            "/home/robin/repo"
        );
    }

    /// An active project that de-duplication removed cannot be restored.
    #[test]
    fn an_active_project_that_is_not_listed_is_forgotten() {
        let mut config = Config {
            profiles: vec![Profile {
                projects: vec![Project {
                    path: "/repos/kept".to_string(),
                    name: "kept".to_string(),
                }],
                active_project: Some("/repos/gone".to_string()),
                ..Profile::new("Personal", ForgeKind::None)
            }],
            ..Config::default()
        };
        super::tidy_projects(&mut config);
        assert_eq!(config.profiles[0].active_project, None);
    }

    #[test]
    fn the_code_font_size_defaults_and_stays_in_range() {
        let global: Global = serde_json::from_str("{}").unwrap();
        assert_eq!(global.editor_font_size, 13);
        let big: Global = serde_json::from_str(r#"{"editor_font_size": 400}"#).unwrap();
        assert_eq!(big.editor_font_size, CODE_FONT_MAX);
        let small: Global = serde_json::from_str(r#"{"editor_font_size": 2}"#).unwrap();
        assert_eq!(small.editor_font_size, CODE_FONT_MIN);
        let set: Global = serde_json::from_str(r#"{"editor_font_size": 15}"#).unwrap();
        assert_eq!(set.editor_font_size, 15);
        // Written back as it was read.
        let text = serde_json::to_string(&set).unwrap();
        assert!(text.contains(r#""editor_font_size":15"#));
    }

    #[test]
    fn the_code_face_and_its_switches_default_and_are_kept_tidy() {
        let global: Global = serde_json::from_str("{}").unwrap();
        assert_eq!(global.code_font, "jetbrains-mono");
        assert!(!global.code_ligatures);
        assert!(!global.show_whitespace);
        let blank: Global = serde_json::from_str(r#"{"code_font": "   "}"#).unwrap();
        assert_eq!(blank.code_font, "jetbrains-mono");
        let named: Global = serde_json::from_str(
            r#"{"code_font": "  Iosevka Term  ", "code_ligatures": true, "show_whitespace": true}"#,
        )
        .unwrap();
        assert_eq!(named.code_font, "Iosevka Term");
        assert!(named.code_ligatures);
        assert!(named.show_whitespace);
        let long: Global =
            serde_json::from_str(&format!(r#"{{"code_font": "{}"}}"#, "x".repeat(300))).unwrap();
        assert_eq!(long.code_font.chars().count(), CODE_FACE_MAX);
        // Written back as it was read.
        let text = serde_json::to_string(&named).unwrap();
        assert!(text.contains(r#""code_font":"Iosevka Term""#));
        assert!(text.contains(r#""code_ligatures":true"#));
    }

    #[test]
    fn a_saved_window_size_is_clamped_to_something_reachable() {
        let tiny = WindowSize {
            width: 40.0,
            height: 12.0,
            maximized: false,
        };
        let fitted = tiny.sane(None).expect("a size");
        assert_eq!(fitted.width, WindowSize::MIN);
        assert_eq!(fitted.height, WindowSize::MIN);

        // A window bigger than the screen it is opening on is a title bar out
        // of reach, which is the way this goes wrong that nobody can undo.
        let huge = WindowSize {
            width: 5000.0,
            height: 3000.0,
            maximized: false,
        };
        let fitted = huge.sane(Some((1440.0, 900.0))).expect("a size");
        assert_eq!(fitted.width, 1440.0);
        assert_eq!(fitted.height, 900.0);

        // With no screen to measure against, only the absurd is refused.
        let vast = WindowSize {
            width: 99_000.0,
            height: 99_000.0,
            maximized: false,
        };
        assert_eq!(vast.sane(None).unwrap().width, WindowSize::MAX);
    }

    #[test]
    fn a_size_that_is_not_a_number_is_refused_rather_than_repaired() {
        let broken = WindowSize {
            width: f64::NAN,
            height: 800.0,
            maximized: false,
        };
        assert!(broken.sane(None).is_none());
        let endless = WindowSize {
            width: 900.0,
            height: f64::INFINITY,
            maximized: false,
        };
        assert!(endless.sane(None).is_none());
    }

    #[test]
    fn a_size_that_was_already_sensible_is_left_alone() {
        let mine = WindowSize {
            width: 1680.0,
            height: 1040.0,
            maximized: false,
        };
        assert_eq!(mine.sane(Some((3840.0, 2160.0))), Some(mine));
    }
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// A config directory of its own, removed when the test ends. Nothing here
    /// may touch the real one: it holds the user's whole setup.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "gitnoob-config-{tag}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Dir(root)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_first_run_gets_a_profile_that_is_already_active() {
        let dir = Dir::new("first-run");
        let config = load(dir.path());
        assert_eq!(config.profiles.len(), 1);
        assert!(
            config.active().is_some(),
            "a config whose active id names nothing has no profile to open projects under"
        );
    }

    #[test]
    fn what_was_saved_is_what_comes_back() {
        let dir = Dir::new("round-trip");
        let mut config = Config::default();
        let profile = config.profiles.first_mut().unwrap();
        profile.name = "Work".into();
        profile.forge = ForgeKind::GitLab;
        profile.host = "gitlab.example.com".into();
        profile.git_email = Some("me@example.com".into());
        profile.ssh_key = Some("/home/me/.ssh/id_work".into());
        profile.projects = vec![Project {
            path: "/repos/widget".into(),
            name: "widget".into(),
        }];
        profile.active_project = Some("/repos/widget".into());
        config.global.auto_fetch_minutes = 7;
        config.global.auto_stash = false;

        save(dir.path(), &config).unwrap();
        let read = load(dir.path());

        let back = read
            .active()
            .expect("the active profile should survive a save");
        assert_eq!(back.name, "Work");
        assert_eq!(back.forge, ForgeKind::GitLab);
        assert_eq!(back.host, "gitlab.example.com");
        assert_eq!(back.ssh_key.as_deref(), Some("/home/me/.ssh/id_work"));
        assert_eq!(back.projects.len(), 1);
        assert_eq!(back.active_project.as_deref(), Some("/repos/widget"));
        assert_eq!(read.global.auto_fetch_minutes, 7);
        assert!(!read.global.auto_stash);
    }

    #[test]
    fn saving_leaves_no_half_written_file_behind() {
        let dir = Dir::new("atomic");
        save(dir.path(), &Config::default()).unwrap();
        save(dir.path(), &Config::default()).unwrap();
        assert!(file_path(dir.path()).is_file());
        assert!(
            !dir.path().join("config.json.tmp").exists(),
            "the file written beside the target should have been renamed over it"
        );
    }

    /// Overwriting a config that failed to parse would throw away every profile
    /// on the machine, which is the one thing this file must never do.
    #[test]
    fn a_config_that_will_not_parse_is_moved_aside_rather_than_lost() {
        let dir = Dir::new("corrupt");
        let broken = "{ \"profiles\": [ oh dear";
        fs::write(file_path(dir.path()), broken).unwrap();

        let config = load(dir.path());
        assert_eq!(config.profiles.len(), 1, "the app still opens on defaults");

        let kept = dir.path().join("config.json.broken");
        assert_eq!(
            fs::read_to_string(&kept).unwrap(),
            broken,
            "the original text has to be recoverable, byte for byte"
        );
        assert!(!file_path(dir.path()).exists());
    }

    /// Every field added since a config was written carries a `serde(default)`.
    /// Without one, adding a setting would make every older config unparseable
    /// and send it to `.broken` on the next launch.
    #[test]
    fn a_config_written_by_an_older_version_keeps_its_profiles() {
        let dir = Dir::new("older");
        // A profile and a global block as they were before ssh keys, avatars,
        // the fetch interval and the AI settings existed.
        fs::write(
            file_path(dir.path()),
            r#"{
              "version": 1,
              "active_profile": "abc",
              "global": { "ai": {} },
              "profiles": [{ "id": "abc", "name": "Personal" }]
            }"#,
        )
        .unwrap();

        let config = load(dir.path());
        let profile = config.active().expect("the profile should still be found");
        assert_eq!(profile.name, "Personal");
        assert_eq!(profile.forge, ForgeKind::None);
        assert!(profile.projects.is_empty());
        assert!(profile.ssh_key.is_none());
        // The fields it never had take the values a new install would get.
        assert!(config.global.show_avatars);
        assert_eq!(config.global.auto_fetch_minutes, default_fetch_minutes());
        assert_eq!(config.global.graph_page_size, default_page_size());
    }

    #[test]
    fn the_old_hidden_token_cap_moves_up_and_a_chosen_one_stays() {
        let dir = Dir::new("max-tokens");
        let read = |json: &str| {
            fs::write(file_path(dir.path()), json).unwrap();
            load(dir.path()).global.ai.max_tokens
        };
        assert_eq!(
            read(r#"{"version":1,"global":{"ai":{"max_tokens":1500}},"profiles":[]}"#),
            3000
        );
        assert_eq!(
            read(r#"{"version":1,"global":{"ai":{"max_tokens":8000}},"profiles":[]}"#),
            8000
        );
        assert_eq!(
            read(r#"{"version":1,"global":{"ai":{}},"profiles":[]}"#),
            3000
        );
    }

    #[test]
    fn a_config_that_chose_conventional_commits_keeps_those_instructions() {
        let dir = Dir::new("conventional");
        fs::write(
            file_path(dir.path()),
            r#"{"version":1,"global":{"ai":{"commit_style":"conventional"}},"profiles":[]}"#,
        )
        .unwrap();

        let config = load(dir.path());
        let prompt = config.global.ai.commit_prompt.expect("it should be filled");
        assert!(prompt.contains("Conventional Commits"), "{prompt}");
    }

    #[test]
    fn a_config_that_chose_the_plain_style_starts_from_the_default() {
        let dir = Dir::new("plain-style");
        fs::write(
            file_path(dir.path()),
            r#"{"version":1,"global":{"ai":{"commit_style":"plain"}},"profiles":[]}"#,
        )
        .unwrap();

        // Nothing is written into the box: an untouched box means the default,
        // and storing a copy of it would go stale the moment the default moved.
        let config = load(dir.path());
        assert!(config.global.ai.commit_prompt.is_none());
        assert_eq!(
            crate::ai::commit_prompt(&config.global.ai),
            crate::ai::DEFAULT_COMMIT_PROMPT
        );
    }

    #[test]
    fn instructions_already_written_are_left_exactly_as_they_are() {
        let dir = Dir::new("own-prompt");
        fs::write(
            file_path(dir.path()),
            r#"{"version":1,"global":{"ai":{"commit_style":"conventional",
                "commit_prompt":"Write it in haiku."}},"profiles":[]}"#,
        )
        .unwrap();

        let config = load(dir.path());
        assert_eq!(
            config.global.ai.commit_prompt.as_deref(),
            Some("Write it in haiku.")
        );
        assert_eq!(
            crate::ai::commit_prompt(&config.global.ai),
            "Write it in haiku."
        );
    }

    #[test]
    fn the_config_from_the_old_app_name_is_adopted_once() {
        let parent = Dir::new("rename");
        let previous = parent.path().join("dev.gitui.app");
        fs::create_dir_all(&previous).unwrap();
        fs::write(
            previous.join("config.json"),
            r#"{"version":1,"active_profile":"old","global":{"ai":{}},
                "profiles":[{"id":"old","name":"From before the rename"}]}"#,
        )
        .unwrap();

        let now = parent.path().join("dev.gitnoob.app");
        let config = load(&now);
        assert_eq!(
            config.active().map(|p| p.name.as_str()),
            Some("From before the rename")
        );
        assert!(
            previous.join("config.json").is_file(),
            "the old file is copied, not moved, so a wrong call is recoverable"
        );
    }

    #[test]
    fn a_config_that_already_exists_is_not_replaced_by_the_old_one() {
        let parent = Dir::new("rename-existing");
        let previous = parent.path().join("dev.gitui.app");
        fs::create_dir_all(&previous).unwrap();
        fs::write(
            previous.join("config.json"),
            r#"{"version":1,"active_profile":"old","global":{"ai":{}},
                "profiles":[{"id":"old","name":"Stale"}]}"#,
        )
        .unwrap();

        let now = parent.path().join("dev.gitnoob.app");
        fs::create_dir_all(&now).unwrap();
        let mut current = Config::default();
        current.profiles[0].name = "Current".into();
        save(&now, &current).unwrap();

        assert_eq!(
            load(&now).active().map(|p| p.name.as_str()),
            Some("Current")
        );
    }

    #[test]
    fn the_active_profile_is_the_one_the_id_names() {
        let mut config = Config::default();
        let second = Profile::new("Work", ForgeKind::GitHub);
        let id = second.id.clone();
        config.profiles.push(second);
        config.active_profile = Some(id);
        assert_eq!(config.active().map(|p| p.name.as_str()), Some("Work"));

        config.active_mut().unwrap().name = "Renamed".into();
        assert_eq!(config.active().map(|p| p.name.as_str()), Some("Renamed"));

        // A deleted profile leaves the id behind; nothing may claim to be it.
        config.active_profile = Some("gone".into());
        assert!(config.active().is_none());
    }

    #[test]
    fn a_profile_starts_on_its_forges_own_host() {
        assert_eq!(Profile::new("A", ForgeKind::GitHub).host, "github.com");
        assert_eq!(Profile::new("B", ForgeKind::GitLab).host, "gitlab.com");
        assert_eq!(Profile::new("C", ForgeKind::None).host, "");
    }

    /// Tokens are keyed by profile, so two profiles on the same forge do not
    /// read each other's.
    #[test]
    fn a_host_typed_as_an_address_is_kept_as_a_host() {
        assert_eq!(
            super::bare_host(" https://gitlab.corp.example/ "),
            "gitlab.corp.example"
        );
        assert_eq!(
            super::bare_host("HTTP://git.example:8443"),
            "git.example:8443"
        );
        assert_eq!(super::bare_host("github.com"), "github.com");
        assert_eq!(super::bare_host(""), "");
    }

    #[test]
    fn forge_keys_are_per_profile() {
        assert_eq!(forge_key("abc"), "forge:abc");
        assert_ne!(forge_key("abc"), forge_key("def"));
    }
}
