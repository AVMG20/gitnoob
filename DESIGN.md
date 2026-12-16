# gitnoob (Rust + GPUI) — design brief

Port of gitnoob (Tauri 2 + Nuxt/Vue, still in this repo for reference: `app/`, `src-tauri/`,
`README.md`, `docs/development.md`) to **Rust + GPUI 0.3 + gpui-component 1.0**, with a complete
visual redesign in the style of Zed and Zed's **Delta** app. It does not have to look like the Vue
app; layout and UX may move toward Zed/Delta. Reference apps on this machine with the same stack and
look, already done and liked by the user: `~/tools/dbviewer` (copy its patterns: `src/app.rs`,
`sidebar.rs`, `palette.rs`, `shell_*.rs`, `settings_view.rs`, `grid.rs`) and `~/tools/slopman`.

Read `docs/development.md` before touching behaviour: it explains the rules behind almost every
feature (tabs and history, Files tree, search window, editor, undo, graph...).

## Goals
- **Not a faithful port.** The user wants a better, cleaner UI in the new Delta theme, built the
  GPUI way. Rethink layouts, merge cluttered toolbars into menus/palette, simplify. Keep every
  capability reachable (parity of *features*, not of looks).
- **Feature parity** with the Vue app: everything gitnoob does today keeps working (README "What it
  does" + docs/development.md + the components in `app/components/`). Inventory your area's Vue
  components and composables before you build it, and tick every user-visible feature off.
- Keyboard-first, fast, low idle CPU (no polling timers or animation loops), low memory.
- **Existing users keep working**: same config dir (`~/Library/Application Support/dev.gitnoob.app/`:
  `config.json`, `secrets*.json`, `avatars/`, `cli-models.json`), same keychain entries, the per-repo
  `.git/gitnoob-journal.json`, same JSON formats. Changes are additive only (new config fields get
  serde defaults; e.g. `global.ui_theme`, `global.ui_zoom` were added for this window).
  Things the Vue app kept in the browser's localStorage (theme, pane sizes, file tree view options,
  search toggles) are new state for us: put them in `config.json` as additive fields if they must
  persist.

## Workspace layout & ownership
| Path | Owner | What |
|---|---|---|
| `crates/core/` (`gitnoob-core`) | **core** agent | the existing Rust backend (`src-tauri/src/*` minus Tauri), unchanged in behaviour. `commands.rs`: the port of `src-tauri/src/lib.rs`'s 257 Tauri commands as plain blocking functions. Tests from `src-tauri/tests` must pass. |
| `src/review_*.rs`, `src/home_view.rs`, `src/conflict_*.rs`, `src/rebase_view.rs`, `src/rewrite_dialogs.rs`, `src/markdown.rs` | **core** agent | PR/MR review page + create/merge dialogs + forge inbox, home tab, conflict resolver (+ compare dialog), interactive rebase planner, squash/reword/split/absorb dialogs |
| `src/main.rs`, `app.rs`, `project.rs`, `ops.rs`, `title_bar.rs`, `sidebar*.rs`, `file_tree*.rs`, `file_icons.rs`, `search_*.rs`, `picker.rs`, `settings_*.rs`, `dialogs*.rs`, `activity_log.rs`, `shortcuts.rs`, `actions.rs`, `assets.rs`, `theme.rs`, `shell_*.rs`, `bundle.sh`, `assets/` | **shell** agent | window, title bar, project tabs, repo switcher, profile menu, sidebar (branches, remotes, tags, stashes, worktrees, submodules, LFS) and Files tree, search window (text / files / symbols), pickers (⌘P repositories, ⌘E recent files, check out a branch) — no command palette: every action is in the menu bar, a toolbar, or a context menu, settings (every section), all small dialogs (branch, tag, clone, init, remote, submodule, reset, delete branch, tidy, drop stash, prompt), toasts, activity log + run-your-own-git, status bar, undo/redo history menu, shortcuts, menus, updates check, forge notifications, theme |
| `src/center.rs`, `graph*.rs`, `commit_details.rs`, `right_panel.rs`, `changes*.rs`, `diff_*.rs`, `file_tab*.rs`, `editor*.rs`, `blame*.rs`, `image_view.rs`, `avatar.rs`, `code_nav*.rs` | **work** agent | center pane (tab strip, back/forward history, preview tabs), commit graph (lanes, refs chips, drag & drop, inline branch naming, solo), commit details, right panel (working changes: stage/unstage by file/hunk/line, commit box, amend, AI message, commit guard), diff viewer (unified/side-by-side, line staging), file tabs with the code editor (gpui-component `EditorState`), ⌘-click/hover/usages/completion wired to the core, blame, change bars, image view/diff, avatars |

Shared contracts (additions fine, don't change/remove existing signatures):
`src/state.rs`, `src/project.rs`, `src/views.rs`, `src/theme.rs` (`ui(cx)`, `u(px)`),
`src/shell_menu.rs`, `src/shell_widgets.rs`, `crates/core` public functions.
Don't edit files you don't own. Exception: when you need a function/type in another agent's file
before its owner has written it, you may add a minimal `// STUB(<your agent>): …` version there;
the owner replaces it. The work/core agents may add `mod` lines to `src/main.rs`.

### Core usage (all agents)
- `gitnoob_core::state::AppState` is the backend state; every module function takes `&AppState`
  pinned to a repository. `state::repo_call(cx, &root, |s| core_fn(s, ..))` /
  `project.read(cx).call(cx, ..)` run it on a background thread. Never call the core on the UI thread.
- Until `gitnoob_core::commands` exists, call the module functions directly (`refs::tree(s)`,
  `work::stage(s, &paths)`, ...): `src-tauri/src/lib.rs` shows exactly which module function each
  Tauri command calls and with what arguments. Once `commands.rs` lands, prefer it for anything the
  Tauri command did more than delegate (open_repo, push, pull, checkout, commit...).
- Async forge / AI functions: `gitnoob_core::rt::block_on(fut)` inside the background closure.
- Events: the watcher is already wired in `Project` (refreshes itself). Every git command run goes
  through `git_cmd::report_to` (the shell owns the activity log). Search hits stream through the
  callback of `search::search`.

### Window structure (Zed / Delta)
```
┌ tab row 40px:   ● ● ●  [⌂ | repo tab | repo tab | … +]                                   [⌄ all] ┐
├ toolbar 50px:   repo / branch #PR    Fetch Pull Push | Branch Start Stash      ↶ ↷ ⟲ | ⚙ profile    ┤
├ sidebar 260px ─┬ center: tab strip 40px (Graph | files | review …)  ←→ ─┬ right panel 340px ─┤
│ Branches/Files │ graph / editor / diff / review / conflict / rebase    │ changes / commit    │
├────────────────┴───────────────────────────────────────────────────────┴────────────────────┤
└ status bar 28px: branch ↑↓ · busy op · last git command (opens activity log) · counts        ┘
```
- Top: a tab row (Home + Zed-style project tabs that scroll, with an "all tabs" list when they
  overflow) and a toolbar for the active repository. Toolbar labels collapse to icons with
  tooltips under ~960px, Commands and the profile name under ~1180/1300px; nothing may clip at
  the 900px minimum window width. Side panes give way (not below their minimums) so the center
  keeps 400px; views that can be narrow measure themselves with `shell_widgets::width_probe`.
- `app::GitnoobApp` (shell) owns the window: title bar, project tabs (+ the Home tab, which shows
  `home_view::HomeView`), one `Entity<Project>` per open repo, sidebar, status bar, toasts, dialogs.
- Per project the shell creates `center::Center::new(project, window, cx)` and
  `right_panel::RightPanel::new(project, window, cx)` (work agent) and puts them in resizable panes.
- `Center` shows every `views::CenterItem`. For Review / Conflict / Rebase it creates the core
  agent's views: `review_view::ReviewView::new(project, number, window, cx)`,
  `conflict_view::ConflictView::new(project, path, window, cx)`,
  `rebase_view::RebaseView::new(project, onto, window, cx)`; each is `Render + Focusable +
  EventEmitter<views::ViewEvent>` with `fn title(&self, cx: &App) -> SharedString`.
- Anyone opens things with `project.update(cx, |p, cx| p.open(CenterItem::…, cx))`, reveals with
  `reveal_commit`, toasts with `p.notify(Notice::…)`, runs a changing git op with `p.op(label, f, done)`
  (busy indicator + error toast + refresh).
- Common git actions with their confirmations (checkout incl. auto-stash / diverged handling,
  merge, rebase, cherry-pick, revert, reset, fetch/pull/push with force-with-lease preview, stash,
  branch/tag create/delete, undo/redo) live in `ops.rs` (shell) so the sidebar, graph, title bar,
  palette and menus share them. Drag & drop: payloads `views::DragBranch` / `views::DragCommit`;
  dropping one on a branch calls `ops::drop_on_branch(..)` which offers merge / rebase /
  cherry-pick like the Vue app's `useDragDrop.ts`.

## Visual style (Zed / Delta)
Near-black, cool neutral grays, flat, quiet; 1px hairlines instead of boxes; no gradients, shadows
only on popovers; radii 4px (6px popovers). Font 14px UI (`theme::u(px)` scales with zoom), code in
the mono font at the configured `editor_font_size` (default 12–13px; respect the setting).
**Sizing — NOT tiny/cramped**: title bar 44px, tabs 40px, sidebar rows ~30px, status bar 28px,
inputs/buttons 32px (small buttons 28px), list rows 28–32px, graph rows 32px, diff/code rows
~1.45× code font, 8–12px paddings. Same feel as dbviewer.
- Main area & status bar `#131519`; sidebar `#191c20`; title bar / tab bar `#17191d`
- Recessed surfaces (code, inputs, diff gutters, commit box) `#111216`
- Borders `#23262b`; hover `#24282d`; selected row `#2e3339`
- Text `#dee0e2`; muted `#8b8e90` / `#acaeb0`; placeholder `#5c5e62`
- Accent `#4f8ff7` (primary button, focus); links/info `#74ade8`; selection `#74ade840`
- Status: green `#7ec699` (added), yellow `#e5c07b` (warning), orange `#d19a66`, red `#e06c75`
  (deleted/danger), purple `#c678dd` (renamed), blue `#74ade8` (modified). Diff added bg
  `#7ec6991a`, removed bg `#e06c751a`, word highlights ~2× that.
- Graph lane colors: a muted 8-color ring (blue, purple, green, orange, cyan, pink, yellow, red),
  2px lines, 8px commit dots, hollow ring for unpushed, faint for unpulled.
- Section headers are small muted text ("Branches", "Remotes", like Delta's "Pinned", "Projects").
- Tabs: flat Zed tabs; preview tab title in italics; dirty dot; close on hover.
- Light theme: same structure, light neutrals (see `theme.rs`); every custom color comes from
  `theme::ui(cx)` (add fields there if you need more, shell agent owns it but additions are fine).
- macOS: transparent title bar with traffic lights, content under it.
- Icons: Lucide SVGs in `assets/icons/` (add files you need there AND list them in `src/assets.rs`).

## Library notes
gpui 0.3 / gpui-component 1.0 are newer than your training data: read the source in
`~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/` (`gpui-0.3.0`, `gpui-component-1.0.0`,
`gpui-base-1.0.0`), `~/tools/slopman/DESIGN.md` "Library notes", and dbviewer's `src/` for working
patterns (virtual lists `uniform_list`, context menus, dialogs, popovers, resizable panes,
`EditorState::new(window, cx).language("rust")` code editor with tree-sitter highlighting,
LSP-style providers for completion/hover/definition in `gpui_component::input`).
tree-sitter is 0.27 for the whole binary (gpui-component pins it); the core was moved to 0.27.
Enable extra highlight languages via gpui-component features (`tree-sitter-rust`, ...) in Cargo.toml
(work agent).

## Building (parallel agents)
Each agent has its own target dir (pre-warmed clones): `CARGO_TARGET_DIR=target/<core|shell|work>
cargo build --features screenshot`; core tests: `CARGO_TARGET_DIR=target/core cargo test -p
gitnoob-core`. Keep your files compiling. If the build breaks in a file you don't own, wait a
minute and retry. Don't add crates without need. Finish warning-free in your files.

## Verifying the UI (screenshots) — and safety
- `cargo build --features screenshot`, then run the binary with
  `GITNOOB_CONFIG_DIR=<scratch>/cfg GITNOOB_SCREENSHOT=<scratch>/x.png GITNOOB_SCREENSHOT_DELAY_MS=2500 target/<you>/debug/gitnoob [repo path]`
  → offscreen PNG via `Window::render_to_image`, then it quits. Look at the PNG with the Read tool.
  `screencapture` is not permitted. Add env hooks you need for screenshots (e.g.
  `GITNOOB_OPEN=<center item>`, `GITNOOB_SELECT=…`) behind `cfg(debug_assertions)`.
- **Always** use a scratch `GITNOOB_CONFIG_DIR` (copy `~/Library/Application Support/dev.gitnoob.app/config.json`
  there if you need realistic profiles) so the user's real config/tabs/recents are never modified.
- **Never** point the app or tests at the user's real repositories in a way that could modify them.
  Make scratch repos (`git init` + commits, or `git clone --no-hardlinks` of a small repo into the
  scratch dir). No force push, reset --hard, branch deletion, etc. outside scratch repos. Don't
  commit or push.
- Scratch dir for the session: `$SCRATCH` given in your brief.

## Lessons from the dbviewer port (the user's feedback there — don't repeat these)
- The user hated anything tiny or cramped: roomy rows, 14px text, generous padding in boxes and
  menus (use `shell_menu` for every context/dropdown menu: 28px+ rows, icon column, shortcut hints,
  destructive items red at the bottom).
- Small single-line fields built on the code editor got clipped glyphs from the editor's own
  padding; use `InputState` for plain fields, and if you use an editor in a 32px field remove its
  padding so text centers. Disable the editor's built-in find bar in small fields.
- No layout jumps: when switching items keep chrome (headers, gutters, toolbars) at final size and
  show a quiet static skeleton while loading; on refresh keep the old content (dimmed) instead of
  blanking. No animated spinners that keep a timer running when idle.
- Inline edit boxes (rename, inline branch naming) must get focus after their first draw, use the
  same font/size as the row, and clicking inside them must not commit/close them.
- ⌘F in a list/grid/diff opens a small Zed-style find bar (n of m, ↵/⇧↵, Esc), not the editor's
  popup drawn behind things.
- Things the user expects: menus that feel like Zed, readable errors (never `Debug` dumps of error
  structs), everything reachable from the keyboard, light theme and zoom working.

## Core API notes (core agent)
- `gitnoob_core::commands::*` is `src-tauri/src/lib.rs` as plain blocking functions: same names,
  same argument names/order (the Tauri `Option<..>` arguments stay `Option`), state first:
  `commands::push(s, remote, branch, Some(force), Some(set_upstream), lease)`. Strings are owned
  (`String`), like the Tauri arguments. Call them inside `project.call(cx, move |s| ..)` /
  `state::repo_call` / `p.op(..)`, never on the UI thread. Forge/AI ones already `block_on`.
- `open_repo(s, path, record, replace)` records the tab/recent in the active profile and returns
  `RepoInfo` (`info.path` = work tree root). It does NOT start the watcher (`Project::new`
  does) or the symbol index (`Project::index_code`, called when a tab comes to the front: tabs
  behind build theirs when first shown, so seven tabs at startup do not parse seven trees). Call `state::reload_config(cx)` afterwards (it wrote config.json).
- `search_text(s, query, options, request, on_event)` returns at once; `on_event(search::Event)`
  is called from a search thread (`Hits` per file, then `Done`). Bridge with an
  `async_channel` like `Project::start_watch`. A newer `request` for the same root cancels.
- Config-changing commands (`config_set_global`, `profile_*`, `project_close`, `project_reorder`,
  `project_forget`, `repo_profile_set`) return the new `Config`; follow with `state::reload_config`.
  `profile_activate` / `project_close` call `clear_path()` on the state you pass — pass the
  unaimed `state::core(cx)` (via `state::call`) or a pinned copy, either is harmless.
- Updates: `commands::check_update(s, force)` → `Option<update::Update { version, current, notes
  (markdown), date, page, asset_url, asset_name }>`; `None` = up to date or `check_updates` off
  (unless `force`). `commands::app_version()`. Open `page`/`asset_url` with `open_external`.
- `open_external(url)` only opens http(s). `reveal(s, path)` shows a file in Finder.
- Left out: `quit_ready` / `quit_guard` / `quit_heard` (webview quit handshake) and the mouse
  side-button watcher; the GPUI window handles quit and mouse buttons itself.
- Every serde type in the core now also derives `Clone, Debug`.
- Errors are already user-readable `String`s; show them as-is.

### Core agent UI entry points
- Review page: `CenterItem::Review { number }` (0 = the checked-out branch's review; shows
  "no review" + Create when there is none). Debug: `GITNOOB_REVIEW_FIXTURE=1` loads a sample
  review without a token (`GITNOOB_REVIEW_TAB=files|commits|checks`).
- New PR/MR: `review_dialogs::open_create(project, Option<source>, window, cx)`.
- Conflicts: `CenterItem::Conflict { path }` walks every conflicted file and emits `Close` when
  none are left. `conflict_dialogs::open_discard(project, paths, window, cx)`;
  `conflict_dialogs::open_compare(path, mine, theirs, on_save, window, cx)` (editor's
  "changed on disk" → Compare).
- Rebase: `CenterItem::Rebase { onto }` (`onto` empty = progress of a running rebase).
- History rewrites: `rewrite_dialogs::open(&project, rewrite_dialogs::Rewrite::{Squash{oids},
  Reword{oid}, Fixup{oid}, Split{oid}, Absorb}, window, cx)`.
- Home: `HomeView::new(window, cx)`, emits `HomeEvent::OpenRepo`; `load(force)`, `stale()`.
- Shared helpers: `review_ui::{ico, pill, initials_avatar, notice_bar, empty_state, code_font,
  code_size, code_row}`, `markdown::markdown(id, text)` (forge-flavoured markdown).

## Work API notes (work agent)
Reusable pieces from the work area (center, graph, right panel, diff, editor):
- **Diff**: `DiffView::new(project, DiffSource::Work{path, staged} | Commit{oid, path}, ..)` — a
  virtualized, syntax-highlighted diff (unified or side by side, word-level changes, ⌘F, ⌥↓/⌥↑)
  with hunk / line staging. `diff_model::changed_words(old, new)` is the word diff on its own.
- **Code preview**: the editor in `editor::FileEditor::new(project, editor::Source::Work{path} |
  Commit{oid, path}, line, window, cx)` (a commit's copy is read-only). For a search preview
  embed it and call `go_to_line(n, ..)`; it brings change bars, blame (`set_blame`), ⌘-click.
- **Faces**: `avatar::face(name, email, size_px, cx)` (picture via the core's cache, else initials
  on `avatar::tint(email)`), `avatar::mid_truncate(text, tail)` cuts long names in the middle.
- **Find bar**: `diff_find::FindBar` (query · n of m · ↑ ↓ · ×, emits `FindEvent`).
- **Helpers**: `graph_util::{relative_time, full_time, short_date, lane_color, copy}`,
  `diff_style::{work(cx), code_font, code_size, code_row, icon("name"), status_look}`,
  `editor_lang::{for_path, display_name, is_image}` (highlighter language per path; PHP, JS,
  Python, Go and TSX grammars are registered from the core's grammar crates by `editor_lang::init`).
- **Center**: opens every `CenterItem`; `CenterItem::Jump{path, line}` (added) is the jump the
  search window and ⌘-click use: a preview tab that ⌘[ closes again while untouched.
  `GraphView::begin_naming(Some(oid) | None, ..)` names a new branch inline on that row (HEAD's
  when `None`); returns false when the row is not loaded (fall back to the branch dialog).
  Changed-file drags between the lists use `changes::DragFile`.
- **Debug hooks** (debug builds, screenshots): `GITNOOB_OPEN=work:p|staged:p|file:p|jump:p|
  commit:oid:p|conflict:p|review:n|rebase:onto` (comma list), `GITNOOB_SELECT=<oid>`,
  `GITNOOB_SPLIT=1`, `GITNOOB_BLAME=1`, `GITNOOB_NAME_BRANCH=1`, `GITNOOB_FIND=<query>`.
  In zsh write `"commit:${OID}:src/x"` — `$OID:s…` is a substitution modifier.
