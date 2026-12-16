use std::fs;

use serde::{Deserialize, Serialize};

use crate::git_cmd;
use crate::state::AppState;

/// One region of a conflicted file.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Block {
    /// Lines both sides agree on.
    Context { lines: Vec<String> },
    Conflict {
        /// Ordinal among the conflicts only, so the UI can index resolutions.
        index: usize,
        ours: Vec<String>,
        base: Vec<String>,
        theirs: Vec<String>,
        /// False when the file was written without `merge.conflictStyle=diff3`,
        /// in which case there is no merge base to show.
        has_base: bool,
        ours_label: String,
        theirs_label: String,
        /// Set when the two sides only look different: `"same"` when they
        /// are the same lines, `"whitespace"` when they differ in spacing or
        /// line endings alone. The resolver takes ours for these up front and
        /// says so, and still waits for the user to mark the file resolved.
        trivial: Option<String>,
    },
}

/// Which of the three index stages a conflicted path actually has.
///
/// A file both sides edited has all three. One side deleting it leaves a hole,
/// and that hole is the whole conflict: there is nothing to merge line by line,
/// only a question of whether the file should exist.
#[derive(Serialize, Clone, Copy, Default, PartialEq, Debug)]
pub struct Stages {
    pub base: bool,
    pub ours: bool,
    pub theirs: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConflictFile {
    pub path: String,
    pub blocks: Vec<Block>,
    pub conflict_count: usize,
    /// What the index holds for this path, so a file with no conflict markers
    /// in it can still be explained rather than shown as two identical panes.
    pub stages: Stages,
    /// Git's rerere wrote the resolution this conflict got last time into the
    /// file. Still unmerged — nothing is staged until the user has looked —
    /// but there is nothing left to pick through, only something to accept.
    pub rerere: bool,
    /// A lockfile, where merging lines by hand is the wrong answer: take one
    /// side and let the package manager write the rest.
    pub lockfile: bool,
    /// How the file on disk ends its lines. Parsing throws the endings away, so
    /// writing the resolution back has to put the right ones on again.
    #[serde(skip)]
    pub eol: Eol,
    /// Whether the file on disk ended with a line ending. Adding one to a file
    /// that never had one is a change the user did not ask for.
    #[serde(skip)]
    pub final_newline: bool,
}

/// The line ending a file uses.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Eol {
    #[default]
    Lf,
    Crlf,
}

impl Eol {
    fn as_str(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::Crlf => "\r\n",
        }
    }
}

/// The ending the file already uses, by majority.
///
/// A merge can leave both in one file — one side's lines came from a checkout
/// that converted them and the other's did not — and rewriting the file in
/// whichever is rarer would show every line as changed. The majority is the one
/// the file is meant to have.
fn detect_eol(text: &str) -> Eol {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    if crlf > lf {
        Eol::Crlf
    } else {
        Eol::Lf
    }
}

/// What the user chose for one conflict region.
#[derive(Clone, Debug, Deserialize)]
pub struct Resolution {
    #[serde(default)]
    pub take_ours: bool,
    #[serde(default)]
    pub take_theirs: bool,
    /// When both sides are taken, controls which is written first.
    #[serde(default = "yes")]
    pub ours_first: bool,
    /// Hand-edited replacement; wins over the checkboxes when present.
    #[serde(default)]
    pub custom: Option<Vec<String>>,
}

fn yes() -> bool {
    true
}

const OURS: &str = "<<<<<<<";
const SPLIT: &str = "=======";
const THEIRS: &str = ">>>>>>>";

/// Whether `line` opens or closes one side of a conflict: exactly seven of
/// `marker_char`, then either the end of the line or a space before a label.
/// Git never writes an eighth in a row, so a longer run — a Markdown setext
/// heading underline, a deep email quote — is content, not a marker.
fn is_side_marker(line: &str, marker_char: char) -> bool {
    let mut rest = line.chars();
    for _ in 0..7 {
        if rest.next() != Some(marker_char) {
            return false;
        }
    }
    matches!(rest.next(), None | Some(' '))
}

/// Paths git currently reports as conflicted.
pub fn list(state: &AppState) -> Result<Vec<String>, String> {
    let repo = state.repo()?;
    let index = repo.index().map_err(|e| e.message().to_string())?;
    if !index.has_conflicts() {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    for entry in index.conflicts().map_err(|e| e.message().to_string())? {
        let entry = entry.map_err(|e| e.message().to_string())?;
        // Prefer "ours" for the path; on a delete/modify conflict only one side
        // has an entry.
        let bytes = entry
            .our
            .as_ref()
            .or(entry.their.as_ref())
            .or(entry.ancestor.as_ref())
            .map(|e| e.path.clone());
        if let Some(bytes) = bytes {
            let path = String::from_utf8_lossy(&bytes).into_owned();
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The one path, and only that path, as a pathspec.
///
/// A pathspec after `--` still wildmatches, so `a[b].txt` names `ab.txt` too:
/// resolving the first used to check out, stage or delete the second along
/// with it, edits and all. Every path this file hands git goes through here.
fn literal(path: &str) -> String {
    format!(":(literal){path}")
}

/// Which stages the index holds for a conflicted path.
pub fn stages(state: &AppState, path: &str) -> Result<Stages, String> {
    let root = state.path()?;
    let listed = git_cmd::run_checked(&root, &["ls-files", "--unmerged", "--", &literal(path)])?;
    Ok(parse_stages(&listed))
}

/// `<mode> <sha> <stage>\t<path>`, one line per stage that exists.
fn parse_stages(listed: &str) -> Stages {
    let mut found = Stages::default();
    for line in listed.lines() {
        let Some((meta, _)) = line.split_once('\t') else {
            continue;
        };
        match meta.split_whitespace().nth(2) {
            Some("1") => found.base = true,
            Some("2") => found.ours = true,
            Some("3") => found.theirs = true,
            _ => {}
        }
    }
    found
}

/// Reads a conflicted file and splits it into agreed context and conflict
/// regions by parsing the markers git wrote into the working tree.
pub fn read(state: &AppState, path: &str) -> Result<ConflictFile, String> {
    let full = state.path()?.join(path);
    let text = fs::read_to_string(&full)
        .map_err(|e| format!("Could not read {}: {}", full.display(), e))?;

    let mut blocks = Vec::new();
    let mut context: Vec<String> = Vec::new();
    let mut conflict_count = 0usize;
    let mut lines = text.lines().peekable();

    while let Some(line) = lines.next() {
        if !is_side_marker(line, '<') {
            context.push(line.to_string());
            continue;
        }

        if !context.is_empty() {
            blocks.push(Block::Context {
                lines: std::mem::take(&mut context),
            });
        }

        let ours_label = label(line, OURS);
        let mut ours = Vec::new();
        let mut base = Vec::new();
        let mut theirs = Vec::new();
        let mut has_base = false;
        let mut theirs_label = String::new();
        // Which side of the markers we are currently reading into.
        let mut section = 0u8; // 0 = ours, 1 = base, 2 = theirs

        for line in lines.by_ref() {
            if is_side_marker(line, '|') {
                has_base = true;
                section = 1;
            } else if line == SPLIT {
                section = 2;
            } else if is_side_marker(line, '>') {
                theirs_label = label(line, THEIRS);
                break;
            } else {
                match section {
                    0 => ours.push(line.to_string()),
                    1 => base.push(line.to_string()),
                    _ => theirs.push(line.to_string()),
                }
            }
        }

        blocks.push(Block::Conflict {
            index: conflict_count,
            trivial: trivial(&ours, &theirs).map(str::to_string),
            ours,
            base,
            theirs,
            has_base,
            ours_label,
            theirs_label,
        });
        conflict_count += 1;
    }

    if !context.is_empty() {
        blocks.push(Block::Context { lines: context });
    }

    let stages = stages(state, path)?;
    Ok(ConflictFile {
        path: path.to_string(),
        blocks,
        conflict_count,
        rerere: conflict_count == 0 && by_rerere(state, path, &text, stages),
        lockfile: is_lockfile(path),
        stages,
        eol: detect_eol(&text),
        final_newline: text.ends_with('\n'),
    })
}

/// Whether two sides of a region only look different.
///
/// `"same"` when they are the same lines; `"whitespace"` when the only
/// difference is at the ends of lines — a carriage return, trailing blanks —
/// line for line. Either way there is no choice to make, only a confirmation,
/// and the resolver can take one side up front.
///
/// Spacing anywhere else is not trivial. Indentation is what a Python block,
/// a YAML key or a Makefile recipe means; spaces inside a string are part of
/// the string; a blank line can end a block. Squeezing all of that away
/// ticked regions whose two sides do different things.
pub fn trivial(ours: &[String], theirs: &[String]) -> Option<&'static str> {
    if ours == theirs {
        return Some("same");
    }
    let ends = |lines: &[String]| -> Vec<String> {
        lines
            .iter()
            .map(|line| line.trim_end().to_string())
            .collect()
    };
    (ends(ours) == ends(theirs)).then_some("whitespace")
}

/// The lockfiles of the package managers people meet most. A conflict in one
/// is answered by taking a side and regenerating, never by merging lines.
fn is_lockfile(path: &str) -> bool {
    const LOCKS: &[&str] = &[
        "package-lock.json",
        "npm-shrinkwrap.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "bun.lockb",
        "bun.lock",
        "Cargo.lock",
        "composer.lock",
        "Gemfile.lock",
        "poetry.lock",
        "Pipfile.lock",
        "uv.lock",
        "go.sum",
        "mix.lock",
        "pubspec.lock",
        "Podfile.lock",
        "flake.lock",
        "packages.lock.json",
    ];
    let name = path.rsplit('/').next().unwrap_or(path);
    LOCKS.contains(&name)
}

/// Whether rerere is what took the markers out of this file.
///
/// With `rerere.autoupdate` off, a conflict rerere recognises is written out
/// resolved and left unmerged for a person to look at. Git crosses it off its
/// `MERGE_RR` list when it does that, and a file somebody fixed by hand is
/// still on the list — that is the difference. Both sides have to be there
/// and the file has to read as text: a whole-side conflict is something else.
fn by_rerere(state: &AppState, path: &str, text: &str, stages: Stages) -> bool {
    if !stages.ours || !stages.theirs || text.contains('\0') || has_markers(text) {
        return false;
    }
    let Ok(root) = state.path() else {
        return false;
    };
    let Ok(git_dir) = crate::remote::git_dir(&root) else {
        return false;
    };
    let Ok(listed) = fs::read(git_dir.join("MERGE_RR")) else {
        return false;
    };
    // `<id>\t<path>\0`, once per conflict rerere is still waiting on.
    !listed
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.splitn(2, |byte| *byte == b'\t').nth(1))
        .any(|named| named == path.as_bytes())
}

/// Tells rerere to write down the resolution just staged.
///
/// Git records it on its own at commit time, which is too late for a merge
/// that is aborted and tried again — exactly when the remembered answer is
/// wanted. Asking now costs one quiet command and changes nothing in the tree.
fn remember_resolution(state: &AppState, root: &std::path::Path) {
    let flags = crate::rebase::rerere_flags(state);
    if flags.is_empty() {
        return;
    }
    let mut args: Vec<&str> = flags.iter().map(String::as_str).collect();
    args.push("rerere");
    let _ = git_cmd::run(root, &args);
}

/// Renders the file the given resolutions produce, without writing it.
///
/// The UI calls this for the result pane so the preview and the eventual write
/// come from the same code.
pub fn preview(state: &AppState, path: &str, choices: &[Resolution]) -> Result<String, String> {
    let file = read(state, path)?;
    Ok(render(&file, choices))
}

/// Turns a parsed file plus the choices made so far into the text it resolves
/// to. Shared by the preview, which tolerates an incomplete `choices`, and
/// the write path, which does not.
fn render(file: &ConflictFile, choices: &[Resolution]) -> String {
    let mut out: Vec<String> = Vec::new();

    for block in &file.blocks {
        match block {
            Block::Context { lines } => out.extend(lines.iter().cloned()),
            Block::Conflict {
                index,
                ours,
                theirs,
                ..
            } => {
                let choice = choices.get(*index);
                match choice.and_then(|c| c.custom.as_ref()) {
                    Some(custom) => out.extend(custom.iter().cloned()),
                    None => {
                        // No answer yet for this region counts as "keep ours",
                        // so the preview is never mysteriously empty.
                        let (take_ours, take_theirs, ours_first) = match choice {
                            Some(c) => (c.take_ours, c.take_theirs, c.ours_first),
                            None => (true, false, true),
                        };
                        if ours_first {
                            if take_ours {
                                out.extend(ours.iter().cloned());
                            }
                            if take_theirs {
                                out.extend(theirs.iter().cloned());
                            }
                        } else {
                            if take_theirs {
                                out.extend(theirs.iter().cloned());
                            }
                            if take_ours {
                                out.extend(ours.iter().cloned());
                            }
                        }
                    }
                }
            }
        }
    }

    // Rejoin with the endings the file came in with. `str::lines` dropped the
    // carriage returns on the way in, and writing plain LF back would rewrite
    // every line of a CRLF file to resolve one conflict in it.
    let mut text = out.join(file.eol.as_str());
    if !text.is_empty() && file.final_newline {
        text.push_str(file.eol.as_str());
    }
    text
}

/// Writes the resolved file and stages it, which is what clears the conflict.
///
/// Unlike the preview, an incomplete `choices` is an error here rather than a
/// guess: defaulting an unanswered region to "ours" is fine for a pane the
/// user is still looking at, but doing that on a write would stage regions
/// nobody actually decided.
pub fn resolve(state: &AppState, path: &str, choices: &[Resolution]) -> Result<String, String> {
    let file = read(state, path)?;
    if choices.len() < file.conflict_count {
        return Err(format!(
            "{path} has {} conflicts but only {} {} answered",
            file.conflict_count,
            choices.len(),
            if choices.len() == 1 { "was" } else { "were" }
        ));
    }
    let text = render(&file, choices);
    let root = state.path()?;
    let full = root.join(path);
    fs::write(&full, text).map_err(|e| format!("Could not write {}: {}", full.display(), e))?;
    git_cmd::run_checked(&root, &["add", "--", &literal(path)])?;
    remember_resolution(state, &root);
    Ok(format!("Resolved {path}"))
}

/// Resolves a whole file from one side.
///
/// `git checkout --ours` is the obvious way and it fails on the case that needs
/// help most: when a side deleted the file it has no stage to check out, and
/// git says "does not have our version" rather than doing the one thing that
/// side could have meant. Taking a side that deleted the file means deleting
/// it, so that is what happens.
pub fn resolve_whole(state: &AppState, path: &str, side: &str) -> Result<String, String> {
    let root = state.path()?;
    // The copy on disk is replaced, and it may hold edits made by hand that
    // are in no stage of the index: saved first, so undo has them.
    crate::work::throw_away_saved(
        state,
        &root,
        &[path.to_string()],
        "discard",
        format!("Take {side} for {path}"),
        || take_side(state, &root, path, side),
    )
}

/// [`resolve_whole`] without saving the file first.
fn take_side(
    state: &AppState,
    root: &std::path::Path,
    path: &str,
    side: &str,
) -> Result<String, String> {
    let found = stages(state, path)?;
    let (kept, flag) = match side {
        "ours" => (found.ours, "--ours"),
        "theirs" => (found.theirs, "--theirs"),
        other => return Err(format!("Unknown side: {other}")),
    };

    if !kept {
        // `-f` because the working tree holds the other side's content, which
        // git would otherwise refuse to throw away.
        git_cmd::run_checked(root, &["rm", "-f", "--", &literal(path)])?;
        return Ok(format!("Deleted {path}, which is what {side} did to it"));
    }

    git_cmd::run_checked(root, &["checkout", flag, "--", &literal(path)])?;
    git_cmd::run_checked(root, &["add", "--", &literal(path)])?;
    remember_resolution(state, root);
    Ok(format!("Resolved {path} using {side}"))
}

/// Takes one side in every conflicted file at once.
///
/// The way out of a merge you never wanted to read: a rebase of a branch that
/// has moved on, a lockfile war, a rename that touched two hundred files. Done
/// here rather than by the view calling the one-file version in a loop, because
/// each of those calls re-reads the whole repository afterwards.
pub fn resolve_all(state: &AppState, side: &str) -> Result<String, String> {
    let paths = list(state)?;
    if paths.is_empty() {
        return Ok("Nothing was conflicted".to_string());
    }
    let root = state.path()?;
    // One step in the undo history for the lot, not one per file.
    crate::work::throw_away_saved(
        state,
        &root,
        &paths,
        "discard",
        format!("Take {side} for {} conflicted files", paths.len()),
        || {
            paths
                .iter()
                .try_for_each(|path| take_side(state, &root, path, side).map(|_| ()))
        },
    )?;
    Ok(format!(
        "Resolved {} {} using {side}",
        paths.len(),
        if paths.len() == 1 { "file" } else { "files" }
    ))
}

/// Stages every conflicted file exactly as it stands, once none of them has
/// markers left in it.
///
/// For the merge that was finished somewhere else — in an editor, by a merge
/// tool, by hand. It refuses while any file still carries markers rather than
/// staging them: a committed `<<<<<<< HEAD` is a bad afternoon, and the whole
/// point of the check is that nobody meant to do that.
pub fn stage_all(state: &AppState) -> Result<String, String> {
    let paths = list(state)?;
    if paths.is_empty() {
        return Ok("Nothing was conflicted".to_string());
    }
    let left = marked(state)?;
    if !left.is_empty() {
        return Err(format!(
            "{} of these files still have conflict markers in them:\n{}",
            left.len(),
            left.join("\n")
        ));
    }
    for path in &paths {
        resolve_as_is(state, path)?;
    }
    Ok(format!(
        "Staged {} {} as they stand",
        paths.len(),
        if paths.len() == 1 { "file" } else { "files" }
    ))
}

/// The conflicted paths whose copy on disk still has git's markers in it.
///
/// What tells "somebody has been through this file" from "nobody has touched
/// it yet", which is the only thing standing between staging a finished merge
/// and staging the markers.
pub fn marked(state: &AppState) -> Result<Vec<String>, String> {
    let root = state.path()?;
    let mut out = Vec::new();
    for path in list(state)? {
        let full = root.join(&path);
        // A file that is not there cannot hold a marker. One that is not
        // valid UTF-8 can: the markers are plain ASCII regardless of what
        // encoding the rest of the file is in, and staging them live is the
        // one outcome this check exists to prevent.
        let Ok(bytes) = fs::read(&full) else { continue };
        if has_markers(&String::from_utf8_lossy(&bytes)) {
            out.push(path);
        }
    }
    Ok(out)
}

/// Whether a file still reads as one git stopped in the middle of.
///
/// Both ends, so a line that merely starts with seven angle brackets — a diff
/// pasted into a comment, a test fixture — is not mistaken for a live conflict.
fn has_markers(text: &str) -> bool {
    let mut opened = false;
    for line in text.lines() {
        if is_side_marker(line, '<') {
            opened = true;
        } else if opened && is_side_marker(line, '>') {
            return true;
        }
    }
    false
}

/// Ends a conflict by keeping exactly what is on disk right now.
///
/// The way out when neither side is the answer: a file with no conflict markers
/// left in it, hand-edited or written by a merge driver, is finished — staging
/// it is all git is waiting for.
pub fn resolve_as_is(state: &AppState, path: &str) -> Result<String, String> {
    let root = state.path()?;
    let full = root.join(path);
    if !full.exists() {
        git_cmd::run_checked(&root, &["rm", "-f", "--", &literal(path)])?;
        return Ok(format!("Deleted {path}"));
    }
    git_cmd::run_checked(&root, &["add", "--", &literal(path)])?;
    remember_resolution(state, &root);
    Ok(format!("Resolved {path} as it stands"))
}

/// The files that were conflicted in what is under way and have been resolved
/// since, which are the ones that can still be reopened.
///
/// Git keeps the three sides of every path resolved during an operation (the
/// index's resolve-undo record) until the next commit. That record is what
/// makes a reopen possible, and what this reads. Nothing is offered when no
/// merge, rebase, pick or revert is running, because then there is no
/// conflict to go back to.
pub fn resolved(state: &AppState) -> Result<Vec<String>, String> {
    if !running(state) {
        return Ok(Vec::new());
    }
    let root = state.path()?;
    // `-z`, so a path with something unusual in it comes back as it is
    // rather than in C-style quotes.
    let listed = git_cmd::run_checked(&root, &["ls-files", "--resolve-undo", "-z"])?;
    let open = list(state)?;
    let mut out: Vec<String> = Vec::new();
    for entry in listed.split('\0') {
        let Some((_, path)) = entry.split_once('\t') else {
            continue;
        };
        let path = path.to_string();
        if !open.contains(&path) && !out.contains(&path) {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

/// Puts the conflict markers back into a file that was resolved, so it can be
/// answered again.
///
/// `git checkout -m` rebuilds the conflict from the three sides git kept when
/// it was resolved. That replaces whatever the file says now, so it is refused
/// while the file has changes nobody has staged — those would be lost — and
/// while nothing is running, when there are no sides to rebuild it from.
pub fn reopen(state: &AppState, path: &str) -> Result<String, String> {
    if !running(state) {
        return Err(
            "Nothing is part-way through any more, so there is no conflict to go back to."
                .to_string(),
        );
    }
    let root = state.path()?;
    let spec = literal(path);
    let kept = git_cmd::run_checked(&root, &["ls-files", "--resolve-undo", "--", &spec])?;
    if kept.trim().is_empty() {
        return Err(format!(
            "Git no longer has the two sides of {path}, so its conflict cannot be rebuilt."
        ));
    }
    let unstaged = git_cmd::run(&root, &["diff", "--quiet", "--", &spec])?;
    if !unstaged.ok {
        return Err(format!(
            "{path} has changes since it was resolved that are not staged. Reopening would \
             replace them; stage or discard them first."
        ));
    }
    // The answer rerere wrote down for this file is the one being taken back.
    // Left in place, the next resolve of any other file replayed it into this
    // one, and whatever it is resolved to now was never recorded over it.
    let mut forget = crate::rebase::rerere_flags(state);
    forget.extend(["rerere", "forget", "--", &spec].map(str::to_string));
    let forget: Vec<&str> = forget.iter().map(String::as_str).collect();
    let _ = git_cmd::run(&root, &forget);
    git_cmd::run_checked(
        &root,
        &[
            "-c",
            "merge.conflictStyle=diff3",
            "checkout",
            "-m",
            "--",
            &spec,
        ],
    )?;
    Ok(format!("Reopened {path}"))
}

/// Whether git is in the middle of something a reopened conflict belongs to.
fn running(state: &AppState) -> bool {
    crate::remote::in_progress(state)
        .is_ok_and(|now| now.merging || now.rebasing || now.cherry_picking || now.reverting)
}

/// Ends a conflict by throwing both sides away and taking the file back to
/// what the branch already had.
///
/// The way out when the answer is "I did not want any of this": a stash that
/// would not go back on, a merge nobody meant to start. The committed copy is
/// what survives, so nothing that was already on the branch is at risk — but
/// whatever the other side was bringing in is gone, which is the point.
///
/// A path the branch has never had cannot be restored from it; there the only
/// thing "throw it away" can mean is removing it.
pub fn discard(state: &AppState, paths: &[String]) -> Result<String, String> {
    if paths.is_empty() {
        return Err("Nothing to throw away".to_string());
    }
    let root = state.path()?;
    // The copies on disk may hold hand edits that are in no stage of the
    // index; saved first, so the undo history can bring them back.
    let label = match paths {
        [one] => format!("Throw away the conflict in {one}"),
        many => format!("Throw away {} conflicted files", many.len()),
    };
    crate::work::throw_away_saved(state, &root, paths, "discard", label, || {
        discard_each(&root, paths)
    })?;
    Ok(format!(
        "Threw away {} conflicted {}",
        paths.len(),
        if paths.len() == 1 { "file" } else { "files" }
    ))
}

fn discard_each(root: &std::path::Path, paths: &[String]) -> Result<(), String> {
    let root = root.to_path_buf();
    for path in paths {
        // A pathspec after `--` still wildmatches, so a file called `a*.txt`
        // would take others with it. The literal form names the one file.
        let spec = format!(":(literal){path}");
        if in_head(&root, path) {
            git_cmd::run_checked(
                &root,
                &[
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    &spec,
                ],
            )?;
        } else {
            // Unmerged and not in HEAD: an add/add clash, or a file the other
            // side was creating. `rm -f` clears the index entry and the copy
            // on disk together, which `restore` cannot do for a path with no
            // committed version to come from.
            git_cmd::run_checked(&root, &["rm", "-f", "--", &spec])?;
        }
    }
    Ok(())
}

/// Whether the commit that is checked out has this path in it.
fn in_head(root: &std::path::Path, path: &str) -> bool {
    git_cmd::run_checked(root, &["cat-file", "-e", &format!("HEAD:{path}")]).is_ok()
}

/// Extracts the branch name a conflict marker carries, e.g. `<<<<<<< HEAD`.
fn label(line: &str, marker: &str) -> String {
    line.trim_start_matches(marker).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_reads_as_conflicted_only_with_both_ends_of_a_marker() {
        let live = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> other\nb\n";
        assert!(has_markers(live));

        // The opening line alone is text somebody wrote, not a conflict: a
        // fixture, a pasted diff, documentation about merges.
        assert!(!has_markers(
            "<<<<<<< in a code sample\nnothing follows it\n"
        ));
        assert!(!has_markers(">>>>>>> on its own\n"));
        assert!(!has_markers("an ordinary file\nwith ordinary lines\n"));
    }

    #[test]
    fn a_marker_needs_exactly_seven_of_the_character() {
        // A Markdown setext heading underline, or any other line of content
        // that happens to repeat the character, is one character too many
        // (or, for the split line, anything at all after it) to be real.
        assert!(!is_side_marker("========", '='));
        assert!(!is_side_marker(">>>>>>>>", '>'));
        assert!(is_side_marker("=======", '='));
        assert!(is_side_marker("<<<<<<< HEAD", '<'));
        assert!(is_side_marker("|||||||", '|'));
        assert!(!is_side_marker("<<<<<<<nospace", '<'));
    }

    #[test]
    fn has_markers_survives_a_non_utf8_byte() {
        // A single stray byte anywhere in the file used to make the whole
        // scan bail out via `String::from_utf8`, treating a live conflict as
        // marker-free.
        let bytes = b"<<<<<<< HEAD\nours \xff caf\xe9\n=======\ntheirs\n>>>>>>> other\n";
        assert!(String::from_utf8(bytes.to_vec()).is_err());
        assert!(has_markers(&String::from_utf8_lossy(bytes)));
    }

    #[test]
    fn reads_which_stages_a_path_has() {
        // Both sides edited it: base, ours, theirs.
        let all = "100644 aaa 1\tsrc/a.rs\n100644 bbb 2\tsrc/a.rs\n100644 ccc 3\tsrc/a.rs\n";
        assert_eq!(
            parse_stages(all),
            Stages {
                base: true,
                ours: true,
                theirs: true
            }
        );

        // Deleted by us, modified by them: no stage 2, and so no markers in the
        // working tree and nothing for "all ours" to act on.
        let deleted_by_us = "100644 aaa 1\ttests/T.php\n100644 ccc 3\ttests/T.php\n";
        assert_eq!(
            parse_stages(deleted_by_us),
            Stages {
                base: true,
                ours: false,
                theirs: true
            }
        );

        // Added on both sides, with no common ancestor.
        let add_add = "100644 bbb 2\tnew.txt\n100644 ccc 3\tnew.txt\n";
        assert_eq!(
            parse_stages(add_add),
            Stages {
                base: false,
                ours: true,
                theirs: true
            }
        );

        assert_eq!(parse_stages(""), Stages::default());
    }
}
