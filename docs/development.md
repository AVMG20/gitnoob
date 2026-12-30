# Development

Tauri 2 and Rust underneath, Nuxt 4 (Vue 3) on top. This is the doc for people hacking on gitnoob. The [README](../README.md) covers install and the feature list.

## Running

You need Node and Rust.

```sh
npm install
npm run app          # dev: Nuxt dev server plus the Tauri window
npm run app:build    # release bundle in src-tauri/target/release/bundle
npm run typecheck    # vue-tsc
npm test             # vitest
cargo test --manifest-path src-tauri/Cargo.toml
```

Always run the app through `npm run app` or a release build. Launching `src-tauri/target/debug/gitnoob` by hand gives a blank window, because a debug build loads the dev server URL from `tauri.conf.json` and there is none running.

`npm run dev` on its own serves the frontend in a browser. Every backend call fails there because `invoke` needs Tauri, but it is handy for layout work. There are also a few fixture-backed lab pages that let you look at a screen without setting up a repo in that state:

- `?lab=review` the pull request page
- `?lab=conflict` the conflict resolver
- `?lab=home` the home tab (`&slow=1200` delays the load so you can see the skeleton)
- `?lab=squash` the graph, working tree panel and sidebar together (`&settings=ai` opens settings on a section)

The labs are compiled out of release builds. `GITUI_DEVTOOLS=1` opens the web inspector in debug builds.

### Platform build dependencies

- **Linux**: `libgtk-3-dev`, `libwebkit2gtk-4.1-dev`, `libsoup-3.0-dev`, `libjavascriptcoregtk-4.1-dev`
- **Windows**: Visual Studio Build Tools (MSVC x64 and a Windows SDK) plus the WebView2 runtime
- **macOS**: Xcode command line tools

### Two Nuxt quirks

Nuxt puts `crossorigin` on its stylesheet and script tags. Tauri serves the bundle from `tauri://`, where those CORS requests fail and you get a blank window with no CSS. A `prerender:generate` hook in `nuxt.config.ts` strips the attribute. `cssCodeSplit` is off so the page links one stylesheet instead of fetching per-route chunks at runtime.

## How it works

**Reads go through libgit2** (the `git2` crate): revision walk, diffs, status, ahead/behind, refs. Fast, and structured data instead of text to parse.

**Writes go through the `git` CLI**: checkout, add, restore, commit, merge, fetch, pull, push, stash. This keeps the user's environment in force: credential helpers, SSH agent, `~/.ssh/config`, hooks, commit signing, `merge.conflictStyle`. It also makes the activity log honest, since it shows the exact commands a terminal would run.

Two things that follow from this:

- Where git would stop and ask, the app decides explicitly. A pull passes `--rebase` or `--no-rebase`. Ref arguments are followed by `--`, because `git checkout <name>` on a non-ref restores the file of that name over your edits. Paths are passed as `:(literal)` pathspecs, because a pathspec after `--` still wildmatches and `a[b].txt` would otherwise match `ab.txt`.
- `git2` is built with `default-features = false`. No `openssl-sys`, no `libssh2-sys`, because that transport is never used.

Commands that can take a while (the graph, status, file reads and writes, the finder, everything that waits for the symbol index) run their work on the blocking pool through `blocking()` in `lib.rs`. Done inline, a few of them at once held every async worker and the window froze.

The watcher (`watch.rs`) reports a burst once it goes quiet for 350 ms, or after 2 s at most, so something writing a log every second cannot keep the window stale. A folder named like build output (`dist`, `target`, `node_modules`, ...) is skipped at the top of the work tree, and deeper down only when git ignores it. A file git ignores does not throw away the finder's list. Loose objects under `.git/objects` are not news. When the platform drops events and says so, everything read from the tree is read again.

## The graph

`graph.rs` walks every ref newest first and hands each commit a lane. The lane table holds, per column, the commit that column is waiting to reach; a commit claims the column waiting for it, hands it on to its first parent, and opens a column for every other parent. Each row's line segments are derived from the table just before and after that step, so a row draws on its own and the list can be virtualized.

A few decisions that are easy to undo by accident:

- **The trunk owns the leftmost column.** `main`, `master`, or whatever `gitnoob.trunk` names, the same answer the sidebar measures branches against. Anchored on HEAD instead, the whole picture slid sideways every time you checked something out.
- **A trunk behind its upstream is anchored at the upstream's tip.** Otherwise the commits still to pull were the one line that could not have the column, and were drawn as a branch beside you rejoining at your commit — a merge, for what is a fast-forward. They sit straight above you, held back (`Segment.faint`, `GraphRow.unpulled`), the mirror of the hollow ring on a commit not pushed yet.
- **The line you are on is marked** from HEAD's commit down to where it runs into another line (`Segment.current`), and the frontend draws it a shade brighter. Not above HEAD: that is the rest of the branch, or the upstream's commits, and neither is where you are.
- **Squash and rebase merges are found by patch-id.** Git keeps no record of where a squash commit came from, so a branch merged that way dangles. Every branch tip nothing is built on has the patch from its fork point to its tip measured, and the single-parent commits above it are asked whether they make the same patch; a rebase is the same question one commit at a time. A match is drawn as a broken line from the commit that carries the work down to the branch tip (`GraphRow.carries`). Only the page is looked at, and only against the trunk's fork point: a wrong link is worse than a missing one. Patch-ids are cached for the life of the process, since a commit's content never changes.

**Soloing** draws only some branches (`graph::soloed`, `store.solo`). The walk starts from those refs alone, a local branch bringing its upstream along, and the first one named takes the leftmost column unless the trunk is among them. `commit_depth` takes the same list, since it has to count the same rows. The solo is kept per repository for the session, not across restarts, and a soloed branch that disappears is dropped on the next refresh.

A new branch is named in the graph itself, on the row it starts from (`useBranchNaming`). The dialog stays for when the graph is not on screen.

## Which repo a call is about

The window has project tabs. The backend holds one open path. Every call from the frontend carries `__repo`, the repository it thinks it is talking to, and the `aimed` wrapper at the bottom of `lib.rs` applies it before the command runs. On the frontend that is `app/composables/useInvoke.ts`.

**Import `invoke` from `useInvoke`, never from `@tauri-apps/api/core`.** A call that skips the wrapper acts on whichever repo happens to be open when it lands.

## Layout

```
src-tauri/src
  lib.rs        Tauri command surface
  state.rs      the open repository
  git_cmd.rs    git CLI wrapper and the command log
  refs.rs       repo info, branches, tags, stashes, status, checkout
  create.rs     clone and init
  graph.rs      revision walk and lane layout
  diff.rs       commit details, file diffs, working tree diffs
  blame.rs      blame
  remote.rs     fetch, pull, push, merge, rebase
  rebase.rs     interactive rebase and squash
  conflict.rs   conflict marker parsing and resolution
  work.rs       stage, unstage, discard, commit, amend, stash, hunks
  worktree.rs   worktrees
  submodule.rs  submodules
  lfs.rs        git-lfs
  journal.rs    undo and redo
  recover.rs    discard backups, the reflog view, dropped stashes
  home.rs       the home tab
  config.rs     settings, profiles, projects
  identity.rs   the name and address a repository commits with
  forge/        GitHub and GitLab
  review.rs     one pull or merge request, rolled up
  ai.rs         OpenRouter
  ssh.rs        per-profile keys
  sign.rs       commit signing
  avatar.rs     author pictures, cached
  watch.rs      filesystem watcher
  files.rs      the Files tree and the file finder: listing, fuzzy matching, the path guard
  fileops.rs    what the Files tree changes: new, rename and move, copy, delete to the Trash, drops
  search.rs     search inside files, streamed back as events
  edit.rs       reading a file for the editor and saving it
  symbols.rs    code navigation and unused code, with tree-sitter
  complete.rs   autocomplete: members after -> :: and ., project names, PHP use lines
  frameworks/   framework-aware navigation: the provider trait, Magento, magequery
  mouse.rs      the mouse's back and forward buttons on macOS
src-tauri/tests
  repo.rs       integration tests against real repos built with git
  forge.rs      which forge project and profile, the home tab, after a merge
app
  app.vue           shell, tabs, repo picker
  composables/      useGit.ts is the shared store; useInvoke.ts wraps every call
  components/       everything visual
  assets/css/       main.css, file-icons.css and the generated themes.css
test                vitest, unit and happy-dom component tests
scripts
  release.mjs       cuts a release
  theme/            palette and the generator for themes.css
```

## Tabs and history

The middle of the window is the graph or a file, with a strip of tabs over it once a file is open. The graph is always the first tab and can't be closed; in `useTabs.ts` it is `active === null` rather than an entry in the list. Each project tab has its own set of file tabs and its own history for the session, swapped in by `openRepo`.

`store.viewer` is not a field any more. It is a getter worked out from the active tab, in the shape it always had (`{ path, side }` or `{ path, commit }`), so `DiffViewer`, staging and discarding read it as before. Setting it still works and is kept for the places that walk from one file to the next: a file retargets the tab on screen (or opens one from the graph), and `null` closes it. New code calls `openTab`, `retarget`, `closeTab` and `showGraph` instead.

A few rules that are easy to break:

- **A single click previews.** A preview tab is replaced by the next preview, so reading down a list of files doesn't pile up tabs. A double click opens a tab that stays.
- **A jump opens a tab that back closes again.** ⌘-click and go to definition, a row of the usages popup, the link at the foot of a quick-info card, the wiring popover, and ↵ or a click on a result in the search window all go through `openTab` with `jump`. A file with no tab yet opens as a preview marked `jumped`, in place of the last jump's tab if that one is still untouched, never in place of a preview you opened yourself. `goBack` closes the tab on screen when it is still in that state (`closesOnBack`: a preview, jumped, not dirty) and the place it goes to is another tab. It stays once it was kept (a double click on the tab, "Keep open", or opening the file again for keeps) or changed: `setSaveState` takes `preview` and `jumped` off a tab as soon as it is dirty, so an edit counts even after it is saved, typed or not. Moving the caret or scrolling does not count. A jump that lands on a tab that was already open (other than the one on screen) clears its mark, so back never closes a tab that was there before the jump. The place pushed on forward carries `jumped`, and `go` opens the tab again as a jump's preview at its line, where the closed one was. A chain of jumps is one tab, and back unwinds it a step at a time: each step opens the one before again, as a jump's tab. ⌘↵ in the search window opens results for keeps, so several can be opened in a row. This is how an IDE's preview tab behaves, and it keeps a ⌘-click into `vendor/` from leaving a tab behind.
- **What goes into history:** a tab switch, showing the graph, opening a file from the tree, closing the tab on screen (so back reopens it), and every jump and search result. Not a preview replacing a preview (unless one of them is a jump's), and not walking files with the arrows or after a stage, which retarget the tab in place. A new place clears forward. Both stacks stop at 100.
- **The Diff | File switch belongs to the tab.** `diffMode.mode` is kept in step with the active tab both ways, so a tab comes back in the mode it was left in.
- **Clicking a branch, a tag or a stash shows the graph.** `revealCommit` and `selectStash` call `showGraph`; the file tabs stay.

Back and forward are ⌘[ / ⌘] (Ctrl elsewhere, plus Alt+← / Alt+→ off macOS), the arrows in the tab strip, and the mouse's side buttons, all of them `goBack` and `goForward`. The page listens for buttons 3 and 4 on `mouseup` and prevents the default on `mousedown`, `mouseup` and `auxclick`, because WebView2 would otherwise run its own history navigation and leave a blank window. WKWebView on macOS doesn't reliably hand those buttons to the page at all, so `mouse.rs` installs an `NSEvent` local monitor for `otherMouseDown` and emits `nav-button`. When a press arrives both ways, `navFrom` in `useNavButtons.ts` drops the second copy.

`chordOf` in `useShortcuts.ts` reads the physical key (`event.code`) when Alt is held and `event.key` isn't a plain letter or digit, because Option on a Mac types a different character (⌥F is `ƒ`) and no ⌘⌥-letter chord could match otherwise. On a Mac, Control is spelled `ctrl` so it never matches `mod`; elsewhere `ctrl+` in the list means the same as `mod+`.

## The Files tree

Every list of files draws a type icon before the name (`FileIcon.vue`, mapping in `fileIcons.ts`): whole names first (package.json, Dockerfile, .env*, README*…), then `.blade.php`, then the extension, cached by name so a long list asks once per name. The colours are in `assets/css/file-icons.css`, which is hand-written: each language colour is mixed with `--fg` (`color-mix` in oklab) so pale ones like JavaScript yellow still read on a light theme. The status colour stays on the name. Settings → File icons turns them off everywhere.

`files.rs` has two commands. `list_dir` reads one folder; the tree only ever reads folders somebody opened, so a big repository shows straight away. `find_files` fuzzy-matches a query against every path with `nucleo-matcher`, from a list walked once with the `ignore` crate and kept until the watcher sees a file appear, go, or a `.gitignore` change (or a minute passes, for filesystems the watcher can't see). A newer request makes an older one give up.

What git ignores is decided by the `ignore` crate: `.gitignore` at every level, `.git/info/exclude` and the global excludes. A folder that is itself ignored is checked with libgit2's `is_path_ignored` first, because a pattern like `vendor/` says nothing about `vendor/x/y.php` when entries are matched one at a time. Ignored entries are listed and flagged, never hidden, and never read until their folder is opened.

Every path from the window goes through `files::resolve` before anything touches the disk: joined to the work tree, canonicalized, and refused if it ends up outside the work tree or inside a `.git`, symlinks included. Any new command that takes a path should use it too.

The tree's colours come from `store.status`, not from walking. A changed file shows it by colour alone, as the JetBrains IDEs do: green for new (untracked or added), blue for modified (`--accent-soft`, the blue of the editor's change bars), red for deleted, purple for renamed, amber for a conflict. A folder takes the colour its changes share, blue once they differ. There are no letters or dots: I tried M/U letters and a dot per folder and they made a busy tree noisy. What a row would have said ("Modified, partly staged", "4 changed files inside") is in a visually hidden span for screen readers. Ignored rows fade their name and icon, not the row, so hover and selection look the same on them. Deleted files are added back into their folder from the status, struck through. Which list the sidebar shows, the filter, the open folders and the scroll are kept per project in `useFileTree.ts`. The pure parts (the row, the status wording, the filter's tree, the pinned folders) are in `fileTreeRows.ts`.

Rows are 26 px, absolutely positioned and drawn a screenful at a time, so a tree of fifty thousand rows scrolls like one of fifty. Each level indents 17 px, which puts a child's chevron under the middle of its folder's icon, and every row draws its own indent guides; the guide of the folder the selection is in is a little stronger. While the list scrolls, up to five folders the top row is in stay pinned over it (`stickyRows`, after VS Code's sticky scroll), and a folder arriving under the last one pushes it up rather than covering it. Clicking a pinned folder scrolls to it. A folder being read shows nothing under it for the first 150 ms and only then a "Reading…" row, so opening a folder on a local disk never flashes one. A name that is cut off shows its full path on hover.

Over the filter is a line with the project's name and the tree's tools: New file and New folder (in the selected folder, or the folder of the selected file, else the root), Select opened file, Collapse all, the ignored-files eye (pressed while they are listed) and ⋯ for the view options.

Selection works as in an IDE. A click selects and opens a preview tab; ⌘-click (Ctrl elsewhere) adds or takes away, ⇧-click and ⇧↑ / ⇧↓ take a range from the anchor, ⌘A takes every row on screen, and Esc goes back to one row. A selected row has one fill, stronger while the tree has the focus; the open file, when it is not the selection, gets a fainter one, and nothing about the name changes. Drag, ⌘X / ⌘C, Delete and the menu act on the whole selection. Right-clicking inside a selection of many gives its own menu (open, stage, unstage, discard, cut, copy, delete, stop tracking, copy paths); right-clicking any other row selects it first. ← on a file goes to its folder, Home and End go to the ends, and ⇧F10 or the menu key opens the row's menu.

The tree does not follow the tab on screen, as PhpStorm does not by default: opening a file only marks it where it already shows. The locate button finds it on demand. "Always select opened file" (in ⋯, off by default, kept in `gitnoob.filesView` with the ignored-files choice) makes the tree follow every tab. Reveals that were asked for always work: Reveal in Files, a file opened from the search window, a jump, back and forward (`reveal: 'switch'`) and the header's breadcrumbs all go through `revealInFiles`, which opens the folders, selects the row and clears a filter in the way. The tree acts on each one once (`revealDone`), so coming back to the tree later does not open the same folders again.

The filter box narrows the tree in place rather than listing files flat, which is what the ⌘⇧N window is for. `find_files` gives up to 300 matches and the tree shows each inside its folders, all of them open, the matched letters marked in whichever part of the path they fell in. It leaves the tree's own open folders alone. ↑ and ↓ in the box walk the matched files, ↵ opens one and Esc clears the box; when a match was walked to or opened, the tree then shows that file where it lives, and otherwise it comes back as it was. The speed search, typing with the tree focused, is a different thing and only looks at the rows on screen.

### Typing over the tree

In the GPUI app, typing with the tree focused narrows the rows that are on screen to the ones with that in their name, plus the folders they are in (`narrow` in `src/file_tree.rs`). A shut folder only answers for its own name; nothing is read. Picking a row (a click, ↵, opening a folder) ends it and leaves that row selected in the whole tree, as do Esc, the ✕ on the chip and a click anywhere else; ⌘ and ⇧ clicks go on picking. The search box above is the other one: it looks through the whole repository.

### Scratch files

Notes and snippets that belong to no repository. They sit in one flat folder, `scratches/` next to `config.json`, and every project shows the same ones in the Scratches folder under its own files. `crates/core/src/scratch.rs` does the disk work and `src/scratch.rs` holds the one list all trees share. When an editor saves a scratch it says so there, so the same file open in another project's tab reads it again. Tree rows for scratches have paths starting with a NUL (`scratch::ROOT`), which no file can have; anything that hands tree paths to git has to leave those out (`selected_files`).

The folder stays in view under the files and scrolls on its own. Open, it takes at most `scratches_share` of the tree's height (30% until you drag the edge above it; a double click on the edge resets it), or more when the files leave room.

⌘N makes one: pick a kind, or type a name with an ending.

### Changing files from the tree

The tree makes, renames, moves, copies and deletes files (`fileops.rs` underneath, `useFileOps.ts` on the window's side). New file and New folder put a name box in the tree as the first row of the folder; a name with slashes (`Http/Controllers/Home.php`) makes the folders on the way, and a new file opens in the editor. F2 or Rename… puts the box on the row itself, with the name picked out and the extension left. Enter or leaving the box acts on it, Esc drops it, and a refusal (the name is taken) brings the box back with what was typed.

- **Rename and move are `git mv` when git tracks the path**, or anything in it for a folder, so the commit records a rename rather than a delete and an add. Anything else is a plain rename. A change of case alone is allowed. Moving is the same call with the folder as the new parent: dragging a row onto a folder (a file row means the folder it is in, the empty space the root), Cut and Paste, or ⌘X / ⌘V with the tree focused. A folder held under the pointer for 700 ms opens.
- **Copy is plain file I/O**, never `git add`: Copy and Paste, Duplicate, or ⌥ while dropping. A taken name becomes `name copy.ext`, then `name copy 2.ext`.
- **Delete goes to the Trash** (the Recycle Bin on Windows) through the `trash` crate, on macOS by the file manager call rather than by scripting the Finder. It asks first. Before it runs, every file at or under the paths that git tracks or would list as untracked is saved through `throw_away_saved`, the same as a discard, so the history menu and the notice's Undo put them back; what git ignores is left to the Trash. A folder of more than 10,000 such files is not saved, only trashed. A tracked file deleted this way is an unstaged deletion, so Discard brings it back too. Tests call `fileops::delete` with `to_trash` off so the suite never fills the real Trash.
- **Files dropped in from the Finder or Explorer are copied in.** `dragDropEnabled` is off for the window (HTML drag and drop needs it off on Windows), so the drop is an ordinary HTML drop: folders are walked with `webkitGetAsEntry`, each top-level item gets a free name from `free_name`, and each file goes to `import_file` as base64. Over 100 MB is skipped.

Before anything under a path moves or goes, every open file is saved (`flushAll`) and the tabs under it are closed, asking first when one holds edits that could not be saved; after a rename or move they open again under the new names. Without that an autosave landing late would write the old name back.

File history, Blame, Add to .gitignore and Stop tracking are in a Git submenu, so the menu stays short; a folder's has Folder history there. Add to .gitignore offers the path anchored with a leading `/` (`/app/etc/env.php`), every file of its extension, and the folder it is in, with git's wildcard characters escaped (`ignoreRules.ts`); "Only on this machine" writes the first of those to `.git/info/exclude` in the common git directory instead. A rule does nothing for a file git tracks, so the notice after it offers Stop tracking, which is `git rm --cached` and leaves the file on disk.

A folder's menu stages, unstages and discards the changed files the status lists inside it, never the folder as a pathspec, so a discard saves each file for undo and leaves new files alone. Folder history is `git log` of the folder as a literal pathspec, without `--follow`, which means one file; its commits open in the graph.

The eye in the toolbar hides what git ignores, kept across restarts in `gitnoob.filesView`. It is also in ⋯ and on the menu of the empty space under the rows, with New file, New folder, Paste and Close all folders. There is no changed-files-only view on purpose: the right panel is that list.

## The search window

One window, three modes: inside files (⌘⇧F), file names (⌘⇧N, or ⌘E for the recent files) and symbols (⌘⌥O). Another mode's key or Tab switches mode and takes the text along. Fetch moved from ⌘⇧F to ⌘⌥F to make room. It is an `AppModal` with `palette` set: no title row, near the top, most of the window's height. The box, the mode switch and, for text, the option toggles share one row; ⌥C, ⌥W and ⌥R flip case, word and regex by `event.code`, because on a Mac ⌥ types ç, ∑ and ®. ⌥G and ⌥D flip the two source toggles below, in both inside files and file names; not ⌥I, which is a dead key on a Mac keyboard and would leave a ˆ waiting in the box. The toggles' tooltips name their keys, the hint line under the window lists them, the summary over the list says "with ignored files" or "with dependencies" while they are on, and a search that finds nothing offers to look in whichever of the two is off. The list and preview split is a `ResizeHandle` on the `search` edge in `usePanes.ts`. ← and → fold a file's hits under its heading, ⌘C copies path:line, and a click on a line in the preview opens it there. The preview marks every hit in the file and wraps its lines.

Hit lines in the list are coloured in their file's language (`snippetColours.ts`): each file's hit lines are parsed together once with the editor's Lezer grammar and painted with the same theme specs as inline styles, cached by file and text, plain until the grammar has loaded. A file opened from the window, a jump, the usages popup, or back and forward passes `reveal: 'switch'` to `openTab`, which brings the sidebar to the Files tree with the file revealed; opens from the right panel, a commit or a review leave Branches showing (and the tree, if it is on screen, only follows them with "Always select opened file" on).

The file name mode adds two shaped matches on top of the fuzzy one in `files.rs`: a query with a slash matches the starts of consecutive folders (`exact/make`), and capitals match the capitals of a name (`MECC` for MakeExactConnectionCommand). Either ranks above any fuzzy match. Symbols mode is `find_symbols` over the M5 symbol index: classes, interfaces, functions, methods, modules, types and macros, fuzzy on the name with the same capitals rule, and it opens at the definition.

`search_text` in `search.rs` walks the same cached path list as the finder, with `grep-searcher` and `grep-regex`, on a thread of its own. It never answers the call with results: it sends `search:hit` (one file's lines) and `search:done` events, each tagged with the request number the window sent. A newer request makes the running one stop at the next file, and the window drops any event that isn't for the request it is waiting on. Typing waits 120 ms before a search goes out. Results stop at 2,000 lines; the rest are only counted and shown as "N more". The window takes the hit events a frame at a time (`takeHits` buffers, `flushHits` puts them in, each file `markRaw`), draws 100 rows and adds the next 100 as the list is scrolled or arrowed near its end, and colours only the drawn rows: drawing all 2,000 made every keystroke, incoming event and hovered row redraw the whole list. Match ranges are in UTF-16 units, because that is what JavaScript indexes strings in. "Changed files only" searches what `store.status` would list, plus conflicted files.

The file name mode asks `find_files` with the recent and changed paths as `also`, so they come back whatever their score, and `findNames` in `useSearch.ts` ranks them recent, changed, the rest, then tests, then dependencies. `app/Tax.php:42` opens at line 42.

Two toggles per mode say which files count besides the project's: what git ignores (the eye) and the dependencies (the box). They are kept per repository in the browser's storage (`gitnoob.searchSources`). File names start with ignored files on, and dependencies on in a Magento shop only; inside files both start off. `files::ignored_files` is every file git ignores outside the root `vendor/` and `node_modules/` and build output anywhere (`BUILD_DIRS`: `node_modules`, `target`, `dist`, `.nuxt` and the like), so `app/etc/env.php`, `.env`, `generated/`, `var/`. It stops at 300,000, and files at most four levels deep are listed before any deeper one, so a cap that is reached never depends on thread timing or leaves out `env.php`. It and `dependency_files` are walked on first use (the window asks `search_prepare` when it opens, so typing does not wait) and kept (`kept_list`). After 60 seconds, or once the watcher saw a project file come or go (`forget` marks them stale), the old list is handed out while one thread walks again. A changed `.gitignore` or a rescan drops the ignored list (`forget_ignore_rules`), a change under `vendor/` the dependencies. Each list counts its drops and its ages. A walk stores what it found only if no drop came since it began, so a walk that started before the rules changed cannot put the old answer back; an age meanwhile stores it marked stale, so a tree that keeps changing (a `composer install`) still gets a list. A `.gitignore` inside an ignored folder drops nothing. A file committed inside `vendor/` (Magento's `vendor/.htaccess`) is a project file and is left out of the dependency list, so nothing is read twice. In the finder an ignored file is ranked among the project's with three quarters of its fuzzy score (`demoted`), so `generated/` and `pub/static/` copies come after the file they copy while `env.php` still beats a scatter of the same letters, and it carries a small "ignored" tag. The dependencies come after everything, with a limit of their own, so a good match in `vendor/` is listed even when the project fills its limit with poor ones.

Tests and dependencies are told apart by path, the same way on both sides (`files::is_test_path`, `pathKind.ts`): a `tests`, `test` (Magento's `Test/Unit`), `__tests__`, `spec` or `e2e` folder, or a test runner's name (`FooTest.php`, `.test.ts`, `.spec.js`, `_test.go`, `test_x.py`); a dependency is anything under the root `vendor/` or `node_modules/`. Both get a colour of their own and a tag in the search window and the usages popup, and sort after the project's files there, dependencies last.

⌘⇧F with a row selected in the Files tree (the tree focused, `treeFolder` in `useFileTree.ts`), or "Search in folder…" on a folder's menu, searches inside one folder only: `scope` in the options, a chip at the start of the box that its ✕ or Backspace in the empty box takes away. The folder is the selected one, or for a selected file `searchFolderOf` picks it: a file in `vendor/` or `node_modules/` searches its package (`vendor/magento/module-quote`, `node_modules/@vue/runtime-core`), a file git ignores the folder it is in, and any other file nothing, since the whole project has it already. Opening the window from anywhere else searches the project again. A folder picked this way is searched whole, whatever the toggles say: the chip says "all files", the two toggles are drawn faint, and their tooltips say why. `search::paths_to_search` builds the list from the folder as `files::resolve` gives it back (`vendor/..` is the root). A folder of the project gets what git ignores inside it as well (`app` brings `app/etc/env.php`), from the kept list of ignored files when it is complete, else by walking that folder (`files::ignored_under`, build output left out as the list leaves it out) while the list is built for next time. A folder in a dependency, the root `vendor/` itself included, or one whose contents git ignores (`files::folder_ignored`: the folder itself, or a made-up name inside it without a leading dot, so a `.*` rule does not count, since Magento's `/generated/*` leaves `generated` itself not ignored), is searched whole with no toggle needed: from the kept list when it is complete, else by walking just that folder (`files::files_under`, which stops when a newer search comes in) while the kept list is built on another thread for next time. Inside files the order is project files, then ignored ones, then dependencies, the tests of each after the rest, so tests only get what room the 2,000-line cap leaves.

It lists folders too (`folders: true`; the Files tree's filter leaves it off). The folders come from the cached file list, every folder a file sits in, worked out once per list in `folders_of`, and from `vendor/` and `node_modules/` only with "Include dependencies". A folder matches only when the query reaches into its own name, so `RMA` finds `app/code/Acme/RMA` and not the folders inside it; with a slash the last part has to start the folder's name. A folder named exactly what was typed, whatever the case (`rma` for `RMA/`, or `acme/rma`), ranks above every shaped tier; any other folder takes its place among the files by score. Folders never fill more than a sixth of the limit, the exact ones counted, shortest path first. A folder row shows the folder icon and a trailing `/`; ↵ or a click shows it in the Files tree (`revealInFiles`) instead of opening a tab, and the preview lists what is in it, one level down, through `list_dir`.

## The editor

File mode on a working-tree tab is a CodeMirror 6 editor (`FileEditor.vue`, extensions in `useCodeMirror.ts`). A commit's copy and a file that is gone keep the read-only `FileView`. Language packages are imported only when a file of that kind is opened, picked by extension, or by name for a file that has none of its own: `.env`, `.env.local`, `.env.example` and `production.env` take a small stream parser in `envLanguage.ts` (comments, `export`, the key, `=`, the value, `${VAR}` and `$VAR` outside single quotes), and Shiki's `dotenv` grammar in the diff and the read-only view; `.env.json` stays JSON. TOML has its own stream parser too (`tomlLanguage.ts`: tables, dotted and quoted keys, every kind of string and number, dates, arrays and inline tables over several lines), and so do Dockerfiles (`dockerfileLanguage.ts`: instructions in any case, `--flags`, `AS` stage names, `KEY=value` pairs, `$VAR`, the JSON form, `\` continuations with comments inside them, and heredocs); `Dockerfile`, `Dockerfile.prod`, `api.dockerfile` and `Containerfile` all take it, and Shiki's `docker` grammar in the diff. Lock files are named for their tool and written in different languages, so `LOCK_FILES` in `useCodeMirror.ts` and `BY_NAME` in `useHighlight.ts` say which: `Cargo.lock`, `poetry.lock` and `uv.lock` are TOML, `composer.lock` and `flake.lock` JSON, `yarn.lock` YAML. Syntax colours come from the active Shiki theme's rules, so the editor and the diff agree; the chrome comes from the CSS variables.

I set it up to read like PhpStorm rather than like a text box. The pieces, all in `basics()` so the search window's preview has them too:

- **Font and rows.** Code is set in JetBrains Mono, bundled with `@fontsource-variable/jetbrains-mono` (OFL, licence in `licenses/`) and loaded in `nuxt.config.ts` the way Inter is; Fira Code ships too. Every view of code reads `--code-font` and `--code-ligatures`, which `useCodeFont.ts` sets on the root from Settings → Editor (`code_font`: `jetbrains-mono`, `fira-code`, `system` or the name of an installed font, cut to letters, digits, spaces and `._-` before it goes into a style; `code_ligatures`, off by default). A row is 1.35 times the font (`CODE_ROW_FACTOR` in `useCode.ts`, 16 px at 12), down from 1.5; the diff, the conflict resolver and the read-only view read the same `codeRow()` and `--code-row`, so they stay lined up with each other.
- **Gutter.** Numbers (the caret's brighter), the change bars, the fold chevrons, then a hairline. The chevrons (`folding()` in `editorLook.ts`) show while the pointer is over the gutter and always beside a folded block; a fold is a `⋯` pill that unfolds on a click. The gutter is `Prec.low` so the chevrons come after the bars.
- **Indent guides** (`indentGuides`): a faint line per indent level, drawn as background layers on the lines on screen (longhands only, so the current line's colour survives), blank lines taking the shallower neighbour's depth. The block the caret is in (`activeGuide`) is a little stronger.
- **Occurrences** (`nameOccurrences`): 120 ms after the caret settles on a name, every whole-word use of it that is not in a string or comment gets a soft `--info` tint; a selected word gets `highlightSelectionMatches` (whole words, outlined in the accent). Neither looks like a find hit, which stays amber and outlined.
- **Brackets, whitespace, caret.** The matching bracket is filled with the accent, an unmatched one is red. Trailing whitespace is always a faint red wash; `show_whitespace` adds a dot per space and a line per tab. The caret is 2px and blinks once a second; selections have rounded corners; the current line stays faintly marked when the editor is not focused. `scrollPastEnd` lets the last line come up to the top.
- **Sticky lines** (`editorStructure.ts`): the headers of the classes, functions and methods scrolled past stay pinned over the top of the code, at most four, innermost kept, coloured with the editor's own highlighter and numbered. `stickyScopes` asks the syntax tree which blocks the first line in view is inside, then asks again of the first line the pinned rows leave showing; a block lets go when its last line reaches the row it would be pinned on. A click puts the caret on that header. The node names are the union of every grammar's (`SCOPE_NODES`); HTML elements, CSS rules and multi-line JSON/YAML keys count too. In Rust an `impl` block reads as written (`impl Display for Money`), a `macro_rules!` as `square!`, and a function in an `impl` or a trait is a method even with attributes over it (Rust wraps those in an `AttributeItem`).
- **Breadcrumbs**: the bar under a tab's editor shows the named blocks around the caret (`crumbsAt`), with the same letter badges the completion list uses. A callback takes the name of the call it is handed to (`describe('totals')`), a function assigned to a variable takes the variable's. A click goes to the header.
- **The strip** beside the editor is `ChangeRuler.vue`, drawn by the editor itself now (in the tab and in the search preview) from `editorRuler.ts`: the change bars, the find box's matches (the current one wider), the other uses of the name at the caret, and the caret as a thin line. Marks are placed by the view's own line heights, and against the height of the document (`extent`), not of what scrolls, since `scrollPastEnd` leaves room under the last line.
- **Hover**: resting the pointer on a name for 650 ms asks `quick_info` (`symbols.rs`), which finds the definition the way ⌘-click does (`symbol_at`, then `definitions`, preferring one in the same file) and returns its header up to the opening brace and the doc comment over it (past attributes and decorators; `/** */`, `///`, `//`, `#`, or a Python docstring), markers stripped. `quickInfo.ts` colours the header by parsing it as a fragment of the file's language and lays `@param` and friends out as rows; the footer opens the definition. Docs are read as the Markdown Rust and TypeScript write them in: `code`, `# Headings` (Rust), lists, and fenced blocks coloured in the file's language, with rustdoc's hidden `# ` lines left out. Rust goes through `rustnav::quick_info` first (see Rust below), which also gives a `container` line (`laravel::config::database`) and puts the `impl` header over a method's signature. Go goes through `gonav::quick_info` the same way. On a local variable or parameter the hover says its type, as far as the code declares it: `var rows []web.Row` in Go, `let total: Money` in Rust (on the `let` itself too), `User $user` in PHP (through `deps::php_variable_at`, the same walk as ⌘-click, `@var` included) and `const cart: Cart` in a script (`complete::script_variable_at`); when the type is not known it shows the line that brings the variable in. Not in a commit's copy, a dependency (except a Rust crate's or Go module's source, which resolve their own names) or the preview.
- **Colours.** `SCOPES` in `useCodeMirror.ts` maps lezer tags to TextMate scopes, first match in the active Shiki theme wins; a scope written `=meta.function-call` only counts when the theme names it exactly, so a theme's catch-all `variable` rule does not paint every call. What the grammars cannot tell apart is worked out in `editorSemantics.ts` from the tree and laid over the visible lines as decorations at `Prec.lowest` (inside the grammar's spans, so theirs is the colour that shows): parameters and their uses (by the enclosing function's parameter list, PHP, JS/TS and Python), `$this` and `self::`/`static::`/`parent::` as `variable.language`, `ALL_CAPS` names, class constants and enum cases as constants, `Foo::`, `new Foo`, `extends`/`implements` and attributes as classes, Vue directives as attribute names, and in a `/** */` comment the `@tags` (as VS Code paints JSDoc and PHPDoc), the type after `@param`/`@var`/`@return` and the parameter name. Each has its own entry in `SCOPES`; a theme with no colour for one leaves the token as the grammar coloured it. Calls and definitions differ only where the theme has call scopes.

  Rust gets RustRover's distinctions. What the tree alone says is added to `@codemirror/lang-rust`'s own highlighting in `rustLanguage.ts` (`styleTags`), so sticky lines and the hover have it too: `Type::func(` and `module::func(` are calls, path segments before `::` are modules, `#[name]` and `#[a::name]` attributes, `'a` lifetimes, `T` in `<T: Bound>` a generic parameter, variants, `const` and `static` names and parameters where they are declared, and `self`, `Self`, `crate` and `super` all the language's own. What needs the text is in `rustMarks` in `editorSemantics.ts`: capitalised path segments and `use` names as types, `ALL_CAPS` as constants, `Some`/`None`/`Ok`/`Err` and `Shape::Circle` as variants, a generic parameter where it is used, primitives, parameters where they are used, `#[`/`]`, the derives in `derive(…)`, `?`, the `{}`/`{name:?}` placeholders in the first string of `println!`, `format!`, `write!`, `log`'s and `anyhow`'s macros (not `{{`), and in `///` and `//!` comments the `code`, `# Headings` and fenced lines. A module the theme would paint the same colour as a type (One Dark's `entity.name.namespace` is its type yellow) takes the text colour instead, as RustRover leaves modules plain.
- **Editing keys** (`editorCommands.ts`): several carets (`allowMultipleSelections`; ⌥-click adds a caret or takes one away, ⌥-drag selects a block column by column, with a crosshair while ⌥ is held), select next occurrence, let go of the last one, select every occurrence, grow and shrink the selection by the syntax tree (a stack of where it grew from, cleared by any other move), move lines, duplicate the line or the selection, delete the line, line and block comments, fold (from anywhere inside the block, not only its first line), unfold, fold all, unfold all. They are rows in the "In the editor" group of `SHORTCUTS`, so the Shortcuts page lists them and can move them; `editorBindings()` turns `keysFor()` into CodeMirror's spelling and the editor rebuilds its keymap when one moves. Home and ⌘← were already PhpStorm's smart home in CodeMirror. Autocomplete and closing brackets are unchanged; tags close themselves where the language package does it already (HTML, Vue, XML, JSX, a `.phtml`).

The keys, where PhpStorm's clash with the app's: ⌥↑/↓ stay next and previous change, so growing the selection is ⌃W / ⌃⇧W on a Mac and Alt+Shift+→ / ← elsewhere (Ctrl+W closes the tab there). ⌘D stays Diff and File, so duplicate is ⌘⇧D. ⌘+ and ⌘− stay the code size, so folding is ⌘⌥[ and ⌘⌥] (Ctrl+Shift+[ and ] elsewhere), all of them with ⇧ on a Mac (Ctrl+Alt+[ and ] elsewhere). Select next occurrence is ⌃G on a Mac, as in PhpStorm, and Alt+J elsewhere, where Ctrl+G goes to a line; select all is ⌃⌘G / Ctrl+Alt+Shift+J. Move line is ⇧⌥↑/↓ (CodeMirror's copy-line there is overridden), delete line ⌘⌫ on a Mac and Ctrl+Shift+K elsewhere, line comment ⌘/, block comment ⌘⌥/ (Ctrl+Shift+/ elsewhere).

In the GPUI app these keys are in `src/editor_keys.rs` (plain functions on text and selections, with the tests) and bound in `src/shortcuts.rs` in the context `FileEditor > Input`. It has duplicate (⌘D), delete line, move line, line comment and the occurrence keys; ⌥J is select next on a Mac too, and Diff and File moved to ⌘⇧D. Growing the selection, block comments and the fold keys are not there yet.

The read-only `FileView` is not CodeMirror. It takes the same font, row height and gutter spacing, the same hairline before the code, and the same indent guides (from `detectIndent`); it has no folding, sticky lines or occurrences.

Saving is plain file I/O in `edit.rs`, not a git command. `read_file` hands back the text with a sha256 of the bytes on disk, the line ending, and whether there was a BOM. `write_file` takes the hash the editor last saw and refuses with an error starting `Conflict` if the file no longer has it, so nothing written by another program in the meantime is lost. The write goes to a temp file next to the original and is renamed over it, keeping the permissions. CRLF is put back if the file was CRLF, the BOM is put back, and a missing final newline stays missing, byte for byte. A file that mixes CRLF and LF, or has a lone `\r`, opens read-only (`endings`): the editor only knows `\n`, so there is no way to write it back without changing lines nobody touched, and `write_file` refuses it too. A file deleted under the editor and kept is written again with the endings and BOM it had. A binary, LFS-pointer, non-UTF-8 or over-2 MB file opens read-only with a note saying why. Every path goes through `files::resolve`.

The bar over an open file is decided by one pure function, `headerState` in `fileHeader.ts`, from the file (read-only reason, ignored, missing), its status entries and the tab. A tracked file with no changes gets no counts, no Stage or Discard and no Diff to switch to (Tab and ⌘D do nothing); it gets History, Blame, Find, Reveal in Files and a ⋯ menu instead. Stage and Unstage follow the status: all staged is Unstage only, partly staged is both. An untracked file says "new" and has Add and Delete (the right panel's question asks first); an ignored one says "ignored", asked once with `path_ignored`, and has no git buttons. Saving and saved are not said in the bar (the tab's dot and the panel's M say it); only a failed save ("Not saved", the error in its tooltip) and "Changed on disk" show, as a warning chip. The path is a breadcrumb whose folders reveal in the Files tree; in File mode the bar also shows Ln:Col (click to go to a line), LF or CRLF, UTF-8 or UTF-8 BOM, and the language. Under 760 px wide the quieter tools fold into ⋯. ⌘S outside the editor only stages a file the status lists.

Indentation is worked out per file in `indentation.ts` and set as CodeMirror's `indentUnit` and `tabSize` (left at CodeMirror's default of two, a four-space PHP file got six spaces on a new line inside a method). First a per-file override picked from the header's "Spaces: 4" / "Tabs" chip, then `.editorconfig` (`editorconfig.rs`: `indent_style`, `indent_size`, `tab_width`, globs, `root = true`, read from the file's folder up to the work tree through `files::resolve`), then the file's own leading whitespace (the commonest step between indented lines), then Settings → Editor when it says Spaces or Tabs, then the language's custom. Tab and ⇧Tab indent and dedent by the unit in the editor.

When it saves: 800 ms after the last keystroke, when the editor loses focus, when the tab is left, on ⌘S, and when the window closes. One save runs at a time; the one a tab leaves behind waits for the save under way and starts from the hash it left. Edits whose save was refused are kept in `drafts` and come back with the tab. Drafts and save states are kept per repository and tab (`editKey`), and every read and write names its repository (`invokeAt`), so a save that lands after a project switch still goes to the right one.

Nothing unsaved goes quietly. Closing a tab whose edits are in conflict or failed to save asks first (`closeTabsSafely`). Closing the window, ⌘Q, the Dock's Quit, logout and installing an update all go through `prepareToQuit` (`useQuit.ts`, `quit.rs`): everything is saved, and if anything cannot be, it asks. On macOS the menu bar is built in `lib.rs` so Quit is ours, and `applicationShouldTerminate:` is added to tao's app delegate for the Dock, logout and shutdown. The backend only hands a quit to the page while the page has said it is listening (`quit_ready`) and holds edits not on disk (`quit_guard`); with nothing unsaved, or a blank window, the app just quits and a logout goes on. A page that does not acknowledge within ten seconds is taken to be gone, so nothing can keep the app from quitting.

When the watcher reports a change, the editor reads the file again and compares hashes. Its own save has the hash it already knows, so it is ignored. A change with nothing typed is taken quietly, caret and scroll kept. A change while there are unsaved edits shows "Changed on disk" with Keep mine, Take theirs and Compare; Compare is the conflict resolver's grid (`CompareDialog.vue`) over your text and the disk's.

The change bars in the gutter come from `head_file_diff`, the file against the last commit with staged and unstaged changes together. They are drawn as the old file view drew them and as the strip beside the editor does: green (`--green`) where a line is new, the accent where one was rewritten, and a grey dot on the seam where lines were deleted. A run of lines is one 3px bar, rounded only at its ends, and hovering any line of it lights the whole run. Clicking one opens a card under that change (`ChangeCard.vue`, the logic in `changeCard.ts`) with the lines as they were, in the editor's colours on the diff's red, the changed words picked out. From the card: Revert puts the old lines back as one editor transaction (so ⌘Z and the autosave handle it, and no git command runs), Stage this change finds the same lines in the unstaged diff by their line numbers and goes through `apply_hunk`, Copy old text, and Show in Diff, which is what a click on a bar used to do. The card reads against HEAD like the bars, so on a partly staged file it shows what was there at the last commit, and Stage only moves what is still unstaged in those lines. It closes on Esc, a click outside, or when its change is gone from the next read of the hunks; ⌥↓ / ⌥↑ move it while it is open. A read-only file gets the card without Revert and Stage. ⌥↓ / ⌥↑ step between changes, ⌘G goes to a line, ⌘F is the existing find bar. The editor's own keymap leaves out CodeMirror's move-line (⌥↑/↓; moving a line is ⇧⌥↑/↓ here) and ⌘[ / ⌘], which are back and forward. Shortcuts marked `editor: true` in `useShortcuts.ts` still fire with the caret in the editor; every other one is left to the editor, so ⌘Z there is the editor's undo, not git's.

Blame is a gutter column left of the line numbers (`blameGutter` in `useCodeMirror.ts`), turned on and off from the bar's Users button or by right-clicking the numbers ("Annotate with Git Blame", "Close Annotations"); both flip `diffMode.blame`, and `FileView` has the same column and menu for a commit's copy. `blame_file` (`blame.rs`) blames the committed file with libgit2 and then, for the working tree, the bytes on disk on top of it (`blame_buffer`), so the runs number the lines you see and uncommitted lines come back with the zero id. The first line of each run shows the date and the author, the run gets a bar in the author's colour and a faint wash of it, older commits fade, and hovering shows the author, address, date and time, hash and subject; a click opens `BlamePopover.vue` beside the entry (author, avatar, address, date and time, hash, the whole message read with `commit_detail`, and Show this file's change, Show in graph, Copy hash); it closes on Esc (focus goes back to the editor), a click outside, a scroll or another file. A click on an uncommitted line does nothing. A right-click copies the hash or shows the commit in the graph. The answer for each line is a point in a `RangeSet` at the line's start, mapped through every edit: lines outside the change keep theirs, a line that still reads the same at either edge of the change keeps its own, and every other line in it becomes "Not committed yet", so the column never names the author of a line that was replaced. Markers are made for the lines on screen only. The runs are read again on every status change (save, commit, checkout); runs that arrive while there are unsaved edits are matched against the saved text first. Only the latest read is shown (reads overlap and can finish out of order), an answer whose line count does not match the saved text is for a copy saved over since and is ignored while the column has a mapped answer, and a line no run reaches is "Not committed yet" rather than blank. The closed column is `width: 0` rather than `display: none`, which CodeMirror's `.cm-gutter { display: flex !important }` overrides.

## Images

An image file (png, jpg, gif, webp, avif, bmp, ico, svg) is drawn, not read as text. `image_read` in `image.rs` returns its bytes, base64, from the work tree (through `files::resolve`) or from a blob in the index, HEAD, a commit or that commit's parent (libgit2), with a type sniffed from the bytes; the extension only decides whether to ask. Anything over 30 MB is measured and not sent, and an LFS pointer comes back as one, so the viewer shows the existing LFS page. The window turns the bytes into a Blob URL, revoked when the view goes, and only ever draws it through `<img>`, so an SVG's scripts never run; that is why the CSP's `img-src` has `blob:`. File mode is `ImageView.vue` (fit, 100%, zoom by button, ⌘+/⌘−/⌘0, wheel or pinch, drag to pan, the size and type in the header), read again when the watcher sees the work tree change. Diff mode is `ImageDiff.vue`, before and after side by side or as an onion skin: the index against the disk on the unstaged side, HEAD against the index on the staged one, the parent against the commit on a commit tab. An SVG has a Source switch that opens its text in the editor. The search window's preview shows an image small and fitted.

## Code navigation and unused code

`symbols.rs` parses every file in PHP, TypeScript/JavaScript (and the `<script>` blocks of `.vue` files), Rust, Python and Go with tree-sitter, and runs each grammar's own tags query over it to get definitions and references. The tags query goes by name. For PHP and TypeScript, `receivers.rs` walks the same tree once more for what the receiver of each method call is: `$this`, `self::`, `static::` and `parent::`, `Foo::m()`, `(new Foo)->m()`, a variable assigned `new Foo`, `app(Foo::class)`, `resolve(Foo::class)` or `Foo::make()`, a parameter, promoted or typed property, or `@var` docblock; in TypeScript `this.`, `super.`, `Foo.`, `new Foo()`, and typed parameters, variables and fields. `use` and `import` aliases are undone, and what each class extends, implements or uses as a trait is kept, so the receiver is stored on each reference at index time. A method's usages are then definite (the receiver is its class, or one above or below it), possible (receiver unknown, such as an untyped `$x->handle()`), or not its usages at all (another class). Python stays by name; Rust and Go have resolvers of their own for ⌘-click, the hover and completion (see Rust and Go below), and their index stays by name. A reference also has a shape (`foo()`, `$x->foo()`, `Foo::foo()`, a type), so a method call looks for methods and a function call for functions. The grammars are C compiled by `cc`, so nothing has to be installed on any platform. Keep `tree-sitter` and the grammar crates on versions that share `tree-sitter-language`.

The index is in memory, one per work tree. `open_repo` starts building it on a thread of its own, the watcher hands it the files that changed, and anything ignored or over 1 MB is left out. So are dependencies and build output even when git does not ignore them (`symbols::generated`: `vendor/`, `node_modules/`, `dist/`, `.output/`, `.nuxt/`, a top-level `storage/` and `storage/framework/`, `bootstrap/cache/`, `public/build/`). A command that needs it before it is built waits for it.

What the framework calls is counted by how its class is used, not by its name: `handle` on a command, job, listener or middleware, `__invoke`, `__construct` and lifecycle hooks on a class count `Foo::class`, `new Foo`, `Foo::dispatch(`, type hints and calls on the class from elsewhere; an artisan command also counts its `$signature` name in `Artisan::call`, `$this->call`, `$this->artisan` and `->command(...)` strings. A controller action counts the uses of its controller and the routes in the `[Controller::class, 'action']` form that name it. A `#[tauri::command]` counts the front end's `invoke('name')` calls. The lens reads "2 uses of ExportAnalyticsCommand", "called by the framework · 2 references", or with none, "called by the framework".

The commands: `symbol_at(path, offset, text)` says what name is at a UTF-16 offset, in the editor's text when it is ahead of the disk. `definitions(name, path, shape)` lists places in files of the same language, and `usages(name, path, kind, line)` lists a definition's usages split into `definite` and `possible`. `unused_in(path, text)` says what to gray out and `usage_counts(path, text)` puts "3 usages" over definitions, with possible ones muted after it ("2 usages · 50 possible"; Settings → Behaviour turns those off). ⌘-click and ⌘J go through `jumpFrom` in `useSymbols.ts`: on a reference to the definition, on a definition to the usages (a notice for none, a jump for one definite, otherwise the popup: definite first, changed files first, tests after the rest and dependencies last in each group, then a folded "Possible (n)" group). Graying out does not use the split: any reference by name keeps a definition alive.

Graying out is careful on purpose, because a wrong gray tells someone to delete code that runs:

- A function or method is only marked when its name appears nowhere else in the repository's text. The last check is `search::count_word`, the text search over every file git does not ignore, in any language, strings included.
- Only private functions and methods, and local variables, are dimmed. Public and exported ones get a dotted underline, since something outside the repository may call them.
- Entry points are never marked: constructors and magic methods, controller actions, `handle()` and the framework's other hooks, protected methods, public methods of a class that extends or implements something, Vue lifecycle hooks, `main`, anything with an attribute such as `#[test]` or `#[tauri::command]`, trait implementations, and every file under a tests folder.
- A local variable is dimmed when its name appears once in the function that declares it. A function that can read variables by name (`compact`, `extract`, `$$`, `eval`, an `include`) is left alone.
- Unused code on lines added since the branch left main, or not committed yet, gets a "new · 0 usages" badge (`diff::branch_added_lines`).

`cargo test --test repo -- --ignored own_source --nocapture` prints what would be grayed out in this repository's own source.

Commit tabs still use the read-only `FileView`, not CodeMirror, so ⌘-click and the counts are only in working-tree files.

### Definitions in dependencies

`vendor/` and `node_modules/` stay out of the index, the counts and the dimming. ⌘-click reaches them anyway, through `deps.rs`, which works a name out on demand the way the language does. `jumpFrom` asks `dependency_definition(path, offset, text)` first in PHP, TypeScript and JavaScript files, and falls back to the index when it says nothing.

The PHP side is meant to be reused, by autocomplete among others:

- `deps::php_imports(text) -> PhpImports`: the file's namespace and its class imports (plain, aliased, grouped; not `use function` or `use const`). `PhpImports::qualify(written)` turns a class name as written into its fully qualified name.
- `deps::resolve_class(root, fqn) -> Option<String>`: the file a class is in, relative to the work tree. Composer's `vendor/composer/autoload_classmap.php`, then `autoload_psr4.php` and `autoload_psr0.php`, read as PHP arrays, then `composer.json`'s own `psr-4` for a checkout with nothing installed. The maps are read on the first call and kept per work tree until one of those files changes.
- `deps::class_members(root, path, fqn) -> Vec<Member>`: a class's methods, constants, properties (promoted constructor parameters included) and enum cases, `{ name, kind, static, visibility, line, column, class, path, doc, signature, summary }`, its own first and then what it gets from traits, its parent and its interfaces, up to ten levels, each name once. `doc` marks a `@method` docblock tag rather than a declaration. `signature` is `(int $id): User` as written, `summary` the docblock's first line, and the member also carries the class it returns or holds, for chains.

Parsed classes are kept by path and the hash of the text they came from, so asking again after a keystroke parses nothing new. A class Composer does not map (a project with no `composer.json` autoload) is looked up by its short name in the symbol index and matched on its fully qualified name; ⌘-click on such a class name is still left to the index.

A member called on a Laravel facade that the facade does not declare is followed to the class `getFacadeAccessor` names as `X::class`, then the type its `@method` tag returns, then its `@see`. If none of those has it, the click lands on the facade and a notice says the method is on the class it resolves to.

Receivers other than `$this->`, `self::`, `static::`, `parent::` and `Foo::` go through `php_type`, which follows what the code declares and nothing else: a typed parameter, a typed, promoted or `@var` property, `new Foo`, `app(Foo::class)`, a variable's last assignment before the use in the same function (closures look through `use`, arrow functions at the function around them), and each call of a chain by its method's return type. A return type is the declared one (`: Foo`, `?Foo`, the first class of a union) or `@return Foo`; `static`, `self` and `$this` keep the class the call was made on, and a facade's `@method static Foo bar()` tag gives `Foo`. Short names are qualified with the `use` lines and namespace of the file that declares the method, vendor files included. A chain stops after eight steps, and any step it cannot work out stops it: `Http::acceptJson()->withToken($t)` lands on `PendingRequest::withToken`, `$x->foo()->bar()` with an untyped `$x` is left to the index.

When neither this nor the index finds a method, ⌘-click says "Couldn't work out which class X belongs to" and, when classes the file imports have a method of that name (facades followed), lists them to pick from (`member_candidates`). In TypeScript the same chain walk (`complete::script_member_definition`) follows declared return types on project classes and on classes and interfaces in `.d.ts` files reached through imports.

In scripts, a name imported from a bare specifier goes through `node_modules` (from the file's folder up to the root): the package's `types` or `typings`, its `exports` (`types`, then `import`, `default`, `require`), then `main`, with a `.d.ts` beside a `.js` preferred and `@types/` used when the package has no types. The export is found in that file, following one `export … from` or `export * from`. Rust crates are followed into cargo's registry: see Rust below.

Every path goes through `files::resolve`, so a dependency linked out of the work tree is refused. A link that stays inside, such as a Composer path repository, is followed. `read_file` marks a file in a git-ignored `vendor` or `node_modules` folder `readonly: "dependency"`, and `write_file` refuses it. The header shows a "vendor" badge and no git buttons. Both modes of the search window have a dependencies toggle: `find_files(…, dependencies)` and `search_text` then walk those two folders as well (`files::dependency_files`, on first use only) and rank them after every project file (see the search window above).

### Rust

`rustnav.rs` reads a name the way the compiler finds it, as far as the code says it plainly, and `cargo.rs` knows which crates there are and where their source is. `jumpFrom` asks `rust_definition(path, offset, text)` for every `.rs` file, beside `symbol_at`; when it answers nothing (a definition's own name, or something it cannot follow) the index by name takes over as before.

- **Modules.** `mod foo;` is `foo.rs` or `foo/mod.rs` next to its parent's folder, or its `#[path]`; `mod foo { }` is the block. A file's own module path is worked out upward: its parent is whichever of `mod.rs`, `lib.rs`, `main.rs` or `../dir.rs` declares `mod name`, up to a crate root (the package's `lib`, its bins, `tests/*.rs`, `examples/*.rs`, `build.rs`). A file nothing declares yet takes the module its place says, in the crate above it.
- **Paths.** `crate::`, `self::`, `super::`, the module's own items, its `use` lines (nested groups, `as`, `self` in a group, `*` globs, `pub use` re-exports, which are followed to wherever they lead), `use` lines and items inside the function around the spot, `extern crate`, the crate's dependencies by the name its code uses, and the standard prelude (`Option`, `Some`, `Vec`, `String`, …, mapped onto `core`/`alloc` paths). An exported `macro_rules!` is at its crate's root wherever it is written; a proc-macro crate's `#[proc_macro_derive(Name)]` function is found by the derive's name.
- **Types.** A value's type is only what the code declares: a parameter's type, `let x: T`, `T { }`, `T::new(..)` and other calls by their declared return type (`-> Self`, `&mut Self` keep the type they were called on, so `database.add_connection(..).apply_env(..)` follows), `Some(x)`/`Ok(x)` by what is passed, `?` and `unwrap()`/`expect()` on `Result` and `Option`, a field's type (with the struct's type arguments put in), `T` in `impl<T> Option<T>` replaced by the receiver's argument, `self` in an `impl`, `if let Some(x)`, `match` arms and `for x in &items` through `Option`/`Vec`. A generic parameter, `impl Trait` and `dyn Trait` stand for their bounds. `Box`, `Rc`, `Arc` and the other wrappers are seen through. Anything else is unknown.
- **Members.** `Type::f` and `value.f()` look in the `impl` blocks of the type: its own file first, then every file of its crate, then the workspace's crates (a trait implemented for it there), each block's type checked by resolving it. A trait method the block does not write comes from the trait. A method that resolves to a trait's declaration (on `impl Speak`, a `T: Speak`) lists the trait's declaration and every implementation in the workspace and the trait's crate, in the usages popup. Fields work in `x.field`, `S { field: .. }` and patterns; variants in `E::A`.
- **Crates.** Every `Cargo.toml` with a `[package]` in the work tree is a local crate, in a `[workspace]` or not; `other_crate::x` goes to the member whose package name, hyphens as underscores, it is (a path dependency, `workspace = true`, or just a sibling). Dependencies are read from cargo's own folders, never by running cargo or the network: `$CARGO_HOME` (else `~/.cargo`) `registry/src/*/<name>-<version>/` with the version the nearest `Cargo.lock` names (the depending package's lock entry decides between several), the newest unpacked copy without a lock, `git/checkouts/*/<rev>/` for a git dependency, `path =` for a path dependency, and `std`, `core`, `alloc`, `proc_macro` from the `rust-src` component (`$RUST_SRC_PATH`, a rustup toolchain's `lib/rustlib/src/rust/library`, or `rustc --print sysroot` with a two-second limit). A crate that is declared but not on disk gets a notice instead of a wrong jump ("not on this machine yet: a `cargo build` or `cargo fetch` downloads it", or `rustup component add rust-src`).
- **Paths outside the work tree.** The window opens a crate's source as `~cargo/<label>/<file>`: `serde-1.0.219`, `tokio-abc1234` for a git checkout, `foo-path` for a path dependency outside the tree, `rust-core` for the standard library. `files::resolve` hands such a path to `cargo::resolve_virtual`, which only accepts a label the work tree's manifests and lock files lead to and a file inside that crate (`..` refused), so nothing else can be read through it. `deps::is_dependency` says yes to them, so they open read-only with a "crate" badge and `write_file` refuses them; `pathKind.ts` ranks them with `vendor/`. The file finder's dependencies toggle lists their files (`files::dependency_files` adds `cargo::dependency_sources`, at most 20,000 per crate, sorted after `vendor/` and `node_modules/`). The search inside files gets the same list but reads each path with `root.join` in `search::searchable`, so until that resolves `~cargo/` paths through `files::resolve` it skips them. ⌘-click and the hover work inside them too.
- **Speed.** A file is parsed once and kept until its size or time changes; a crate's list of `impl` blocks and macros is read the first time something needs it (for a registry crate, once), and every lookup has a budget, so a glob cycle cannot hang a click. On a copy of this repository's own source, in a debug build, the first click into the `tree-sitter` crate took 150 to 500 ms and later ones about 20 ms.
- **Usages.** The popup for a Rust function or method asks each call by its name (up to 120 of them, `RUST_CHECKED_USAGES` in `symbols.rs`) where it goes: a call that lands on the definition is a usage, one that lands elsewhere (`ConnectionConfig::new` for `Greeter::new`) is dropped, and `x.foo()` or `T::foo()` that cannot be followed is possible; a bare `foo()` that cannot be followed stays a usage, as it was by name. The counts over definitions and the dimming stay by name.

Completion in a `.rs` file: after `.` the fields and methods (not associated functions) of the receiver's type, trait methods marked as from the trait; after `::` a module's items and public re-exports, an enum's variants, a type's associated functions and constants, a trait's methods. While a word is typed, `complete_symbols` is given the text and the caret, and the names in scope come first: locals and parameters, the module's items and `use` names, the crates it can name and the prelude, then the index's names. Picking a workspace type or function from another module adds its `use crate::a::Name;` (or `other_crate::…`) line, in order among the file's `use` lines (`rustnav::import`), unless it is in scope already. Keywords, the common macros and snippets (`fn`, `impl … for`, `match`, `if let Some`, `#[derive]`, a test module) come from `RUST_COMPLETIONS` in `rustLanguage.ts`. The symbol search lists a method as `Type::method`, matched that way too, and a function in an inline `mod x { }` is a function, not a method.

What it does not do: macro expansion (items a macro writes, such as `cfg_if!` blocks in `std`, are invisible), trait resolution beyond the bounds written down, blanket impls, closures' types, iterator chains (`.iter().map(…)`), `Deref` impls other than the standard wrappers, and visibility beyond `pub` or not (completion hides what is private to another module; ⌘-click goes there anyway).

### Go

`gonav.rs` reads a Go name the way the compiler finds it, and `gomod.rs` knows which modules there are and where their source is. `jumpFrom` asks `go_definition(path, offset, text)` for every `.go` file; nothing back leaves it to the index.

- **Scopes.** A function's parameters, receiver and named results, `:=`, `var`, `const` and `type` above the spot in each block around it, `if`/`for`/`switch` initialisers, `range` variables, `case v := <-ch`, a type switch's variable (with the case's type), a method's receiver's type parameters; then the package (every `.go` file in the folder, `_test.go` only from a test, one per name with the file for this OS first), the imports, dot imports, and the universe (`$GOROOT/src/builtin/builtin.go`, so `len` and `error` open their docs).
- **Packages.** An import's name is its alias, or the package clause of the folder it resolves to (guessed from the path first: `yaml.v3`, `go-redis/v9`). An import path goes to the module's own folders, another `go.mod` in the work tree, a `replace` (to a folder or another version), `vendor/`, the module cache at the version `go.mod` requires (`$GOMODCACHE`, `$GOPATH/pkg/mod` or `~/go/pkg/mod`, capitals as `!c`), or `$GOROOT/src` (else `go env GOROOT`, two seconds, else the usual install folders). ⌘-click on an import path or a package name opens the package (`doc.go`, the file named after it, or the one with the package doc). A required module that is not downloaded gets a notice (`go mod download`).
- **Types.** A value's type is what the code declares: a parameter's or variable's type, `T{}`, `&T{}`, `new(T)` and `new(expr)`, `make`, `append`, conversions, `x.(T)`, an index into a slice or map, a receive, `range` over a slice, map, channel or string, and a call's declared results. Type parameters are put in from written type arguments (`Related[models.TimeEntry](…)`) or worked out from the arguments (`*Factory[M]` against `*Factory[User]`, a function literal's result), and a generic type's methods see their receiver's arguments, so `Get()` on a `*Builder[TimeEntry]` gives `[]TimeEntry`. Named function types (`type Handler func(…) *Response`) are called through.
- **Members.** `x.Name` looks in the methods declared on the type anywhere in its package, then its struct's fields, then what its embedded fields promote, or an interface's methods and what it embeds; `type X Y` has Y's fields but not its methods. A struct literal's keys are its fields, elided element types included.
- **Go 1.27's generic methods** (`func (r *Request) Validate[T any]() (T, error)`) are more than the tree-sitter grammar reads. `blank_method_type_params` blanks the bracket list out (same length, so offsets hold) in the copy the parser sees and keeps the names by the method's position; `r.Validate[Form]()`, which parses as an index, is read as the type argument. The grammar also reads `f[T](x)` as a conversion to a generic type; when `f` is a function it is taken as the call.
- **Paths outside the work tree.** A package's source opens as `~go/<module>@<version>/<file>`, `~go/std/<file>` for the standard library and `~go/<module>@local/…` for a `replace` to a folder outside the tree. `gomod::resolve_virtual` only reads inside the module cache, `GOROOT/src` or such a `replace` (`..` refused); they open read-only with a "module" or "std" badge, and the file finder's dependencies toggle lists the required modules' files.

The hover shows a declaration's header (a struct or interface whole when it is short), its doc comment (the `//` lines over it, over the `type`/`var` keyword when it is the only spec, or a field's trailing comment), and where it lives (`go.laravel.com/web`, `models.User` for a method or field). The doc is read as Go writes it: indented lines are code, `[Name]` links are code in the line. Completion after `x.` lists the type's fields and methods (promoted ones marked as inherited, unexported ones only from the same package), after `pkg.` the package's exported names with their signatures; while a word is typed, the names in scope come first and the index's names from other folders are left out, since Go never names those bare. The usages popup checks each call like Rust's (`RUST_CHECKED_USAGES`), and the symbol search lists a method as `Server.Handle`.

The editor's colours (`goLanguage.ts`, `goMarks` in `editorSemantics.ts`): `@codemirror/lang-go` tags every name in an expression a variable and every name after a `.` a property, so most themes painted a whole function body one colour. Now `x.Method(` and `pkg.Func(` are calls (generic ones and `make`/`new` too), a method's name is a function where it is declared, struct fields are properties where declared and as literal keys, constants and parameters are marked where declared, and from the text: imported package names as modules (by the import lines, unless a parameter shadows one), parameters where they are used (closures see the function's), built-in types and conversions (`string(b)`), type parameters, `ALL_CAPS` and `iota` as constants, `%v`/`%-8.2f` in the first string of `Printf`, `Errorf`, `Sprintf` and the loggers' `…f` methods, escapes in strings, and the keys of struct tags. Sticky lines and breadcrumbs name a method `Server.Handle` and tell structs from interfaces. Snippets: `iferr`, `forr`, `fori`, `test`, `main` and the language's keywords and built-ins.

What it does not do: build constraints beyond the file name's OS, cgo, interface satisfaction (⌘-click on an interface method goes to the interface, not its implementations), type inference through closures' results or untyped constants' kinds, and anything `go generate` writes before it is on disk.

### Autocomplete

`useAutocomplete.ts` builds the list from `@codemirror/autocomplete`, and `complete.rs` answers what it asks. It is not an IDE: there is no language server, and no type is guessed. The backend only reads what the code says, through the same walk as ⌘-click above.

There are two lists. After a word of two letters or more it shows the language's own keywords and snippets where its `@codemirror/lang-*` package has them (JavaScript and TypeScript, HTML, CSS, Python, Go, SQL; the PHP package has none, so a short list of PHP's keywords is in `useAutocomplete.ts`), the words of the file, and the project's classes, interfaces, traits, enums, functions and constants from the symbol index (`complete_symbols`). Those rank names that start with what was typed first, then capitals (`BR` for BillingRecord), then fuzzy matches, and within each the file itself, then its folder, then changed files, then the rest. Straight after `->`, `::` or `.`, it shows the receiver's members instead (`complete_members(path, offset, text)`, on the editor's text): instance methods and properties after `->`, static methods, constants, enum cases, static properties and `class` after `Foo::`, `self::` and `static::`, and the parent's instance methods too after `parent::`. Private members show only inside the class that declares them or uses the trait that does, protected ones inside the hierarchy. Each row has a letter for its kind, the signature as written, and the class it comes from when it is inherited; the info panel is the docblock's first line. A receiver whose class cannot be worked out gets no list.

Picking a PHP class that is not imported and not in the file's own namespace adds its `use` line (`complete_import`): in sorted order among the `use` lines already there, else after `namespace`, else after `<?php`. Nothing is added for a class in the global namespace, a class imported already (under an alias too), a name another import or the file's own class already has, a file with `namespace X { }` blocks or more than one namespace, or a Blade template. Nor when the name was typed in a `use` or `namespace` line or after a `\`. The line joins the name's undo step, so one ⌘Z takes both back, unless something was typed before the backend answered. TypeScript gets no imports; Rust's are described under Rust above.

A word with a `$` is a variable in PHP: the list starts at the `$` and holds the file's own words only. Two classes of one name are two rows, told apart by their folder. A return type of `self` is the class that declares the method; `static` and `$this` are the class it was called on.

Every backend call runs on the blocking pool, waits 60 ms of quiet typing first, and is dropped if a newer one went out. Completion never waits for the symbol index: while it is being built, project names and classes Composer does not map are simply missing.

The list's keys are its own only while it is open: ↵ and Tab accept, Esc closes, ↑ and ↓ move. They are handled ahead of every keymap and stop there, so the window's Esc (the graph, the find box, the change card) does not hear them. With the list closed, Tab indents and ↵ is a new line as before. Ctrl+Space opens it by hand. Nothing is offered in a read-only editor (a dependency, a commit's copy, a locked preview), in a comment or in a string. An input method's ↵ is left to it. A state put away warm or lent to another editor goes without its list (`closeList` in `snapshot()`). Brackets and quotes close themselves, and HTML, Vue and Blade close their tags through the language packages. Settings → Editor has Autocomplete (on) and Suggest: while typing, or only on Ctrl+Space.

The popup is a CodeMirror tooltip in the app's colours and the code font at `--code-size`. Its z-index is 40: over the editor and its change card (20), under dialogs (50), the usages popup (60) and menus (80). In the search window's preview it sits in the dialog's own layer, so it shows over the preview.

### Keys that moved in 0.10

Fetch is ⌘⌥F (was ⌘⇧F, now search inside files). Next and previous changed file are ⌘⌥↓ / ⌘⌥↑ (were ⌘] / ⌘[, now back and forward). Next match in the find bar is ↵ and ⇧↵ in the box (⌘G goes to a line now). A key someone rebound keeps their binding. The release notes are written by hand on the release page, so these have to be copied there.

## Frameworks

A framework wires code together through things the language cannot follow: class names in XML, template paths in strings, event names. `src-tauri/src/frameworks/` is where that lives, as one small layer with a provider per framework. Magento is the only one so far; Laravel and Nuxt/Next are meant to be added the same way.

### How a provider plugs in

`frameworks/mod.rs` has the `Provider` trait and the dispatch. A provider is a module with a `detect(root) -> Option<Arc<dyn Provider>>` function, listed in `DETECTORS`. Detection must be cheap: a few `stat` calls and at most a small file read (`composer.json`, a lock file read as text). Its answer is cached per work tree, stamped with the times of `composer.json`, `composer.lock`, `bin/magento` and `registration.php`, so asking again costs those stats. Everything else the trait has defaults for:

- `info()`: the name and version for the chip in the title bar ("Magento 2.4.7 detected").
- `links_at(root, path, text, byte) -> Option<Links>`: what a ⌘-click on a token leads to, in any file type. `None` means "not mine" and the click goes on to the language's own rules; `Some` with no targets is a token it recognised and found nothing for, and its `note` is shown.
- `extra_references(root, fqn)`: config files that name a class. They are added to the class's usage count ("3 usages · 2 in config"), listed in the usages popup under `references_label()` ("Magento config"), and a class they name has its public methods treated as entry points, so nothing it declares is hinted at as unused.
- `complete(root, path, text, byte)`: names to offer in the framework's config files.
- `locate_class` and `wiring`: a class by its fully qualified name, and an outside tool's account of how it is wired.
- `stale(relative)` and `forget(root)`: the watcher hands every changed path to `frameworks::touched`, and a provider says which ones make what it worked out stale.

The commands are `framework_info`, `framework_links`, `framework_complete`, `framework_class`, `framework_wiring` and `magequery_status`. Each checks Settings → Frameworks → Framework support first and answers nothing when it is off. On the window's side, `useFramework.ts` holds the detected framework (asked again on every project switch), `jumpFrom` in `useSymbols.ts` asks `framework_links` before anything else whenever a framework is detected and the file is XML, PHTML, PHP, JS, JSON or HTML, and `frameworkToken` widens the ⌘-hover underline from the word to the whole `Foo\Bar\Baz`, `Vendor_Module::path.phtml` or view path under a folder (`rma/x.html`, `css/styles.css`). Several targets go to the usages popup in the order the provider gave them, each with its label.

A `.phtml` template is PHP inside HTML wherever a language is picked: the editor and the change card use lang-php's mixed mode, Diff mode Shiki's `php`, a search result line is read as plain PHP when it is a line of a `<?php` block and as the template otherwise, the header says "php template", and the backend indexes it with the PHP grammar (`symbols::lang_of`), so a block method a template calls counts as used.

Every path a provider reads or returns goes through `files::resolve`, the same guard as everywhere else, so a module or theme linked out of the work tree is not followed.

### Magento

Detected by `bin/magento` next to `app/etc/di.xml`, a `composer.json` that requires `magento/framework` or `magento/product-*`, or a `registration.php` that calls `ComponentRegistrar::register` next to `etc/module.xml` (a repository that is one module). The version is the `magento/product-*` package in `composer.lock`, else `magento/framework`.

`magento/registry.rs` is the component registry: modules from `app/code/*/*/registration.php`, a root `registration.php`, and the `magento2-module` packages in `vendor/composer/installed.json` (each package's own `registration.php`, at its `install-path`); themes the same way from `app/design/{frontend,adminhtml}/*/*` and `magento2-theme` packages, with each `theme.xml` parent. `vendor/` is never walked for it. It is built on the first framework request and kept until `composer.lock`, `installed.json` or `app/etc/config.php` change (stamped) or the watcher sees a `registration.php`, `theme.xml` or an XML file in an `etc/`, `layout/` or `ui_component/` folder change (not under `.idea/`, `var/`, `generated/` or `pub/`, which are written all the time and are no config). The indexes over config files are built the first time each is needed: virtual types from every module's `etc/**/di.xml`, observers from every area's `events.xml`, layout files from module `view/*/layout` and theme `Vendor_Module/layout` folders (by listing), block and container names in them (by reading), and which classes the project's own config names (non-vendor modules, `app/etc/di.xml`, the project's themes).

What ⌘-click follows:

- **Class names in XML**, read with a forgiving scanner (`frameworks/xml.rs`) that copes with half-typed markup: the `type`, `for`, `class`, `instance`, `model`, `*_model`, `handler`, `consumerInstance`, `provider` and `entity` attributes, `name` on `<type>`, `xsi:type="object"` text and `<source_model>`-style elements, and any other value shaped like `Foo\Bar`. A class is found through Composer's maps (`deps::resolve_class`), then the module it is named after (`Vendor\Module\X` in that module's folder, for an install whose `app/code` is only reachable through Magento's own autoloader), then the symbol index. A name that is no class may be a virtual type, which opens its `<virtualType>` declaration in whichever `di.xml` has it; `<virtualType name>` itself opens the type it is made from. Generated names (`…Factory`, `…\Proxy`, `…\Interceptor`, `…ExtensionInterface`, `…Extension`, `…SearchResults`) open the class they are generated from, with a notice saying so.
- **`method="…"`** next to `instance`, `class`, `type`, `model` or `service`: that method, up the class's parents and traits.
- **Templates**: `Vendor_Module::path.phtml` (or a bare `path.phtml`, in the module the referring file belongs to) in PHP strings and in XML (`template="…"`, `<argument name="template">`). The area comes from the referring path (`/adminhtml/`, `Block/Adminhtml`, `/frontend/`); `base` is always looked in. Candidates: the module's own `view/<area>/templates` and `view/base/templates`, then each registered theme of that area's `Vendor_Module/templates`, parents first. One opens; several are listed with "adminhtml · module" or "frontend · Vendor/theme (inherits Magento/luma) · override".
- **Assets**: `Vendor_Module/js/foo` in `requirejs-config.js` (`map`, `paths` and mixins), `x-magento-init` JSON and a ui_component's `component`, and `Vendor_Module::css/x.css`, resolve to `view/<area>/web/…` (trying `.js` and `.html` when the name has no file type of its own, so `js/slick.min` is `slick.min.js`) and the themes' `web` overrides the same way.
- **Email templates**: `file="rma/x.html"` on a `<template>` in `email_templates.xml` opens `view/<area>/email/rma/x.html` of the `module=` module (the file's own when it has none), `<area>` from the element's `area=`, then `view/base/email`, then the other area, then each theme of that area's `Vendor_Module/email/…`. `module="Vendor_Module"` opens the module's `etc/module.xml` and `registration.php`.
- **Layout `src`**: `<css src="css/x.css"/>` or `<script src>` with no `Vendor_Module::` is a theme file: each theme of the area's `web/…` (and the `.less` a `.css` is built from), then `lib/web`.
- **Layout**: `<update handle="x"/>` lists every `x.xml` layout file; `<referenceBlock>`, `<referenceContainer>` and `<move>` list where that block or container is declared.
- **Events**: a string right after `dispatch(` lists the observers of that event across every module and area, each opening its class. An `<event name="…">` in `events.xml` lists where it is dispatched by name, searched in the project's PHP and every vendor module's folder, stopping after 100 hits, 60,000 files or six seconds. Names built at run time (`$this->_eventPrefix . '_save_after'`) are not found, and the notice says so.

Class names complete inside those XML attributes and `xsi:type="object"` text: the namespaces and classes in the folders Composer's PSR-4 maps (and the registered modules) give for what has been typed, plus the project's classes from the index.

### magequery

`magequery` (https://github.com/cresset-tools/magequery, EUPL-1.2) reads a whole Magento installation's config. gitnoob ships it unmodified as a Tauri sidecar (`bundle.externalBin` in `tauri.conf.json`), next to its own executable; `THIRD_PARTY_NOTICES.md` and `licenses/` carry its licence, and both are bundled as resources. Settings → Frameworks shows which copy runs and takes an absolute path to use another one. Nothing else needs it: every ⌘-click above works without it.

It is used for the "Magento wiring" view of a class, from the ⋯ menu over a PHP file and from the foot of a ⌘-click list: `whatis --json` and `plugins --all-areas --json` (a plugin declared in `etc/frontend/di.xml` is not in the global list), run together, read into a shape of gitnoob's own (`frameworks/magequery.rs`: preference, plugins with sort order and the methods they wrap, preference-for, injections, observers, cron jobs, web API routes and the rest, each with its config file and line). The JSON is read field by field and anything missing is skipped, so a newer magequery that adds fields does not break it. The rules for running it: `std::process::Command` with an argument array and no shell, the class name checked against `^[A-Za-z_\\][A-Za-z0-9_\\]*$` and passed after `--`, `--db` never passed, ten seconds at most, 8 MB of output at most, and the tool's own error message shown when it fails.

The binary comes from `scripts/magequery.mjs`, which pins the version and the sha256 of every release asset and of the source tarball, downloads the one for the target, refuses it on a hash mismatch before anything is unpacked (even with `--optional`), refuses an archive with an entry that leaves its folder, and puts it in `src-tauri/binaries/magequery-<target triple>[.exe]` (git-ignored) with a stamp of the version and the file's own sha256, so running it again does nothing and a binary changed since is fetched again. x86_64 Linux gets the static musl build, so the AppImage's glibc floor stays where 22.04 put it. The release has no Intel Mac build, so `x86_64-apple-darwin` is built from the pinned source with `cargo build --release --target x86_64-apple-darwin`, and `universal-apple-darwin` downloads the arm64 one, builds the Intel one and joins them with `lipo` (checked to hold both); a machine that cannot build for Intel fails there instead of shipping half a universal binary. `npm run app` runs it with `--optional` (offline still starts, without the wiring view), `npm run app:build` runs it strictly, and both workflows run it before building. `build.rs` writes an empty placeholder when the file is missing in a debug build, so `cargo test` and clippy work on a fresh checkout; the app treats an empty file as "not bundled", and a release build refuses to start without the real one.

To move to a new magequery: change `VERSION` in `scripts/magequery.mjs`, copy the new hashes from the release's `sha256.sum` and `source.tar.gz.sha256` into `ASSETS` and `SOURCE`, change `PINNED` in `frameworks/magequery.rs` and the version in `THIRD_PARTY_NOTICES.md`, run the script, and open the wiring view on a real Magento checkout to see the JSON still reads.

### Adding Laravel or Nuxt

Make `frameworks/laravel/mod.rs` (or `nuxt`) with a `detect` that looks for its marker files (`artisan`, `nuxt.config.*`), implement `info` and whichever of `links_at`, `extra_references` and `complete` it has something for, add it to `DETECTORS`, and give it a fake-tree test in `tests/repo.rs` like the Magento ones. The window needs nothing new unless the provider's files are a type `LINKED` in `useFramework.ts` does not list yet.

## Undo

Each work tree has its own history, keyed by its canonical path and written to `gitnoob-journal.json` in that work tree's git directory, so it survives a restart and two worktrees of one repository never share steps. When the history is read, every step is checked against the repository as if the newer steps had been taken; one that no longer fits is shown greyed out and can be forgotten, never attempted.

A few rules that are easy to break:

- **Record after the operation, never before**, with `journal::record` (branch moves) or `journal::record_entry` (anything carrying more). A step that stops on conflicts calls `journal::begin_pending`, and whatever finishes it reads `journal::pending` first and calls `journal::finish_pending` after. A commit that concludes a merge is recorded as a merge, never as a soft commit.
- **Anything that throws work away saves it first.** Discards and deleted untracked files go through `recover::look(.., true)` (raw bytes, `hash-object -w --no-filters`) before and after, and the difference is the step. Undo refuses if the file changed since.
- **A branch that is not checked out is moved with `update-ref` and an old value**, so git itself refuses if it moved in between. Undo and redo refuse while a merge, rebase, cherry-pick or revert is running.
- **A stash apply or pop saves what its paths held first.** `work::before_stash` reads each touched path's index entry and file before it goes on, and the undo puts exactly that back, so work staged before the pop survives it.
- **Branches are deleted by commit.** A tidy passes the oid it showed and deletes with `update-ref -d <ref> <oid>`; the whole batch is one `Branch` step, and the notice's Undo calls `undo_step` with that step's id rather than putting the branches back by itself.
- **The file is shared with other windows.** `journal_at` re-reads it before every use and the file wins for steps both have seen. A file this version cannot parse is moved aside to `gitnoob-journal.json.bad-<time>`, never written over, and one that cannot be read at the moment (locked by another program, a permission gone wrong) is left alone until it can. A full history lets go of other steps before a discard's, but never of the step just recorded.

Dropped stashes and saved files are unreachable objects, so they are only as safe as git's garbage collection allows (two weeks by default).

## Themes

`app/assets/css/themes.css` and `app/composables/themeList.ts` are generated from `scripts/theme/palette.mjs` by `npm run theme`. Edit the palette, not the output. A test regenerates both and fails if the checked-in files drifted, and checks every theme against WCAG contrast ratios.

The default is Porcelain by day and Graphite by night: "Match system" in Settings → Appearance follows the OS between the two while the window is open (`useTheme.ts`). They have ladders of their own in the palette, with slightly crisper body text (`text`) and softer lines (`lines`) than the rest.

The window is built like a workbench. Panes meet edge to edge, and the resize handles are the one-pixel hairlines between them. The line between Unstaged and Staged in the right panel is one of them too (the `staged` edge in `usePanes.ts`): until it has been dragged the two lists share the height evenly, after that Staged keeps the height it was given and Unstaged takes the rest, each keeping room for its header. A double-click shares the height evenly again. The chrome round the work is `--canvas`: the toolbar, the sidebar and the inspector (`app.vue` paints every `aside` in the body with it). The work itself is `--bg`: the graph, a diff, a review (every `section`). The tab strip is `--deep`, one step further, so the open tab can run into the toolbar below it. A component that sits in that grid should not paint its own background.

## Content security policy

`app.security.csp` in `tauri.conf.json` is `default-src 'self'`, with `img-src` opened to `data:` and `https:` for avatars and screenshots in PR descriptions and to `blob:` for the image viewer, and `connect-src` opened to `ipc: http://ipc.localhost` so calls can reach the backend at all.

Nuxt's inline import map has to stay inline. `tauri-build` hashes the inline scripts at build time and adds the hashes to the policy, which is how they are allowed without `'unsafe-inline'`.

CodeMirror needs `style-src 'unsafe-inline'`, which the policy has: it injects `<style>` elements and sets inline styles. It uses no workers (`worker-src 'none'` stays) and no `eval`.

The policy only applies to release builds. If you change it, check it in a real bundle: a policy that blocks the app's own scripts shows as a blank window.

Links with `target="_blank"` (markdown in reviews, the links in Settings) have nowhere to open in the webview. `externalLinks.ts`, installed in `app.vue`, sends a click on any http(s) link to `open_external` instead.

## Testing

```sh
cargo test --manifest-path src-tauri/Cargo.toml
npm test
npm run typecheck
```

The Rust suite is unit tests for the fiddly parsers and roll-ups, plus integration tests that build real repositories with the `git` CLI: graph lanes, divergence, every conflict combination, undo and redo, auto-stash, cherry-pick, squash, moved files, empty repos, detached HEAD, CRLF, clone and init, remotes against a bare repo, push and force push.

The frontend suite covers the review page against a fixture forge, the markdown renderer, patch parser, conflict grid, diff and graph views, branch deletion, ref chips, squash dialog, highlighter and themes. Component tests declare `@vitest-environment happy-dom` at the top of the file.

CI runs on every push and PR (`.github/workflows/check.yml`): the Rust suite on macOS, Windows and Linux, and the frontend suite, the type check and the bundle on Linux only. Two Windows notes for the Rust suite:

- A checkout writes CRLF, so tests comparing against fixtures with bare newlines normalise first.
- `*` is not a valid filename on Windows, so the pathspec test that needs one is `#[cfg(not(windows))]`. The square-bracket case covers the same hazard everywhere.

`npm run typecheck` reports nothing today and CI fails if that changes.

## Releasing

```sh
npm run release 0.5.0
```

It runs both suites, writes the version into `tauri.conf.json`, `Cargo.toml` and `Cargo.lock`, commits, tags and pushes. It refuses on a dirty tree, a branch that is not main, an existing tag, or a version that is not above the current one. `--dry-run` runs every check and changes nothing. `--skip-tests`, `--any-branch` and `--force` each lift one check.

Pushing the `v*` tag starts `.github/workflows/release.yml`, which builds all three platforms and publishes a GitHub release with the installers attached. A draft release is created first so the three jobs have one place to upload to, and it is published only when all three finish.

The workflow runs `scripts/release.mjs --write-only` before building so the version compiled into the app matches the tag. This matters: the updater compares that number against the newest release, and an app that reports an older version than it is would offer to install itself forever.

What comes out: a universal `.dmg`, an NSIS `.exe` and an `.msi`, and an `.AppImage`, `.deb` and `.rpm`. Linux builds on Ubuntu 22.04 on purpose, because the AppImage carries the glibc it was built against as a floor.

### Signing

Bundles are signed with the project's updater key:

```sh
npx tauri signer generate -w ~/.tauri/gitnoob.key
gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.tauri/gitnoob.key
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --body ""
```

The public half is in `tauri.conf.json` under `plugins.updater.pubkey`. **Do not lose the private key.** It is not in the repo and cannot be recovered. Without it every installed copy refuses every future update.

With the secrets missing, the build fails instead of publishing unsigned bundles. That is intended.

### Code signing

The updater key above is not code signing. It proves an update came from this project to a copy that is already installed. What stops macOS and Windows warning about the first install is a certificate, and that is separate and optional: each platform signs when its secrets are on the repository and builds unsigned when none of them are. Setting some but not all of them fails the build, on purpose.

**macOS.** This needs the Apple Developer Program, which is $99 a year. With it, the app is signed with a Developer ID and notarized, and opens with the ordinary "downloaded from the internet" prompt instead of being called damaged.

1. Join at developer.apple.com/programs. An individual account is fine; the certificate then carries your own name.
2. In Xcode → Settings → Accounts → Manage Certificates, add a **Developer ID Application** certificate. Or make one at developer.apple.com → Certificates.
3. In Keychain Access, find it under My Certificates, right-click → Export, save as `.p12` with a password.
4. At account.apple.com → Sign-In and Security → App-Specific Passwords, make one for notarization.
5. Your team id is on developer.apple.com → Account → Membership details.

```sh
base64 -i DeveloperID.p12 | gh secret set APPLE_CERTIFICATE
gh secret set APPLE_CERTIFICATE_PASSWORD   # the .p12 password
gh secret set APPLE_ID                     # the account email
gh secret set APPLE_PASSWORD               # the app-specific password
gh secret set APPLE_TEAM_ID
```

The bundler imports the certificate into a throwaway keychain, signs with the hardened runtime, sends the app to Apple and staples the ticket. Notarization adds a few minutes to the macOS job.

**Windows.** This uses Azure Artifact Signing (it was called Trusted Signing), about $10 a month. It is the cheapest way to sign from CI: Microsoft holds the key, so there is no hardware token to plug into a runner. Identity validation is open to organisations, and to individuals in a limited set of countries; check the current list before paying for anything.

1. In the Azure portal, create an Artifact Signing account, then a Public Trust identity validation, then a certificate profile.
2. Register an app in Entra ID, give it a client secret, and give it the *Artifact Signing Certificate Profile Signer* role on the account.

```sh
gh secret set AZURE_TENANT_ID
gh secret set AZURE_CLIENT_ID
gh secret set AZURE_CLIENT_SECRET
gh secret set AZURE_SIGNING_ENDPOINT    # e.g. https://weu.codesigning.azure.net
gh secret set AZURE_SIGNING_ACCOUNT
gh secret set AZURE_SIGNING_PROFILE
```

The workflow installs `artifact-signing-cli` and passes it to Tauri as `bundle.windows.signCommand` in a config that only that build sees, so local builds do not need it.

A signature does not make SmartScreen go quiet straight away. Since 2024 no certificate, EV included, does that. It shows the publisher's name and lets reputation build up as people run it, and until it has, a new release can still get the "unrecognised app" screen.

### Updating in place

Settings → Updates shows the installed version, a check button, and the release notes of whatever is on offer. Installing downloads the bundle, verifies the signature against the compiled-in public key, writes it and restarts. On Linux this works from the AppImage; `.deb` and `.rpm` installs update through the package manager.

The app also checks once at launch, quietly. A new version shows as a line in the profile menu and a dot next to Updates in settings. "Look for a new version at launch" in that page turns it off.

## Screenshots

The README's images live in [`screenshots/`](screenshots/).
