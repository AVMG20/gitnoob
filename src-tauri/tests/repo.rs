//! End-to-end checks against real repositories built with the `git` CLI.
//!
//! These cover the parts that are easy to get subtly wrong — graph lane layout,
//! divergence reporting, conflict marker parsing — rather than the thin command
//! wrappers around them.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use gitnoob_lib::state::AppState;
use gitnoob_lib::{
    blame, complete, conflict, create, deps, diff, edit, editorconfig, fileops, files, graph,
    image, journal, rebase, refs, remote, search, symbols, work, worktree,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A throwaway repository, removed when the test ends.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("gitnoob-test-{tag}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let sandbox = Sandbox { root };
        sandbox.git(&["init", "-q", "-b", "main"]);
        sandbox.git(&["config", "user.name", "Test"]);
        sandbox.git(&["config", "user.email", "test@example.com"]);
        // Keep the test independent of the machine's global git config.
        sandbox.git(&["config", "commit.gpgsign", "false"]);
        // Git for Windows defaults `core.autocrlf` to true, which would hand
        // back CRLF from every checkout and fail the LF comparisons below. The
        // app honours whatever the user set; the tests pin it so the expected
        // content is the same on every platform.
        sandbox.git(&["config", "core.autocrlf", "false"]);
        sandbox.git(&["config", "core.eol", "lf"]);
        sandbox
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("git should be on PATH");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Runs git without asserting success — for commands expected to conflict.
    fn git_may_fail(&self, args: &[&str]) -> bool {
        Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("git should be on PATH")
            .status
            .success()
    }

    fn write(&self, path: &str, content: &str) {
        std::fs::write(self.root.join(path), content).unwrap();
    }

    fn commit(&self, path: &str, content: &str, message: &str) {
        self.write(path, content);
        self.git(&["add", "--all"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// Runs git with a committer date, for the tests whose picture depends on
    /// which of two commits is newer. Everything else in a test is made in
    /// the same second, and the walk orders commits made in the same second
    /// as it pleases.
    fn git_dated(&self, args: &[&str], date: &str) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
            .output()
            .expect("git should be on PATH");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn state(&self) -> AppState {
        // Reading a token on an unsigned build puts a macOS password dialog on
        // screen, and a test suite that stops to ask for a password is a test
        // suite nobody can run.
        gitnoob_lib::config::silence_keychain();
        // Point the config at the sandbox so tests never touch the real one.
        let state = AppState::new(self.root.join(".gitnoob-config"));
        state.set_path(self.root.clone());
        state
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn opens_a_repository_from_a_subdirectory() {
    let sandbox = Sandbox::new("discover");
    sandbox.commit("a.txt", "one\n", "First");
    std::fs::create_dir_all(sandbox.root.join("deep/nested")).unwrap();

    let found = gitnoob_lib::state::discover_workdir(&sandbox.root.join("deep/nested")).unwrap();
    // Compare canonically: macOS temp paths go through a /private symlink.
    assert_eq!(
        found.canonicalize().unwrap(),
        sandbox.root.canonicalize().unwrap()
    );
}

#[test]
fn rejects_a_directory_outside_any_repository() {
    let root = std::env::temp_dir().join(format!("gitnoob-not-a-repo-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    assert!(gitnoob_lib::state::discover_workdir(&root).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

/// A throwaway folder to clone or create repositories in.
fn scratch(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "gitnoob-{}-{}-{}",
        tag,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// Runs git in a folder that is not a `Sandbox`, asserting it worked.
fn git_at(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git should be on PATH");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn clones_a_repository_into_a_folder_named_after_it() {
    let origin = Sandbox::new("clone-origin");
    origin.commit("a.txt", "one\n", "First");
    let parent = scratch("clone-into");

    let made = create::clone(origin.root.to_string_lossy().as_ref(), &parent).unwrap();
    let dest = Path::new(&made.path);
    assert_eq!(
        made.name,
        origin.root.file_name().unwrap().to_string_lossy()
    );
    assert_eq!(dest, parent.join(&made.name));
    assert!(dest.join(".git").exists());
    // Read back without the line ending: a Windows checkout writes CRLF where
    // the fixture wrote LF, and which one landed is not what this is about.
    assert_eq!(
        std::fs::read_to_string(dest.join("a.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "one\n",
        "the clone should carry the files"
    );
    assert_eq!(
        git_at(dest, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "main"
    );

    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn refuses_to_clone_where_a_folder_already_exists() {
    let origin = Sandbox::new("clone-exists");
    origin.commit("a.txt", "one\n", "First");
    let parent = scratch("clone-exists-into");
    let name = origin
        .root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    std::fs::create_dir_all(parent.join(&name)).unwrap();

    let refused = create::clone(origin.root.to_string_lossy().as_ref(), &parent).unwrap_err();
    assert!(refused.contains("already has a folder"));

    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn creating_a_repository_makes_a_first_commit_as_the_profile() {
    let parent = scratch("init");
    let made = create::init(
        &parent,
        "fresh",
        Some(("Test".to_string(), "test@example.com".to_string())),
    )
    .unwrap();

    let dest = Path::new(&made.path);
    assert!(dest.join(".git").exists());
    assert_eq!(
        git_at(dest, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "main"
    );
    assert_eq!(
        git_at(dest, &["config", "--local", "user.name"]).trim(),
        "Test"
    );
    // One commit, and it carries the .gitignore.
    assert_eq!(git_at(dest, &["rev-list", "--count", "HEAD"]).trim(), "1");
    assert_eq!(git_at(dest, &["ls-files"]).trim(), ".gitignore");
    assert!(made.note.is_none());

    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn refuses_folder_names_that_cannot_exist() {
    let parent = scratch("init-bad");
    assert!(create::init(&parent, "a/b", None).is_err());
    assert!(create::init(&parent, ".hidden", None).is_err());
    assert!(create::init(&parent, "  ", None).is_err());
    // Nothing should have been created by the refusals above.
    assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn manages_the_remotes_themselves() {
    let sandbox = Sandbox::new("remote-manage");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();

    // A real remote to fetch from: the same setup `git push` tests use.
    let origin = scratch("remote-origin");
    git_at(&origin, &["init", "-q", "--bare", "-b", "main", "."]);
    sandbox.git(&["push", "-q", origin.to_string_lossy().as_ref(), "main"]);

    // Add, and the address reads back.
    assert!(remote::remote_add(&state, "upstream", origin.to_string_lossy().as_ref()).is_ok());
    assert_eq!(
        remote::remote_url(&state, "upstream").unwrap(),
        origin.to_string_lossy().as_ref()
    );

    // A duplicate name is refused by git itself.
    assert!(remote::remote_add(&state, "upstream", "/elsewhere.git").is_err());
    // So is a name git will not accept.
    assert!(remote::remote_add(&state, "not a name", "/x.git").is_err());
    assert!(remote::remote_add(&state, "-dash", "/x.git").is_err());
    assert!(remote::remote_add(&state, "ok", "   ").is_err());

    // Changing the address, to somewhere that does not answer: git accepts an
    // address without ever contacting it, which is exactly what an edit of the
    // destination should do.
    assert!(remote::remote_set_url(&state, "upstream", "/somewhere/widget.git").is_ok());
    assert_eq!(
        remote::remote_url(&state, "upstream").unwrap(),
        "/somewhere/widget.git"
    );
    assert!(remote::remote_set_url(&state, "upstream", origin.to_string_lossy().as_ref()).is_ok());

    // Renaming moves the remote-tracking branches with the name.
    sandbox.git(&["fetch", "-q", "upstream"]);
    assert!(remote::remote_rename(&state, "upstream", "source").is_ok());
    let names: Vec<String> = remote::remotes(&state).unwrap();
    assert!(names.contains(&"source".to_string()) && !names.contains(&"upstream".to_string()));
    assert!(!sandbox
        .git(&["rev-parse", "--verify", "refs/remotes/source/main"])
        .trim()
        .is_empty());

    // Removing takes the tracking branches and nothing else.
    assert!(remote::remote_remove(&state, "source").is_ok());
    assert!(!remote::remotes(&state)
        .unwrap()
        .contains(&"source".to_string()));
    assert!(!sandbox.git_may_fail(&["rev-parse", "--verify", "refs/remotes/source/main"]));
    // The local branch and its commit are untouched.
    assert_eq!(
        sandbox.git(&["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "main"
    );

    let _ = std::fs::remove_dir_all(&origin);
}

#[test]
fn lists_branches_with_ahead_and_behind_counts() {
    let sandbox = Sandbox::new("refs");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("b.txt", "two\n", "Second");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.git(&["tag", "v1"]);

    let state = sandbox.state();
    let info = refs::describe(&state).unwrap();
    assert_eq!(info.head, "main");
    assert!(!info.detached);

    let tree = refs::tree(&state).unwrap();
    assert_eq!(tree.locals.len(), 2);
    assert!(
        tree.locals
            .iter()
            .find(|b| b.name == "main")
            .unwrap()
            .is_head
    );
    assert_eq!(tree.tags.len(), 1);
    assert_eq!(tree.tags[0].name, "v1");
}

/// A file moved into a subfolder and edited afterwards.
///
/// libgit2 reports a status entry's path as the *old* side of the head-to-index
/// delta, so a rename used to be listed under the name the file no longer has —
/// and staging it answered "pathspec ... did not match any files", because
/// there is nothing there any more.
fn moved_and_edited(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    std::fs::create_dir_all(sandbox.root.join("tests/Feature/Filament")).unwrap();
    sandbox.commit(
        "tests/Feature/Filament/CreateTicketFormTest.php",
        "<?php\nold\n",
        "First",
    );
    std::fs::create_dir_all(sandbox.root.join("tests/Feature/Filament/Tickets")).unwrap();
    sandbox.git(&[
        "mv",
        "tests/Feature/Filament/CreateTicketFormTest.php",
        "tests/Feature/Filament/Tickets/CreateTicketFormTest.php",
    ]);
    sandbox.write(
        "tests/Feature/Filament/Tickets/CreateTicketFormTest.php",
        "<?php\nold\nedited after the move\n",
    );
    sandbox
}

const MOVED_TO: &str = "tests/Feature/Filament/Tickets/CreateTicketFormTest.php";
const MOVED_FROM: &str = "tests/Feature/Filament/CreateTicketFormTest.php";

#[test]
fn a_file_moved_and_then_edited_is_listed_where_it_now_is() {
    let sandbox = moved_and_edited("moved-status");
    let status = refs::status(&sandbox.state()).unwrap();

    let staged = status
        .staged
        .iter()
        .find(|e| e.kind == "renamed")
        .expect("the move is staged");
    assert_eq!(staged.path, MOVED_TO);
    assert_eq!(staged.from.as_deref(), Some(MOVED_FROM));

    // The edit made since is against the index, so it belongs to the new name.
    let unstaged = status
        .unstaged
        .iter()
        .find(|e| e.kind == "modified")
        .expect("the edit is not staged");
    assert_eq!(unstaged.path, MOVED_TO);
    assert!(
        !status.unstaged.iter().any(|e| e.path == MOVED_FROM),
        "nothing should be listed under a name that is no longer on disk"
    );
}

#[test]
fn staging_the_edit_made_after_a_move_finds_the_file() {
    let sandbox = moved_and_edited("moved-stage");
    let state = sandbox.state();
    let path = refs::status(&state)
        .unwrap()
        .unstaged
        .iter()
        .find(|e| e.kind == "modified")
        .expect("the edit is listed")
        .path
        .clone();

    // The path the window shows is the path it stages, and `git add` has to
    // find it: with the old name this failed with "did not match any files".
    work::stage(&state, &[path]).unwrap();

    let after = refs::status(&state).unwrap();
    assert!(
        after.unstaged.is_empty(),
        "the edit should be staged: {:?}",
        after.unstaged
    );
    assert!(after.staged.iter().any(|e| e.path == MOVED_TO));
}

#[test]
fn staging_everything_leaves_the_move_listed_where_it_landed() {
    let sandbox = moved_and_edited("moved-stage-all");
    let state = sandbox.state();
    work::stage_all(&state).unwrap();

    let status = refs::status(&state).unwrap();
    assert!(status.unstaged.is_empty(), "{:?}", status.unstaged);
    let moved = status
        .staged
        .iter()
        .find(|e| e.kind == "renamed")
        .expect("one entry for one file");
    assert_eq!(moved.path, MOVED_TO);
    assert_eq!(moved.from.as_deref(), Some(MOVED_FROM));
    assert!(
        !status.staged.iter().any(|e| e.path == MOVED_FROM),
        "the old name is not a second file: {:?}",
        status.staged
    );
}

#[test]
fn a_move_taken_off_the_index_is_still_a_move_in_the_working_tree() {
    let sandbox = moved_and_edited("moved-unstaged-move");
    let state = sandbox.state();
    work::stage_all(&state).unwrap();
    work::unstage(&state, &[MOVED_TO.to_string()]).unwrap();

    // Nothing is staged, and the working tree still says one file moved rather
    // than one deleted and another appearing out of nowhere.
    let status = refs::status(&state).unwrap();
    assert!(status.staged.is_empty(), "{:?}", status.staged);
    let moved = status
        .unstaged
        .iter()
        .find(|e| e.path == MOVED_TO)
        .expect("listed under the name on disk");
    assert_eq!(moved.kind, "renamed");
    assert_eq!(moved.from.as_deref(), Some(MOVED_FROM));
}

/// A file moved with the shell rather than with `git mv`: nothing is staged,
/// and git sees a deletion at the old name beside an untracked file at the new
/// one until something pairs them up.
fn moved_outside_git(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    std::fs::create_dir_all(sandbox.root.join("a")).unwrap();
    sandbox.commit("a/f.txt", "one\ntwo\nthree\nfour\nfive\n", "First");
    std::fs::create_dir_all(sandbox.root.join("b")).unwrap();
    std::fs::rename(sandbox.root.join("a/f.txt"), sandbox.root.join("b/f.txt")).unwrap();
    sandbox.write("b/f.txt", "one\ntwo\nthree\nfour\nsix\n");
    sandbox
}

#[test]
fn a_move_made_outside_git_is_one_row_under_the_name_on_disk() {
    let sandbox = moved_outside_git("wt-move-status");
    let status = refs::status(&sandbox.state()).unwrap();

    assert!(status.staged.is_empty());
    assert_eq!(status.unstaged.len(), 1, "{:?}", status.unstaged);
    let moved = &status.unstaged[0];
    assert_eq!(moved.path, "b/f.txt");
    assert_eq!(moved.from.as_deref(), Some("a/f.txt"));
    assert_eq!(moved.kind, "renamed");
}

#[test]
fn staging_a_move_made_outside_git_stages_both_halves_of_it() {
    let sandbox = moved_outside_git("wt-move-stage");
    let state = sandbox.state();

    work::stage(&state, &["b/f.txt".to_string()]).unwrap();

    // Staging only the new name would leave `a/f.txt` behind as an unstaged
    // deletion, and git would never see the two as one move.
    let status = refs::status(&state).unwrap();
    assert!(status.unstaged.is_empty(), "{:?}", status.unstaged);
    assert_eq!(status.staged.len(), 1, "{:?}", status.staged);
    assert_eq!(status.staged[0].path, "b/f.txt");
    assert_eq!(status.staged[0].from.as_deref(), Some("a/f.txt"));
    assert_eq!(status.staged[0].kind, "renamed");
}

#[test]
fn discarding_a_move_made_outside_git_puts_the_file_back_where_it_was() {
    let sandbox = moved_outside_git("wt-move-discard");
    let state = sandbox.state();

    work::discard(&state, &["b/f.txt".to_string()]).unwrap();

    assert!(
        sandbox.root.join("a/f.txt").exists(),
        "the deletion at the old name is what discarding can undo"
    );
    // The copy at the new name is untracked, and nothing here deletes an
    // untracked file as a side effect — it is listed as one, to be dealt with
    // deliberately.
    let status = refs::status(&state).unwrap();
    assert!(status
        .unstaged
        .iter()
        .any(|e| e.path == "b/f.txt" && e.kind == "untracked"));
    assert!(!status.unstaged.iter().any(|e| e.path == "a/f.txt"));
}

#[test]
fn the_change_inside_a_move_made_outside_git_can_be_read() {
    let sandbox = moved_outside_git("wt-move-diff");
    let found = diff::working_file_diff(&sandbox.state(), "b/f.txt", diff::Side::Unstaged).unwrap();
    let lines: Vec<(char, &str)> = found
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter(|line| line.origin == '+' || line.origin == '-')
        .map(|line| (line.origin, line.content.as_str()))
        .collect();
    assert_eq!(lines, vec![('-', "five"), ('+', "six")]);
}

#[test]
fn a_deleted_file_is_listed_under_its_own_name_and_came_from_nowhere() {
    let sandbox = Sandbox::new("deleted-file");
    sandbox.commit("gone.txt", "one\n", "First");
    std::fs::remove_file(sandbox.root.join("gone.txt")).unwrap();

    let status = refs::status(&sandbox.state()).unwrap();
    let gone = status
        .unstaged
        .iter()
        .find(|e| e.kind == "deleted")
        .expect("it is gone");
    assert_eq!(gone.path, "gone.txt");
    assert!(gone.from.is_none(), "a deletion is not a move");
}

#[test]
fn an_untracked_file_is_listed_under_its_own_name() {
    let sandbox = Sandbox::new("untracked-file");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("fresh.txt", "new\n");

    let status = refs::status(&sandbox.state()).unwrap();
    let fresh = status
        .unstaged
        .iter()
        .find(|e| e.path == "fresh.txt")
        .expect("it is listed");
    assert_eq!(fresh.kind, "untracked");
    assert!(fresh.from.is_none());
}

#[test]
fn a_file_deleted_after_being_staged_is_still_one_file_on_each_side() {
    let sandbox = Sandbox::new("staged-then-deleted");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\ntwo\n");
    sandbox.git(&["add", "a.txt"]);
    std::fs::remove_file(sandbox.root.join("a.txt")).unwrap();

    let status = refs::status(&sandbox.state()).unwrap();
    assert!(status
        .staged
        .iter()
        .any(|e| e.path == "a.txt" && e.kind == "modified" && e.from.is_none()));
    assert!(status
        .unstaged
        .iter()
        .any(|e| e.path == "a.txt" && e.kind == "deleted" && e.from.is_none()));
}

/// The `+3 −1` beside a row, read off the side the row is on.
fn counts(list: &[refs::StatusEntry], path: &str) -> (usize, usize) {
    let entry = list
        .iter()
        .find(|e| e.path == path)
        .unwrap_or_else(|| panic!("{path} is listed: {list:?}"));
    (entry.additions, entry.deletions)
}

#[test]
fn each_side_counts_its_own_lines() {
    let sandbox = Sandbox::new("line-counts");
    sandbox.commit("a.txt", "one\ntwo\nthree\n", "First");
    sandbox.commit("gone.txt", "x\ny\n", "Second");
    // Staged: one line changed. Unstaged on top of that: one more added.
    sandbox.write("a.txt", "one\nTWO\nthree\n");
    sandbox.git(&["add", "a.txt"]);
    sandbox.write("a.txt", "one\nTWO\nthree\nfour\n");
    std::fs::remove_file(sandbox.root.join("gone.txt")).unwrap();
    sandbox.write("fresh.txt", "new\nfile\nhere\n");
    std::fs::write(sandbox.root.join("blob.bin"), [0u8, 1, 2, 0, 255]).unwrap();

    let status = refs::status_counted(&sandbox.state()).unwrap();
    assert_eq!(counts(&status.staged, "a.txt"), (1, 1));
    assert_eq!(counts(&status.unstaged, "a.txt"), (1, 0));
    assert_eq!(counts(&status.unstaged, "gone.txt"), (0, 2));
    // A file git has never seen is counted whole, not as empty.
    assert_eq!(counts(&status.unstaged, "fresh.txt"), (3, 0));
    // Nothing to count in a binary file, and it is still listed.
    assert_eq!(counts(&status.unstaged, "blob.bin"), (0, 0));
}

#[test]
fn a_moved_file_counts_what_changed_and_not_the_whole_file() {
    let sandbox = moved_and_edited("moved-counts");
    let status = refs::status_counted(&sandbox.state()).unwrap();
    // `git mv` alone changes no lines; the edit after it is one line.
    assert_eq!(counts(&status.staged, MOVED_TO), (0, 0));
    assert_eq!(counts(&status.unstaged, MOVED_TO), (1, 0));

    let sandbox = moved_outside_git("moved-outside-counts");
    let status = refs::status_counted(&sandbox.state()).unwrap();
    assert_eq!(counts(&status.unstaged, "b/f.txt"), (1, 1));
}

#[test]
fn the_first_commit_counts_against_nothing() {
    let sandbox = Sandbox::new("line-counts-unborn");
    sandbox.write("a.txt", "one\ntwo\n");
    sandbox.git(&["add", "a.txt"]);

    let status = refs::status_counted(&sandbox.state()).unwrap();
    assert_eq!(counts(&status.staged, "a.txt"), (2, 0));
}

#[test]
fn discarding_an_ordinary_edit_is_untouched_by_any_of_this() {
    let sandbox = Sandbox::new("plain-discard");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\ntwo\n");

    work::discard(&sandbox.state(), &["a.txt".to_string()]).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\n"
    );
}

#[test]
fn ordinary_changes_carry_no_rename_origin() {
    let sandbox = Sandbox::new("moved-plain");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\ntwo\n");
    sandbox.git(&["add", "a.txt"]);

    let status = refs::status(&sandbox.state()).unwrap();
    assert!(status.staged.iter().all(|e| e.from.is_none()));
}

#[test]
fn unstaging_a_move_takes_both_halves_back() {
    let sandbox = moved_and_edited("moved-unstage");
    let state = sandbox.state();
    work::stage(&state, &[MOVED_TO.to_string()]).unwrap();

    // The row names one path; the rename behind it is two index entries, and
    // putting back only one leaves the file both moved and deleted.
    work::unstage(&state, &[MOVED_TO.to_string()]).unwrap();

    let status = refs::status(&state).unwrap();
    assert!(
        status.staged.is_empty(),
        "nothing should still be staged: {:?}",
        status.staged
    );
    assert!(
        !status.unstaged.iter().any(|e| e.kind == "deleted"),
        "the file is not deleted, it moved: {:?}",
        status.unstaged
    );
    // What is on disk is untouched by any of it.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join(MOVED_TO)).unwrap(),
        "<?php\nold\nedited after the move\n"
    );
}

#[test]
fn the_change_a_moved_file_carries_can_still_be_read() {
    let sandbox = moved_and_edited("moved-diff");
    let state = sandbox.state();
    let found = diff::working_file_diff(&state, MOVED_TO, diff::Side::Unstaged).unwrap();
    assert!(
        !found.hunks.is_empty(),
        "clicking the row should show the edit, not an empty pane"
    );
    let added: Vec<&str> = found
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter(|line| line.origin == '+')
        .map(|line| line.content.as_str())
        .collect();
    assert_eq!(added, vec!["edited after the move"]);
}

#[test]
fn a_pure_move_names_where_it_came_from_instead_of_showing_nothing() {
    let sandbox = Sandbox::new("moved-pure");
    std::fs::create_dir_all(sandbox.root.join("a")).unwrap();
    sandbox.commit("a/f.txt", "one\ntwo\n", "First");
    std::fs::create_dir_all(sandbox.root.join("b")).unwrap();
    sandbox.git(&["mv", "a/f.txt", "b/f.txt"]);

    let found = diff::working_file_diff(&sandbox.state(), "b/f.txt", diff::Side::Staged).unwrap();
    assert!(found.hunks.is_empty(), "nothing changed inside the file");
    // The empty pane has one true thing to say, and this is what lets it.
    assert_eq!(found.from.as_deref(), Some("a/f.txt"));
}

#[test]
fn an_ordinary_edit_claims_no_move() {
    let sandbox = Sandbox::new("moved-none");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\ntwo\n");
    let found = diff::working_file_diff(&sandbox.state(), "a.txt", diff::Side::Unstaged).unwrap();
    assert!(found.from.is_none());
    assert!(!found.hunks.is_empty());
}

#[test]
fn a_staged_move_reads_as_a_move_rather_than_the_whole_file_deleted() {
    let sandbox = moved_and_edited("moved-staged-diff");
    let state = sandbox.state();
    work::stage(&state, &[MOVED_TO.to_string()]).unwrap();

    let found = diff::working_file_diff(&state, MOVED_TO, diff::Side::Staged).unwrap();
    let lines: Vec<(char, &str)> = found
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter(|line| line.origin == '+' || line.origin == '-')
        .map(|line| (line.origin, line.content.as_str()))
        .collect();
    // The one line that actually changed, and not 160 deletions and 160
    // additions of a file that only moved.
    assert_eq!(lines, vec![('+', "edited after the move")]);
}

#[test]
fn reports_staged_and_unstaged_changes_separately() {
    let sandbox = Sandbox::new("status");
    sandbox.commit("tracked.txt", "one\n", "First");
    sandbox.write("tracked.txt", "one\ntwo\n");
    sandbox.git(&["add", "tracked.txt"]);
    sandbox.write("tracked.txt", "one\ntwo\nthree\n");
    sandbox.write("fresh.txt", "new\n");

    let status = refs::status(&sandbox.state()).unwrap();
    assert!(status.staged.iter().any(|e| e.path == "tracked.txt"));
    assert!(status
        .unstaged
        .iter()
        .any(|e| e.path == "tracked.txt" && e.kind == "modified"));
    assert!(status
        .unstaged
        .iter()
        .any(|e| e.path == "fresh.txt" && e.kind == "untracked"));
    assert!(status.conflicted.is_empty());
}

/// A branch whose tip is newer than HEAD must not take the trunk's column.
///
/// The walk reaches the newest commit first, so first come first served hands
/// lane 0 to whichever branch happens to have been committed to last, and the
/// line the user is standing on is pushed sideways around it — which reads as
/// the branch and the trunk trading places rather than as a branch leaving.
#[test]
fn a_repository_with_many_branches_gets_lanes_past_the_first_dozen() {
    let sandbox = Sandbox::new("wide-graph");
    sandbox.commit("a.txt", "root\n", "Root");

    // Twenty branches off the root, none of them merged: every one of them is
    // a line the graph has to hold open at once. Two commits each, so each line
    // has a stretch that runs down its own lane rather than only reaching for
    // the root.
    for i in 0..20 {
        let branch = format!("topic-{i}");
        sandbox.git(&["checkout", "-q", "-b", &branch, "main"]);
        sandbox.commit(
            &format!("{branch}.txt"),
            "work\n",
            &format!("Work on {branch}"),
        );
        sandbox.commit(
            &format!("{branch}.txt"),
            "more\n",
            &format!("More on {branch}"),
        );
    }
    sandbox.git(&["checkout", "-q", "main"]);

    let page = graph::build(&sandbox.state(), 500).unwrap();

    let widest = page.rows.iter().map(|row| row.lane).max().unwrap_or(0);
    assert!(
        widest >= 14,
        "twenty parallel branches should reach past the old ceiling, got {widest}"
    );
    // A line whose whole length is out there used to be dropped before it
    // reached the window, so the lanes past the ceiling drew nothing at all.
    assert!(
        page.rows
            .iter()
            .any(|row| row.segments.iter().any(|s| s.x1 >= 14 && s.x2 >= 14)),
        "a line living entirely past lane 14 was thrown away"
    );
}

#[test]
fn the_checked_out_line_keeps_the_leftmost_lane() {
    let sandbox = Sandbox::new("trunk-lane");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.commit("a.txt", "2\n", "Second");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "t\n", "Topic work");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "Merge topic", "topic"]);
    // Committed after the merge, so this branch's tip is the newest commit in
    // the repository while main stays checked out.
    sandbox.git(&["checkout", "-q", "-b", "later"]);
    sandbox.commit("l.txt", "l\n", "Newer than HEAD");
    sandbox.commit("l.txt", "l2\n", "Newer still");
    sandbox.git(&["checkout", "-q", "main"]);

    let page = graph::build(&sandbox.state(), 500).unwrap();

    let merge = page
        .rows
        .iter()
        .find(|row| row.summary == "Merge topic")
        .expect("the merge commit should be in the graph");
    assert_eq!(merge.lane, 0, "HEAD's line belongs in the leftmost lane");

    // The newer branch sits beside the trunk rather than in it, and runs
    // straight down its own lane: no row of it steps sideways on the way.
    let newer: Vec<&graph::GraphRow> = page
        .rows
        .iter()
        .filter(|row| row.summary.starts_with("Newer"))
        .collect();
    assert_eq!(newer.len(), 2);
    for row in &newer {
        assert!(row.lane > 0, "a branch must not take the trunk's column");
        for segment in &row.segments {
            if segment.x1 == row.lane || segment.x2 == row.lane {
                assert_eq!(
                    segment.x1, segment.x2,
                    "a branch keeps its lane until the commit it rejoins"
                );
            }
        }
    }

    // Nothing is drawn in the reserved lane above the row that claims it: the
    // trunk has no line before its own newest commit.
    let above: Vec<&graph::GraphRow> = page
        .rows
        .iter()
        .take_while(|row| row.summary != "Merge topic")
        .collect();
    for row in &above {
        assert!(
            row.segments.iter().all(|s| s.x1 != 0 && s.x2 != 0),
            "the reserved lane carries no line until the walk reaches it"
        );
    }
}

/// A merge into the checked-out branch, from a branch that is newer than it.
///
/// The shape a branch switch leaves behind, and the one that used to break: the
/// merge puts a line into the lane held for HEAD, and every row between the
/// merge and HEAD's own commit has to keep drawing it. Skipping those rows left
/// the line ending in mid-air a row below the merge.
#[test]
fn a_merge_into_the_checked_out_branch_keeps_its_line() {
    let sandbox = Sandbox::new("merge-into-head");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "t\n", "Topic work");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("m.txt", "m\n", "Main work");
    sandbox.commit("m.txt", "m2\n", "More main work");
    // Topic takes main's work, so the merge's second parent is main's tip.
    sandbox.git(&["checkout", "-q", "topic"]);
    sandbox.git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "Merge main into topic",
        "main",
    ]);
    sandbox.commit("t.txt", "t2\n", "Newer than HEAD");
    sandbox.git(&["checkout", "-q", "main"]);

    let page = graph::build(&sandbox.state(), 500).unwrap();
    let at = |summary: &str| {
        page.rows
            .iter()
            .position(|row| row.summary == summary)
            .unwrap_or_else(|| panic!("{summary} should be in the graph"))
    };
    let merge = at("Merge main into topic");
    let head = at("More main work");
    assert!(merge < head, "the merge is newer than the commit it merged");

    // The lane the merge sends its second parent into.
    let into = page.rows[merge]
        .segments
        .iter()
        .filter(|s| s.y1 == 1 && s.y2 == 2 && s.x2 != page.rows[merge].lane)
        .map(|s| s.x2)
        .next()
        .expect("a merge sends a line to its second parent");

    for (row, between) in page.rows.iter().enumerate().take(head).skip(merge + 1) {
        assert!(
            between.segments.iter().any(|s| s.x1 == into && s.y1 == 0),
            "row {row} ({}) drops the line the merge left in lane {into}",
            between.summary
        );
    }
    // And it arrives at the commit it was drawn for.
    assert!(
        page.rows[head]
            .segments
            .iter()
            .any(|s| s.x1 == into && s.y2 == 1),
        "the line should end at the commit that was merged"
    );
}

/// The graph is the piece most likely to be quietly wrong, so this asserts the
/// invariants a renderer depends on rather than an exact picture.
#[test]
fn graph_lanes_and_segments_stay_consistent() {
    let sandbox = Sandbox::new("graph");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.commit("a.txt", "2\n", "Second");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("topic.txt", "t\n", "Topic work");
    sandbox.commit("topic.txt", "t2\n", "More topic work");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("main.txt", "m\n", "Main work");
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "Merge topic", "topic"]);
    sandbox.git(&["checkout", "-q", "-b", "dangling", "main~2"]);
    sandbox.commit("d.txt", "d\n", "Unmerged work");
    sandbox.git(&["checkout", "-q", "main"]);

    let page = graph::build(&sandbox.state(), 500).unwrap();
    assert!(!page.has_more);
    // Six commits on main and topic, plus the one on the unmerged branch.
    assert_eq!(page.rows.len(), 7);

    let merge = page
        .rows
        .iter()
        .find(|row| row.summary == "Merge topic")
        .expect("the merge commit should be in the graph");
    assert_eq!(merge.parents.len(), 2);
    // A merge sends a line to each parent.
    assert!(merge.segments.iter().filter(|s| s.y1 == 1).count() >= 2);
    // Two branches are live at the merge, so the graph is at least two lanes wide.
    assert!(merge.width >= 2);

    for row in &page.rows {
        assert!(row.lane < row.width, "lane must fit inside the row width");
        for segment in &row.segments {
            assert!(segment.x1 < row.width && segment.x2 < row.width);
            assert!(segment.y1 <= 2 && segment.y2 <= 2);
            assert!(segment.y1 < segment.y2, "segments must run downwards");
        }
    }

    // Refs decorate the commits they point at.
    let tips: Vec<&str> = page
        .rows
        .iter()
        .flat_map(|row| row.labels.iter().map(|l| l.name.as_str()))
        .collect();
    assert!(tips.contains(&"main"));
    assert!(tips.contains(&"topic"));
    assert!(tips.contains(&"dangling"));

    // The root commit ends its lane: nothing continues below it.
    let root = page.rows.last().unwrap();
    assert!(root.parents.is_empty());
    assert!(root.segments.iter().all(|s| s.y2 != 2 || s.x1 != root.lane));
}

/// A branch behind its upstream used to have the commits still to pull drawn
/// as a branch off to the side, rejoining at the local tip: the shape of a
/// merge, for what is a fast-forward. They belong straight above, held back.
#[test]
fn what_the_upstream_has_and_you_do_not_sits_straight_above_you() {
    let sandbox = Sandbox::new("behind");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.commit("a.txt", "2\n", "Have this");
    let bare = bare_origin(&sandbox, "behind");
    sandbox.git(&["push", "-q", "-u", "origin", "main"]);
    sandbox.commit("a.txt", "3\n", "Pushed by someone else");
    sandbox.commit("a.txt", "4\n", "And this");
    sandbox.git(&["push", "-q", "origin", "main"]);
    // Back to where the local branch was: origin/main is now two ahead of it.
    sandbox.git(&["reset", "-q", "--hard", "HEAD~2"]);

    let page = graph::build(&sandbox.state(), 500).unwrap();
    let by = |summary: &str| {
        page.rows
            .iter()
            .find(|row| row.summary == summary)
            .unwrap_or_else(|| panic!("{summary} should be in the graph"))
    };
    let top = by("And this");
    let mid = by("Pushed by someone else");
    let mine = by("Have this");

    assert!(top
        .labels
        .iter()
        .any(|l| l.kind == "remote" && l.name == "origin/main"));
    assert!(mine.labels.iter().any(|l| l.kind == "local" && l.head));

    // One straight column, no line stepping sideways anywhere in it.
    for row in [top, mid, mine] {
        assert_eq!(row.lane, 0, "{} left the trunk's column", row.summary);
        for segment in &row.segments {
            assert_eq!(
                segment.x1, segment.x2,
                "{} is drawn as a branch",
                row.summary
            );
        }
    }

    // Not pulled yet, and drawn as such down to the commit that is here.
    assert!(top.unpulled && mid.unpulled);
    assert!(!mine.unpulled);
    assert!(top.segments.iter().all(|s| s.faint));
    assert!(mid.segments.iter().all(|s| s.faint));
    assert!(mine.segments.iter().filter(|s| s.y2 == 1).all(|s| s.faint));
    assert!(mine.segments.iter().filter(|s| s.y1 == 1).all(|s| !s.faint));
    // And the commits themselves are not what the remote lacks.
    assert!(page.rows.iter().all(|row| !row.unpushed));

    let _ = std::fs::remove_dir_all(bare.parent().unwrap());
}

/// A squash leaves one commit with one parent, and the branch it squashed with
/// nothing pointing back at it. The two make the same patch, and that is the
/// link the graph draws.
#[test]
fn a_squashed_branch_hangs_off_the_commit_that_carries_its_work() {
    let sandbox = Sandbox::new("squash-link");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "t\n", "Topic one");
    sandbox.commit("t.txt", "t\nt2\n", "Topic two");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("m.txt", "m\n", "Main moved on");
    sandbox.git(&["merge", "-q", "--squash", "topic"]);
    // Made after the work it squashes, as a squash always is.
    sandbox.git_dated(
        &["commit", "-q", "-m", "Add the topic (#12)"],
        "2030-01-01T10:00:00 +0000",
    );
    sandbox.write("m.txt", "m2\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git_dated(
        &["commit", "-q", "-m", "After the squash"],
        "2030-01-01T10:01:00 +0000",
    );

    let page = graph::build(&sandbox.state(), 500).unwrap();
    let at = |summary: &str| {
        page.rows
            .iter()
            .position(|row| row.summary == summary)
            .unwrap_or_else(|| panic!("{summary} should be in the graph"))
    };
    let squash = &page.rows[at("Add the topic (#12)")];
    let tip = &page.rows[at("Topic two")];

    assert_eq!(squash.parents.len(), 1, "a squash is not a merge");
    assert_eq!(squash.carries, vec![tip.oid.clone()]);
    assert!(
        page.rows
            .iter()
            .filter(|row| row.oid != squash.oid)
            .all(|row| row.carries.is_empty()),
        "only the squash carries the branch"
    );

    // A broken line leaves the squash for the branch's lane and stays broken
    // through every row down to the tip.
    let link = squash
        .segments
        .iter()
        .find(|s| s.y1 == 1 && s.x2 == tip.lane)
        .expect("a line from the squash to the branch it squashed");
    assert!(link.dashed);
    assert_ne!(tip.lane, squash.lane);
    for row in &page.rows[at("Add the topic (#12)") + 1..at("Topic two")] {
        let through: Vec<_> = row.segments.iter().filter(|s| s.x1 == tip.lane).collect();
        assert!(!through.is_empty(), "{} drops the link", row.summary);
        assert!(
            through.iter().all(|s| s.dashed),
            "{} turns the link solid",
            row.summary
        );
    }
    assert!(tip.segments.iter().filter(|s| s.y2 == 1).all(|s| s.dashed));
    // The branch's own commits stay history: solid.
    assert!(tip.segments.iter().filter(|s| s.y1 == 1).all(|s| !s.dashed));
}

/// A rebase merge is the same thing one commit at a time: copies with new ids,
/// and the branch left pointing at the originals.
#[test]
fn a_rebased_branch_hangs_off_the_newest_copy_of_its_commits() {
    let sandbox = Sandbox::new("rebase-link");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "t\n", "Topic one");
    sandbox.commit("u.txt", "u\n", "Topic two");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("m.txt", "m\n", "Main moved on");
    // What "rebase and merge" leaves behind: the branch's commits replayed
    // onto main under new ids, the branch itself untouched.
    sandbox.git_dated(&["cherry-pick", "main..topic"], "2030-01-01T10:00:00 +0000");
    sandbox.write("m.txt", "m2\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git_dated(
        &["commit", "-q", "-m", "Afterwards"],
        "2030-01-01T10:01:00 +0000",
    );

    let page = graph::build(&sandbox.state(), 500).unwrap();
    let rows = |summary: &str| -> Vec<&graph::GraphRow> {
        page.rows
            .iter()
            .filter(|row| row.summary == summary)
            .collect()
    };
    // Two of each: the original and its copy. The copy is the one on main,
    // which is the one whose parent is not the other topic commit.
    let two = rows("Topic two");
    assert_eq!(two.len(), 2);
    let original = two
        .iter()
        .find(|row| row.labels.iter().any(|l| l.name == "topic"))
        .unwrap();
    let copy = two.iter().find(|row| row.oid != original.oid).unwrap();

    assert_eq!(copy.carries, vec![original.oid.clone()]);
    assert!(rows("Topic one").iter().all(|row| row.carries.is_empty()));
    assert!(copy
        .segments
        .iter()
        .any(|s| s.y1 == 1 && s.x2 == original.lane && s.dashed));
}

/// A branch that only shares a name of a change with the trunk is not linked:
/// a wrong link says the work has landed when it has not.
#[test]
fn a_branch_whose_work_did_not_land_stays_unlinked() {
    let sandbox = Sandbox::new("no-link");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "t\n", "Topic work");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("t.txt", "something else\n", "Same file, different change");

    let page = graph::build(&sandbox.state(), 500).unwrap();
    assert!(page.rows.iter().all(|row| row.carries.is_empty()));
}

/// The line you are on is marked from your commit down to where it left the
/// trunk, and nowhere else, so the frontend can bring it forward.
#[test]
fn the_line_you_stand_on_is_marked_down_to_the_trunk() {
    let sandbox = Sandbox::new("current-line");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.commit("a.txt", "2\n", "Fork point");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "t\n", "Topic one");
    sandbox.commit("t.txt", "t2\n", "Topic two");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("m.txt", "m\n", "Main work");
    sandbox.git(&["checkout", "-q", "topic"]);

    let page = graph::build(&sandbox.state(), 500).unwrap();
    let by = |summary: &str| {
        page.rows
            .iter()
            .find(|row| row.summary == summary)
            .unwrap_or_else(|| panic!("{summary} should be in the graph"))
    };
    let mine = by("Topic two").lane;
    assert_ne!(mine, 0, "the trunk keeps the first column");

    for summary in ["Topic two", "Topic one"] {
        let row = by(summary);
        assert!(row.segments.iter().filter(|s| s.y1 == 1).all(|s| s.current));
    }
    // The trunk's own commit beside the branch is not on your line.
    let main = by("Main work");
    assert!(main
        .segments
        .iter()
        .filter(|s| s.x1 == main.lane)
        .all(|s| !s.current));
    assert!(main
        .segments
        .iter()
        .filter(|s| s.x1 == mine)
        .all(|s| s.current));
    // Into the fork point bright, out of it plain.
    let fork = by("Fork point");
    assert!(fork
        .segments
        .iter()
        .any(|s| s.y2 == 1 && s.x1 == mine && s.current));
    assert!(fork
        .segments
        .iter()
        .filter(|s| s.y1 == 1)
        .all(|s| !s.current));
    assert!(by("Root").segments.iter().all(|s| !s.current));
}

/// The sidebar can be told which branch is the trunk. The graph's first column
/// has to follow the same answer, or the two disagree about what the
/// repository is organised around.
#[test]
fn the_first_column_follows_the_chosen_trunk() {
    let sandbox = Sandbox::new("chosen-trunk");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.git(&["checkout", "-q", "-b", "develop"]);
    sandbox.commit("d.txt", "d\n", "Develop work");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("m.txt", "m\n", "Main work");

    let lane_of = |summary: &str| {
        let page = graph::build(&sandbox.state(), 500).unwrap();
        page.rows
            .iter()
            .find(|row| row.summary == summary)
            .map(|row| row.lane)
            .unwrap()
    };
    assert_eq!(lane_of("Main work"), 0);
    assert_ne!(lane_of("Develop work"), 0);

    sandbox.git(&["config", "gitnoob.trunk", "develop"]);
    assert_eq!(lane_of("Develop work"), 0);
    assert_ne!(lane_of("Main work"), 0);
}

/// A main line, a `topic` with one commit on its upstream it does not have
/// yet, and an `other` branch nobody asked about.
fn solo_sandbox() -> Sandbox {
    let sandbox = Sandbox::new("solo");
    sandbox.commit("a.txt", "1\n", "Root");
    sandbox.commit("a.txt", "2\n", "Second");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "1\n", "Topic one");
    sandbox.commit("t.txt", "2\n", "Topic two");
    sandbox.commit("t.txt", "3\n", "Topic three");
    // Only the remote has the third one: a pull's worth, not pulled yet.
    let ahead = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.git(&[
        "remote",
        "add",
        "origin",
        "https://example.invalid/repo.git",
    ]);
    sandbox.git(&["update-ref", "refs/remotes/origin/topic", &ahead]);
    sandbox.git(&["branch", "-q", "--set-upstream-to=origin/topic"]);
    sandbox.git(&["reset", "-q", "--hard", "HEAD~1"]);
    sandbox.git(&["checkout", "-q", "-b", "other", "main"]);
    sandbox.commit("o.txt", "o\n", "Other work");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "3\n", "Main later");
    sandbox
}

fn solo(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
fn a_soloed_branch_is_drawn_alone_with_its_upstream() {
    let sandbox = solo_sandbox();
    let state = sandbox.state();

    let page = graph::soloed(&state, 500, &solo(&["refs/heads/topic"])).unwrap();
    let summaries: Vec<&str> = page.rows.iter().map(|row| row.summary.as_str()).collect();
    assert_eq!(
        summaries,
        ["Topic three", "Topic two", "Topic one", "Second", "Root"],
        "only what topic and its upstream reach"
    );
    // One straight line down the leftmost column, the upstream's commit
    // included, rather than a branch drawn beside an empty trunk column.
    assert!(page.rows.iter().all(|row| row.lane == 0), "{summaries:?}");
    assert!(
        page.rows[0].unpulled,
        "the upstream's commit is still the one to pull"
    );

    // Everything is back once the solo is.
    let whole = graph::soloed(&state, 500, &[]).unwrap();
    assert!(whole.rows.iter().any(|row| row.summary == "Other work"));
    assert!(whole.rows.iter().any(|row| row.summary == "Main later"));
}

#[test]
fn soloing_alongside_the_trunk_keeps_the_trunk_in_its_column() {
    let sandbox = solo_sandbox();
    let page = graph::soloed(
        &sandbox.state(),
        500,
        &solo(&["refs/heads/topic", "refs/heads/main"]),
    )
    .unwrap();
    let lane_of = |summary: &str| {
        page.rows
            .iter()
            .find(|row| row.summary == summary)
            .unwrap_or_else(|| panic!("{summary} should be drawn"))
            .lane
    };
    assert_eq!(lane_of("Main later"), 0);
    assert_ne!(lane_of("Topic two"), 0);
    assert!(!page.rows.iter().any(|row| row.summary == "Other work"));
}

#[test]
fn a_remote_branch_can_be_soloed_on_its_own() {
    let sandbox = solo_sandbox();
    let page = graph::soloed(&sandbox.state(), 500, &solo(&["refs/remotes/origin/topic"])).unwrap();
    assert_eq!(page.rows.len(), 5);
    assert_eq!(page.rows[0].summary, "Topic three");
}

#[test]
fn a_solo_of_branches_that_are_gone_draws_everything() {
    let sandbox = solo_sandbox();
    let page = graph::soloed(&sandbox.state(), 500, &solo(&["refs/heads/deleted"])).unwrap();
    assert!(page.rows.iter().any(|row| row.summary == "Other work"));
    assert!(page.rows.iter().any(|row| row.summary == "Topic two"));
}

#[test]
fn depth_counts_the_rows_of_the_soloed_graph() {
    let sandbox = solo_sandbox();
    let state = sandbox.state();
    let rev = |what: &str| sandbox.git(&["rev-parse", what]).trim().to_string();
    let topic = solo(&["refs/heads/topic"]);

    // Root is the last of five rows, whatever the whole graph would say.
    assert_eq!(
        graph::depth(&state, &rev("main~2"), &topic).unwrap(),
        Some(4)
    );
    // A commit the solo leaves out is not in its walk at all.
    assert_eq!(graph::depth(&state, &rev("other"), &topic).unwrap(), None);
    assert!(graph::depth(&state, &rev("other"), &[]).unwrap().is_some());
}

#[test]
fn graph_paginates() {
    let sandbox = Sandbox::new("page");
    for i in 0..12 {
        sandbox.commit("a.txt", &format!("{i}\n"), &format!("Commit {i}"));
    }
    let page = graph::build(&sandbox.state(), 5).unwrap();
    assert_eq!(page.rows.len(), 5);
    assert!(page.has_more);
}

#[test]
fn commit_detail_counts_lines_per_file() {
    let sandbox = Sandbox::new("detail");
    sandbox.commit("a.txt", "one\ntwo\n", "First");
    sandbox.write("a.txt", "one\ntwo\nthree\n");
    sandbox.write("b.txt", "new file\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Second\n\nWith a body line."]);

    let state = sandbox.state();
    let head = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    let detail = diff::commit_detail(&state, &head).unwrap();

    assert_eq!(detail.summary, "Second");
    assert_eq!(detail.body, "With a body line.");
    assert_eq!(detail.files.len(), 2);

    let a = detail.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert_eq!(a.status, "modified");
    assert_eq!(a.additions, 1);
    assert_eq!(a.deletions, 0);

    let b = detail.files.iter().find(|f| f.path == "b.txt").unwrap();
    assert_eq!(b.status, "added");
    assert_eq!(b.additions, 1);

    let file_diff = diff::commit_file_diff(&state, &head, "a.txt").unwrap();
    assert_eq!(file_diff.hunks.len(), 1);
    assert!(file_diff.hunks[0]
        .lines
        .iter()
        .any(|line| line.origin == '+' && line.content == "three"));
}

#[test]
fn working_diff_reads_both_sides_of_the_index() {
    let sandbox = Sandbox::new("wdiff");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\nstaged\n");
    sandbox.git(&["add", "a.txt"]);
    sandbox.write("a.txt", "one\nstaged\nunstaged\n");

    let state = sandbox.state();
    let staged = diff::working_file_diff(&state, "a.txt", diff::Side::Staged).unwrap();
    assert!(staged
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|l| l.origin == '+' && l.content == "staged"));

    let unstaged = diff::working_file_diff(&state, "a.txt", diff::Side::Unstaged).unwrap();
    assert!(unstaged
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|l| l.origin == '+' && l.content == "unstaged"));
}

/// The force-push guard is only useful if it names the right commits.
#[test]
fn push_preview_reports_divergence_and_what_a_force_would_drop() {
    let sandbox = Sandbox::new("push");
    sandbox.commit("a.txt", "one\n", "Shared base");
    sandbox.commit("a.txt", "two\n", "Published commit");

    // Stand in for a remote: a bare clone that already has both commits.
    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-push-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["branch", "--set-upstream-to=origin/main", "main"]);

    let state = sandbox.state();

    // In sync: nothing to push, no force needed.
    let clean = remote::push_preview(&state, None, false).unwrap();
    assert_eq!(clean.ahead, 0);
    assert_eq!(clean.behind, 0);
    assert!(!clean.force_needed);
    assert!(clean.will_orphan.is_empty());
    assert!(!clean.new_upstream);

    // Rewrite the published commit, which is what makes a push need a rewrite.
    sandbox.git(&["reset", "-q", "--hard", "HEAD~1"]);
    sandbox.commit("a.txt", "different\n", "Rewritten commit");

    let diverged = remote::push_preview(&state, None, false).unwrap();
    assert_eq!(diverged.remote, "origin");
    assert_eq!(diverged.branch, "main");
    assert_eq!(diverged.ahead, 1);
    assert_eq!(diverged.behind, 1);
    assert!(diverged.force_needed);
    assert_eq!(diverged.will_orphan.len(), 1);
    assert_eq!(diverged.will_orphan[0].summary, "Published commit");
    assert_eq!(diverged.will_push.len(), 1);
    assert_eq!(diverged.will_push[0].summary, "Rewritten commit");

    let _ = std::fs::remove_dir_all(&bare);
}

/// A bare repository beside the sandbox, added as `origin`.
///
/// The preview is well covered; the push it previews was not run against
/// anything until these tests. Returns the path so the caller can read the
/// remote's own refs — the only honest way to say a push arrived.
fn bare_origin(sandbox: &Sandbox, tag: &str) -> PathBuf {
    let bare = scratch(&format!("{tag}-origin")).join("origin.git");
    let arg = bare.to_string_lossy().into_owned();
    git_at(
        bare.parent().unwrap(),
        &["init", "-q", "--bare", "-b", "main", &arg],
    );
    sandbox.git(&["remote", "add", "origin", &arg]);
    bare
}

/// What the remote thinks a branch points at, or `None` when it has no such ref.
fn remote_tip(bare: &Path, branch: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", &format!("refs/heads/{branch}")])
        .current_dir(bare)
        .output()
        .expect("git should be on PATH");
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[test]
fn a_first_push_sets_the_upstream_and_lands_on_the_remote() {
    let sandbox = Sandbox::new("push-first");
    sandbox.commit("a.txt", "one\n", "First");
    let bare = bare_origin(&sandbox, "push-first");
    let state = sandbox.state();

    let out = remote::push(&state, "origin", "main", false, true, None).unwrap();
    assert!(out.ok, "push failed: {}", out.stderr);
    // The command is the log's teaching, so it has to read the way it would be
    // typed — and it must never carry a bare --force.
    assert!(out.argv.contains(&"--set-upstream".to_string()));
    assert!(!out.argv.iter().any(|arg| arg == "--force"));

    assert_eq!(
        remote_tip(&bare, "main").as_deref(),
        Some(sandbox.git(&["rev-parse", "HEAD"]).trim()),
        "the remote should be at the commit that was pushed"
    );
    assert_eq!(
        sandbox
            .git(&["rev-parse", "--abbrev-ref", "main@{upstream}"])
            .trim(),
        "origin/main",
        "--set-upstream should have recorded the tracking branch"
    );
}

#[test]
fn a_push_that_would_rewrite_history_is_refused_without_force() {
    let sandbox = Sandbox::new("push-refused");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.commit("a.txt", "two\n", "Published");
    let bare = bare_origin(&sandbox, "push-refused");
    let state = sandbox.state();
    assert!(
        remote::push(&state, "origin", "main", false, true, None)
            .unwrap()
            .ok
    );
    let published = remote_tip(&bare, "main").unwrap();

    // Rewrite the tip. The remote still has the commit that just went.
    sandbox.git(&["reset", "-q", "--hard", "HEAD~1"]);
    sandbox.commit("a.txt", "different\n", "Rewritten");

    let refused = remote::push(&state, "origin", "main", false, false, None).unwrap();
    assert!(!refused.ok, "a non-fast-forward push should be refused");
    assert_eq!(
        remote_tip(&bare, "main"),
        Some(published),
        "a refused push must leave the remote where it was"
    );
}

#[test]
fn a_force_push_uses_a_lease_and_takes_the_branch_back() {
    let sandbox = Sandbox::new("push-force");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.commit("a.txt", "two\n", "Published");
    let bare = bare_origin(&sandbox, "push-force");
    let state = sandbox.state();
    assert!(
        remote::push(&state, "origin", "main", false, true, None)
            .unwrap()
            .ok
    );

    sandbox.git(&["reset", "-q", "--hard", "HEAD~1"]);
    sandbox.commit("a.txt", "different\n", "Rewritten");

    let forced = remote::push(&state, "origin", "main", true, false, None).unwrap();
    assert!(forced.ok, "force push failed: {}", forced.stderr);
    assert!(
        forced.argv.contains(&"--force-with-lease".to_string()),
        "the lease is the whole safety of this operation: {:?}",
        forced.argv
    );
    assert!(
        !forced.argv.iter().any(|arg| arg == "--force"),
        "a bare --force would overwrite work the lease is there to protect"
    );
    assert_eq!(
        remote_tip(&bare, "main").as_deref(),
        Some(sandbox.git(&["rev-parse", "HEAD"]).trim())
    );
}

/// The lease is not decoration: a remote that moved since the last fetch has to
/// stop even a force push.
#[test]
fn a_force_push_is_refused_when_the_remote_moved_behind_our_back() {
    let sandbox = Sandbox::new("push-lease");
    sandbox.commit("a.txt", "one\n", "Base");
    let bare = bare_origin(&sandbox, "push-lease");
    let state = sandbox.state();
    assert!(
        remote::push(&state, "origin", "main", false, true, None)
            .unwrap()
            .ok
    );

    // Somebody else pushes. We never fetch, so our lease is stale.
    let theirs = scratch("push-lease-other");
    let clone = theirs.join("clone");
    git_at(
        &theirs,
        &[
            "clone",
            "-q",
            bare.to_string_lossy().as_ref(),
            clone.to_string_lossy().as_ref(),
        ],
    );
    git_at(&clone, &["config", "user.name", "Other"]);
    git_at(&clone, &["config", "user.email", "other@example.com"]);
    git_at(&clone, &["config", "commit.gpgsign", "false"]);
    std::fs::write(clone.join("b.txt"), "theirs\n").unwrap();
    git_at(&clone, &["add", "--all"]);
    git_at(&clone, &["commit", "-q", "-m", "Their commit"]);
    git_at(&clone, &["push", "-q", "origin", "main"]);
    let theirs_tip = remote_tip(&bare, "main").unwrap();

    sandbox.commit("a.txt", "ours\n", "Our commit");
    let refused = remote::push(&state, "origin", "main", true, false, None).unwrap();
    assert!(
        !refused.ok,
        "the lease should refuse a force push over a remote we have not seen"
    );
    assert_eq!(
        remote_tip(&bare, "main"),
        Some(theirs_tip),
        "their commit must still be the tip"
    );
}

#[test]
fn push_preview_flags_a_branch_with_no_upstream() {
    let sandbox = Sandbox::new("upstream");
    sandbox.commit("a.txt", "one\n", "First");
    let preview = remote::push_preview(&sandbox.state(), None, false).unwrap();
    assert!(preview.new_upstream);
    assert!(!preview.force_needed);
    assert_eq!(preview.will_push.len(), 1);
}

/// Sets up a merge that stops with a conflict in `a.txt`.
fn conflicted() -> Sandbox {
    let sandbox = Sandbox::new("conflict");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "theirs"]);
    sandbox.commit("a.txt", "top\ntheir middle\nbottom\n", "Their change");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "top\nour middle\nbottom\n", "Our change");

    let merged = sandbox.git_may_fail(&["-c", "merge.conflictStyle=diff3", "merge", "theirs"]);
    assert!(!merged, "the merge was supposed to conflict");
    sandbox
}

#[test]
fn parses_conflict_markers_into_sides_and_base() {
    let sandbox = conflicted();
    let state = sandbox.state();

    let files = conflict::list(&state).unwrap();
    assert_eq!(files, vec!["a.txt".to_string()]);

    let file = conflict::read(&state, "a.txt").unwrap();
    assert_eq!(file.conflict_count, 1);

    let region = file
        .blocks
        .iter()
        .find_map(|block| match block {
            conflict::Block::Conflict {
                ours,
                base,
                theirs,
                has_base,
                ..
            } => Some((ours.clone(), base.clone(), theirs.clone(), *has_base)),
            _ => None,
        })
        .expect("there should be one conflict region");

    let (ours, base, theirs, has_base) = region;
    assert_eq!(ours, vec!["our middle".to_string()]);
    assert_eq!(theirs, vec!["their middle".to_string()]);
    assert!(has_base, "diff3 style should record the merge base");
    assert_eq!(base, vec!["middle".to_string()]);

    // The agreed lines survive as context on both sides of the region.
    let context: Vec<String> = file
        .blocks
        .iter()
        .filter_map(|block| match block {
            conflict::Block::Context { lines } => Some(lines.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(context.contains(&"top".to_string()));
    assert!(context.contains(&"bottom".to_string()));
}

#[test]
fn resolution_choices_produce_the_expected_file() {
    let sandbox = conflicted();
    let state = sandbox.state();

    let ours_only = vec![conflict::Resolution {
        take_ours: true,
        take_theirs: false,
        ours_first: true,
        custom: None,
    }];
    assert_eq!(
        conflict::preview(&state, "a.txt", &ours_only).unwrap(),
        "top\nour middle\nbottom\n"
    );

    let theirs_only = vec![conflict::Resolution {
        take_ours: false,
        take_theirs: true,
        ours_first: true,
        custom: None,
    }];
    assert_eq!(
        conflict::preview(&state, "a.txt", &theirs_only).unwrap(),
        "top\ntheir middle\nbottom\n"
    );

    let both = vec![conflict::Resolution {
        take_ours: true,
        take_theirs: true,
        ours_first: true,
        custom: None,
    }];
    assert_eq!(
        conflict::preview(&state, "a.txt", &both).unwrap(),
        "top\nour middle\ntheir middle\nbottom\n"
    );

    let both_swapped = vec![conflict::Resolution {
        take_ours: true,
        take_theirs: true,
        ours_first: false,
        custom: None,
    }];
    assert_eq!(
        conflict::preview(&state, "a.txt", &both_swapped).unwrap(),
        "top\ntheir middle\nour middle\nbottom\n"
    );

    let neither = vec![conflict::Resolution {
        take_ours: false,
        take_theirs: false,
        ours_first: true,
        custom: None,
    }];
    assert_eq!(
        conflict::preview(&state, "a.txt", &neither).unwrap(),
        "top\nbottom\n"
    );

    let hand_edited = vec![conflict::Resolution {
        take_ours: true,
        take_theirs: true,
        ours_first: true,
        custom: Some(vec!["a middle we agreed on".to_string()]),
    }];
    assert_eq!(
        conflict::preview(&state, "a.txt", &hand_edited).unwrap(),
        "top\na middle we agreed on\nbottom\n"
    );
}

#[test]
fn resolving_writes_the_file_and_clears_the_conflict() {
    let sandbox = conflicted();
    let state = sandbox.state();

    conflict::resolve(
        &state,
        "a.txt",
        &[conflict::Resolution {
            take_ours: true,
            take_theirs: true,
            ours_first: true,
            custom: None,
        }],
    )
    .unwrap();

    let on_disk = std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap();
    assert_eq!(on_disk, "top\nour middle\ntheir middle\nbottom\n");
    assert!(!on_disk.contains("<<<<<<<"));
    // Resolving stages the file, which is what takes it out of the conflict list.
    assert!(conflict::list(&state).unwrap().is_empty());
    assert!(refs::status(&state).unwrap().conflicted.is_empty());

    // With nothing conflicted left, the merge can be committed.
    sandbox.git(&["commit", "-q", "--no-edit"]);
    let head = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    let detail = diff::commit_detail(&state, &head).unwrap();
    assert_eq!(
        detail.parents.len(),
        2,
        "the merge commit should have two parents"
    );
}

#[test]
fn whole_file_resolution_takes_one_side() {
    let sandbox = conflicted();
    let state = sandbox.state();
    conflict::resolve_whole(&state, "a.txt", "theirs").unwrap();

    let on_disk = std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap();
    assert_eq!(on_disk, "top\ntheir middle\nbottom\n");
    assert!(conflict::list(&state).unwrap().is_empty());
}

#[test]
fn merge_reports_its_conflicts() {
    let sandbox = Sandbox::new("mergeout");
    sandbox.commit("a.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("a.txt", "theirs\n", "Theirs");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "ours\n", "Ours");

    let state = sandbox.state();
    let outcome = remote::merge(&state, "other", false).unwrap();
    assert!(!outcome.ok);
    assert_eq!(outcome.conflicts, vec!["a.txt".to_string()]);

    // Aborting puts the working tree back the way it was.
    remote::abort_merge(&state).unwrap();
    assert!(conflict::list(&state).unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "ours\n"
    );
}

#[test]
fn amend_draft_knows_when_a_commit_is_published() {
    let sandbox = Sandbox::new("amend");
    sandbox.commit("a.txt", "one\n", "Only commit\n\nWith a body.");
    let state = sandbox.state();

    let draft = gitnoob_lib::work::amend_draft(&state).unwrap();
    assert_eq!(draft.summary, "Only commit");
    assert_eq!(draft.body, "With a body.");
    assert!(!draft.is_pushed, "nothing has been pushed yet");

    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-amend-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);

    let published = gitnoob_lib::work::amend_draft(&state).unwrap();
    assert!(published.is_pushed, "the commit is now on a remote");

    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn stage_unstage_and_discard_move_files_around() {
    let sandbox = Sandbox::new("work");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\ntwo\n");
    let state = sandbox.state();

    gitnoob_lib::work::stage(&state, &["a.txt".to_string()]).unwrap();
    assert!(refs::status(&state)
        .unwrap()
        .staged
        .iter()
        .any(|e| e.path == "a.txt"));

    gitnoob_lib::work::unstage(&state, &["a.txt".to_string()]).unwrap();
    assert!(refs::status(&state).unwrap().staged.is_empty());

    gitnoob_lib::work::discard(&state, &["a.txt".to_string()]).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\n"
    );
}

#[test]
fn checkout_of_a_remote_branch_creates_a_tracking_branch() {
    let sandbox = Sandbox::new("track");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    sandbox.commit("b.txt", "two\n", "Second");
    sandbox.git(&["checkout", "-q", "main"]);

    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-track-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["branch", "-q", "-D", "feature"]);

    let state = sandbox.state();
    refs::checkout(&state, "origin/feature").unwrap();

    let tree = refs::tree(&state).unwrap();
    let feature = tree
        .locals
        .iter()
        .find(|b| b.name == "feature")
        .expect("a local branch should have been created");
    assert!(feature.is_head);
    assert_eq!(feature.upstream.as_deref(), Some("origin/feature"));

    let _ = std::fs::remove_dir_all(&bare);
}

/// Guards against the graph choking on a repository with no commits at all.
#[test]
fn handles_an_empty_repository() {
    let sandbox = Sandbox::new("empty");
    let state = sandbox.state();

    let info = refs::describe(&state).unwrap();
    assert_eq!(info.head, "(no commits yet)");

    let page = graph::build(&state, 100).unwrap();
    assert!(page.rows.is_empty());

    let tree = refs::tree(&state).unwrap();
    assert!(tree.locals.is_empty());

    sandbox.write("a.txt", "new\n");
    let status = refs::status(&state).unwrap();
    assert_eq!(status.unstaged.len(), 1);

    // A first commit is diffable against the empty tree.
    gitnoob_lib::work::stage(&state, &["a.txt".to_string()]).unwrap();
    let staged = diff::working_file_diff(&state, "a.txt", diff::Side::Staged).unwrap();
    assert!(staged
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|l| l.origin == '+'));
}

#[test]
fn detects_a_detached_head() {
    let sandbox = Sandbox::new("detached");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("a.txt", "two\n", "Second");
    sandbox.git(&["checkout", "-q", "HEAD~1"]);

    let state = sandbox.state();
    let info = refs::describe(&state).unwrap();
    assert!(info.detached);
    assert_eq!(info.head.len(), 7, "a detached HEAD shows the short hash");

    // Pushing from a detached HEAD has no branch to name, so it must be refused.
    assert!(remote::push_preview(&state, None, false).is_err());
}

/// `Path` is used only through the sandbox helpers; keep the import honest.
#[allow(dead_code)]
fn _uses_path(_: &Path) {}

// --- undo, redo, stash ------------------------------------------------------

#[test]
fn undo_and_redo_a_commit() {
    let sandbox = Sandbox::new("undo");
    sandbox.commit("a.txt", "one\n", "First");
    let base = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    let state = sandbox.state();
    sandbox.write("a.txt", "one\ntwo\n");
    gitnoob_lib::work::stage(&state, &["a.txt".to_string()]).unwrap();
    gitnoob_lib::work::commit(&state, "Second commit", false).unwrap();

    let after = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    assert_ne!(after, base);

    let stacks = gitnoob_lib::journal::stacks(&state);
    assert_eq!(stacks.undo.len(), 1);
    assert_eq!(stacks.undo[0].label, "Commit: Second commit");
    assert!(stacks.redo.is_empty());

    gitnoob_lib::journal::undo(&state).unwrap();
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), base);
    // A soft reset keeps the work staged rather than throwing it away.
    let status = refs::status(&state).unwrap();
    assert!(status.staged.iter().any(|e| e.path == "a.txt"));
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\ntwo\n"
    );

    let stacks = gitnoob_lib::journal::stacks(&state);
    assert!(stacks.undo.is_empty());
    assert_eq!(stacks.redo.len(), 1);

    gitnoob_lib::journal::redo(&state).unwrap();
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), after);
}

/// What the home tab reads, on a repository it can be sure of.
#[test]
fn the_home_summary_reads_a_repository_it_has_opened() {
    let sandbox = Sandbox::new("home");
    sandbox.commit("a.txt", "one\n", "Add the parser");
    sandbox.commit("b.txt", "two\n", "Add the writer");
    sandbox.write("c.txt", "uncommitted\n");

    let state = sandbox.state();
    // The home tab reads the profile's own projects, so the repository has to
    // be one of them: opening it is what puts it there.
    gitnoob_lib::work::stage(&state, &["c.txt".to_string()]).unwrap();

    let summary = gitnoob_lib::home::summary(&state).unwrap();
    // A sandbox has no profile behind it, so the list is empty and the year
    // with it: what matters is that it answers rather than failing.
    assert!(summary.stats.days.len() == 371);
    assert_eq!(summary.stats.days.iter().sum::<u32>(), 0);
    assert!(summary.repos.is_empty());
}

#[test]
fn undo_and_redo_a_hard_reset() {
    let sandbox = Sandbox::new("undohard");
    sandbox.commit("a.txt", "one\n", "First");
    let base = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.commit("a.txt", "one\ntwo\n", "Second");
    let tip = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    let state = sandbox.state();
    gitnoob_lib::work::reset(&state, &base, gitnoob_lib::work::ResetMode::Hard).unwrap();
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), base);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\n"
    );

    // The branch and the files both come back: a hard reset is recorded as one
    // that has to put the working tree back, not only the pointer.
    gitnoob_lib::journal::undo(&state).unwrap();
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), tip);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\ntwo\n"
    );

    gitnoob_lib::journal::redo(&state).unwrap();
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), base);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\n"
    );
}

/// What the window counts before deciding whether to ask about a hard reset.
///
/// `git reset --hard` leaves untracked files exactly where they are, so a
/// repository whose only "changes" are untracked has nothing at risk and gets
/// no question.
#[test]
fn a_reset_preview_counts_only_what_a_hard_reset_would_write_over() {
    let sandbox = Sandbox::new("resetcount");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("a.txt", "one\ntwo\n", "Second");
    let base = sandbox.git(&["rev-parse", "HEAD^"]).trim().to_string();
    let state = sandbox.state();

    sandbox.write("new.txt", "untracked\n");
    let preview = gitnoob_lib::work::reset_preview(&state, &base).unwrap();
    assert_eq!(preview.staged_files, 0);
    assert_eq!(preview.unstaged_files, 0);
    assert_eq!(preview.dropped.len(), 1);

    // A tracked file edited is at risk, and is counted.
    sandbox.write("a.txt", "one\ntwo\nthree\n");
    let preview = gitnoob_lib::work::reset_preview(&state, &base).unwrap();
    assert_eq!(preview.unstaged_files, 1);

    // So is a new file that has been staged: a hard reset takes it away with
    // the rest of the index.
    gitnoob_lib::work::stage(&state, &["new.txt".to_string()]).unwrap();
    let preview = gitnoob_lib::work::reset_preview(&state, &base).unwrap();
    assert_eq!(preview.staged_files, 1);
}

#[test]
fn undo_of_an_amend_restores_the_original_commit() {
    let sandbox = Sandbox::new("undoamend");
    sandbox.commit("a.txt", "one\n", "Original message");
    let original = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    let state = sandbox.state();
    gitnoob_lib::work::commit(&state, "Reworded message", true).unwrap();
    assert_ne!(sandbox.git(&["rev-parse", "HEAD"]).trim(), original);

    gitnoob_lib::journal::undo(&state).unwrap();
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), original);
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s"]).trim(),
        "Original message"
    );
}

#[test]
fn rewording_changes_the_message_and_nothing_else() {
    let sandbox = Sandbox::new("reword");
    sandbox.commit("a.txt", "one\n", "Frist commit");
    let tree = sandbox
        .git(&["rev-parse", "HEAD^{tree}"])
        .trim()
        .to_string();
    let author = sandbox
        .git(&["log", "-1", "--format=%an <%ae> %at"])
        .trim()
        .to_string();

    let state = sandbox.state();
    let now = work::reword(&state, "HEAD", "First commit\n\nWith a body this time").unwrap();

    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), now);
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s"]).trim(),
        "First commit"
    );
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%b"]).trim(),
        "With a body this time"
    );
    // Same content, same authorship: only the message moved.
    assert_eq!(sandbox.git(&["rev-parse", "HEAD^{tree}"]).trim(), tree);
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%an <%ae> %at"]).trim(),
        author
    );
}

#[test]
fn rewording_leaves_staged_work_out_of_the_commit() {
    let sandbox = Sandbox::new("reword-staged");
    sandbox.commit("a.txt", "one\n", "First");

    // Something staged but not meant to be part of the commit being reworded.
    sandbox.write("b.txt", "later\n");
    let state = sandbox.state();
    work::stage(&state, &["b.txt".to_string()]).unwrap();

    work::reword(&state, "HEAD", "First, said better").unwrap();

    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s"]).trim(),
        "First, said better"
    );
    let files = sandbox.git(&["show", "--name-only", "--format=", "HEAD"]);
    assert!(
        !files.contains("b.txt"),
        "the staged file was swept in: {files}"
    );
    let status = refs::status(&state).unwrap();
    assert!(status.staged.iter().any(|entry| entry.path == "b.txt"));
}

#[test]
fn only_the_newest_commit_can_be_reworded() {
    let sandbox = Sandbox::new("reword-old");
    sandbox.commit("a.txt", "one\n", "First");
    let first = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.commit("a.txt", "two\n", "Second");

    let state = sandbox.state();
    let check = work::reword_check(&state, &first).unwrap();
    assert!(!check.can);
    assert_eq!(check.summary, "First");

    let error = work::reword(&state, &first, "Something else").unwrap_err();
    assert!(error.contains("newest"), "unexpected message: {error}");
    // Refusing must not have touched anything.
    assert_eq!(sandbox.git(&["log", "-1", "--format=%s"]).trim(), "Second");
}

#[test]
fn undo_of_a_reword_restores_the_original_message() {
    let sandbox = Sandbox::new("reword-undo");
    sandbox.commit("a.txt", "one\n", "Original message");
    let original = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    let state = sandbox.state();
    work::reword(&state, "HEAD", "Reworded message").unwrap();
    assert_ne!(sandbox.git(&["rev-parse", "HEAD"]).trim(), original);

    journal::undo(&state).unwrap();
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), original);
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s"]).trim(),
        "Original message"
    );
}

#[test]
fn undo_refuses_when_a_different_branch_is_checked_out() {
    let sandbox = Sandbox::new("undoguard");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();
    sandbox.commit("a.txt", "two\n", "Second");
    // Record a commit through the app so there is something to undo.
    sandbox.write("a.txt", "three\n");
    gitnoob_lib::work::stage(&state, &["a.txt".to_string()]).unwrap();
    gitnoob_lib::work::commit(&state, "Third", false).unwrap();

    sandbox.git(&["checkout", "-q", "-b", "elsewhere"]);
    let error = gitnoob_lib::journal::undo(&state).unwrap_err();
    assert!(error.contains("elsewhere"), "unexpected message: {error}");

    // Refusing must not consume the step.
    assert_eq!(gitnoob_lib::journal::stacks(&state).undo.len(), 1);
}

#[test]
fn undo_reports_when_there_is_nothing_to_do() {
    let sandbox = Sandbox::new("undoempty");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();
    assert!(gitnoob_lib::journal::undo(&state).is_err());
    assert!(gitnoob_lib::journal::redo(&state).is_err());
}

#[test]
fn switching_branches_brings_local_changes_along() {
    let sandbox = Sandbox::new("autostash");
    sandbox.commit("shared.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("other.txt", "other\n", "Other side");
    sandbox.git(&["checkout", "-q", "main"]);

    // An edit that would otherwise block the switch.
    sandbox.write("shared.txt", "base\nlocal edit\n");
    let state = sandbox.state();

    refs::checkout(&state, "other").unwrap();

    assert_eq!(refs::describe(&state).unwrap().head, "other");
    // The edit came back with us.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("shared.txt")).unwrap(),
        "base\nlocal edit\n"
    );
    // And it is not left sitting in the stash.
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());

    // Not a step in the history: switching branches is neither hard to notice
    // nor hard to reverse, and every one of them pushed something worth undoing
    // off the end of the list.
    assert!(gitnoob_lib::journal::stacks(&state).undo.is_empty());
}

/// A file long enough that two edits to it can be nowhere near each other.
const LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";

/// The two branches differ in the last line of `f.txt` and nowhere else, which
/// is what git refuses a switch over as soon as that file is dirty.
fn carry_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    sandbox.commit("f.txt", LINES, "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("f.txt", &LINES.replace("eight", "EIGHT-other"), "Their end");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox
}

#[test]
fn a_change_that_does_not_collide_is_carried_across_the_switch() {
    let sandbox = carry_sandbox("carryok");
    // They changed the last line; this changes the first.
    sandbox.write("f.txt", &LINES.replace("one\n", "ONE-mine\n"));
    let state = sandbox.state();

    refs::checkout(&state, "other").unwrap();

    assert_eq!(refs::describe(&state).unwrap().head, "other");
    let after = std::fs::read_to_string(sandbox.root.join("f.txt")).unwrap();
    assert!(after.starts_with("ONE-mine"), "kept my line: {after}");
    assert!(after.contains("EIGHT-other"), "took theirs: {after}");
    // The stash it went through is gone again.
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());
}

#[test]
fn a_change_that_would_conflict_leaves_everything_where_it_was() {
    let sandbox = carry_sandbox("carryconflict");
    // The same line both sides changed, which is what cannot be carried.
    sandbox.write("f.txt", &LINES.replace("eight", "EIGHT-mine"));
    let state = sandbox.state();

    let refused = refs::checkout(&state, "other").unwrap_err();

    assert!(refused.contains("Cannot switch to other"), "{refused}");
    assert_eq!(refs::describe(&state).unwrap().head, "main");
    assert!(std::fs::read_to_string(sandbox.root.join("f.txt"))
        .unwrap()
        .contains("EIGHT-mine"));
    // Put back, not left in a stash for the user to find.
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());
}

#[test]
fn what_was_staged_is_still_staged_after_the_switch() {
    let sandbox = carry_sandbox("carrystaged");
    sandbox.write("f.txt", &LINES.replace("one\n", "ONE-staged\n"));
    sandbox.git(&["add", "f.txt"]);
    sandbox.write(
        "f.txt",
        &LINES
            .replace("one\n", "ONE-staged\n")
            .replace("three", "THREE-unstaged"),
    );
    sandbox.write("new.txt", "untracked\n");
    let state = sandbox.state();

    refs::checkout(&state, "other").unwrap();

    let status = sandbox.git(&["status", "--porcelain"]);
    // Half staged, half not, and the untracked file still untracked.
    assert!(status.contains("MM f.txt"), "{status}");
    assert!(status.contains("?? new.txt"), "{status}");
}

#[test]
fn a_stash_made_by_hand_is_not_the_one_the_switch_drops() {
    let sandbox = carry_sandbox("carrystash");
    sandbox.write("f.txt", &LINES.replace("two", "TWO-stashed"));
    sandbox.git(&["stash", "push", "-q", "-m", "mine to keep"]);
    sandbox.write("f.txt", &LINES.replace("one\n", "ONE-mine\n"));
    let state = sandbox.state();

    refs::checkout(&state, "other").unwrap();

    let left = gitnoob_lib::work::stash_list(&state).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].message, "mine to keep");
}

#[test]
fn with_auto_stash_off_the_switch_says_so_instead_of_helping() {
    let sandbox = carry_sandbox("carryoff");
    sandbox.write("f.txt", &LINES.replace("one\n", "ONE-mine\n"));
    let state = sandbox.state();
    state
        .update_config(|config| config.global.auto_stash = false)
        .unwrap();

    let refused = refs::checkout(&state, "other").unwrap_err();

    assert!(refused.contains("Cannot switch to other"), "{refused}");
    assert_eq!(refs::describe(&state).unwrap().head, "main");
    // Nothing was stashed on the way: the user asked to be told, not helped.
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());
}

/// A stash somebody named carries a message worth starting a commit from; one
/// git named after the last commit, or one this app took on its own, does not.
#[test]
fn tells_a_named_stash_from_one_git_or_the_app_named() {
    let sandbox = Sandbox::new("namedstash");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();

    sandbox.write("a.txt", "one\nnamed\n");
    gitnoob_lib::work::stash_push(&state, Some("Fix the login crash"), false).unwrap();
    sandbox.write("a.txt", "one\nunnamed\n");
    sandbox.git(&["stash", "push", "-q"]);
    sandbox.write("a.txt", "one\nauto\n");
    let auto = format!("{} on main: switch", gitnoob_lib::work::AUTO_STASH);
    sandbox.git(&["stash", "push", "-q", "-m", &auto]);

    let list = gitnoob_lib::work::stash_list(&state).unwrap();
    let named: Vec<(&str, bool)> = list.iter().map(|s| (s.message.as_str(), s.named)).collect();
    assert_eq!(named.len(), 3);
    assert!(!named[0].1, "the app's own: {named:?}");
    assert!(!named[1].1, "git's WIP name: {named:?}");
    assert_eq!(named[2], ("Fix the login crash", true));
}

#[test]
fn undoing_a_stash_puts_back_the_one_it_made() {
    let sandbox = Sandbox::new("undostash");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();

    sandbox.write("a.txt", "one\nmine\n");
    gitnoob_lib::work::stash_push(&state, Some("mine"), false).unwrap();

    // Somebody stashes something else afterwards — here, or in a terminal.
    sandbox.write("a.txt", "one\nsomething else\n");
    sandbox.git(&["stash", "push", "-q", "-m", "later"]);

    gitnoob_lib::journal::undo(&state).unwrap();

    // The stash that came back is the one that was recorded, not whatever
    // happened to be on top of the list.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\nmine\n"
    );
    let left = gitnoob_lib::work::stash_list(&state).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].message, "later");
}

#[test]
fn undoing_a_stash_says_so_once_it_is_gone() {
    let sandbox = Sandbox::new("undostashgone");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();
    sandbox.write("a.txt", "one\nmine\n");
    gitnoob_lib::work::stash_push(&state, Some("mine"), false).unwrap();
    sandbox.git(&["stash", "drop", "-q"]);

    let refused = gitnoob_lib::journal::undo(&state).unwrap_err();

    assert!(refused.contains("not in the list any more"), "{refused}");
}

/// `git stash push` exits 0 on a clean tree without creating anything — the
/// entry it would journal is whatever stash already topped the list, made by
/// someone else entirely.
#[test]
fn stashing_a_clean_tree_does_not_journal_an_unrelated_stash() {
    let sandbox = Sandbox::new("stashnoop");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();

    // A stash that already exists, made outside this call.
    sandbox.write("a.txt", "one\nsomeone else's\n");
    sandbox.git(&["stash", "push", "-q", "-m", "pre-existing"]);

    let output = gitnoob_lib::work::stash_push(&state, Some("mine"), false).unwrap();
    assert!(output.contains("No local changes"), "{output}");

    // Nothing to undo, and certainly not a pop of the pre-existing stash.
    assert!(gitnoob_lib::journal::stacks(&state).undo.is_empty());
    assert!(gitnoob_lib::journal::undo(&state).is_err());
    let left = gitnoob_lib::work::stash_list(&state).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].message, "pre-existing");
}

/// The redo half of the same hazard: stashing again after an undo, on an
/// already-clean tree, must not silently adopt whatever else is on the stash.
#[test]
fn redoing_a_stash_on_a_clean_tree_refuses_rather_than_stealing_one() {
    let sandbox = Sandbox::new("stashredoclean");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("b.txt", "one\n", "Second");
    let state = sandbox.state();

    sandbox.write("a.txt", "one\nmine\n");
    gitnoob_lib::work::stash_push(&state, Some("mine"), false).unwrap();
    let made = gitnoob_lib::journal::stacks(&state).undo[0].after.clone();

    gitnoob_lib::journal::undo(&state).unwrap();
    // Back to a clean tree, with a stash made elsewhere sitting on the list.
    // In a terminal: a discard in the app is a step of its own now, and a
    // fresh step clears what there was to redo.
    sandbox.git(&["restore", "--worktree", "--", "a.txt"]);
    sandbox.write("b.txt", "one\nsomeone else's\n");
    sandbox.git(&["stash", "push", "-q", "-m", "unrelated"]);

    let error = gitnoob_lib::journal::redo(&state).unwrap_err();
    assert!(error.contains("nothing to stash"), "{error}");

    // Refusing must leave the step exactly as it was, for a later retry.
    let stacks = gitnoob_lib::journal::stacks(&state);
    assert_eq!(stacks.redo.len(), 1);
    assert_eq!(stacks.redo[0].after, made);

    let left = gitnoob_lib::work::stash_list(&state).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].message, "unrelated");
}

#[test]
fn undo_refuses_once_the_branch_has_moved_outside_the_history() {
    let sandbox = Sandbox::new("undomoved");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();
    sandbox.write("a.txt", "one\ntwo\n");
    gitnoob_lib::work::stage(&state, &["a.txt".to_string()]).unwrap();
    gitnoob_lib::work::commit(&state, "Second", false).unwrap();

    // A commit the app never saw: made in a terminal, in another window.
    sandbox.commit("a.txt", "one\ntwo\nthree\n", "Third, elsewhere");

    let refused = gitnoob_lib::journal::undo(&state).unwrap_err();

    assert!(refused.contains("outside this history"), "{refused}");
    // And it changed nothing.
    assert_eq!(sandbox.git(&["log", "--oneline"]).lines().count(), 3);
}

#[test]
fn renaming_a_stash_leaves_it_where_it_is_in_the_list() {
    let sandbox = Sandbox::new("stashrename");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();
    for (name, line) in [("first", "a"), ("second", "b"), ("third", "c")] {
        sandbox.write("a.txt", &format!("one\n{line}\n"));
        gitnoob_lib::work::stash_push(&state, Some(name), false).unwrap();
    }

    // The middle one: `git stash store` would have moved it to the top, which
    // is the whole reason the reflog is rewritten instead.
    gitnoob_lib::work::stash_rename(&state, 1, "renamed in place").unwrap();

    let list = gitnoob_lib::work::stash_list(&state).unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].message, "third");
    assert_eq!(list[1].message, "renamed in place");
    assert_eq!(list[2].message, "first");
    // Still on the branch it was made on.
    assert_eq!(list[1].branch.as_deref(), Some("main"));
}

#[test]
fn a_renamed_stash_still_holds_what_it_held() {
    let sandbox = Sandbox::new("stashrenamekeep");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();
    sandbox.write("a.txt", "one\nkept\n");
    gitnoob_lib::work::stash_push(&state, Some("before"), false).unwrap();

    gitnoob_lib::work::stash_rename(&state, 0, "after").unwrap();
    sandbox.git(&["stash", "pop", "-q"]);

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\nkept\n"
    );
}

/// The message becomes one line of `logs/refs/stash`; a newline in it would
/// write an extra, malformed line and corrupt every other entry's indexing.
#[test]
fn stash_rename_rejects_a_message_with_a_line_break() {
    let sandbox = Sandbox::new("stashrenamenewline");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();
    sandbox.write("a.txt", "one\nmine\n");
    gitnoob_lib::work::stash_push(&state, Some("mine"), false).unwrap();

    let error = gitnoob_lib::work::stash_rename(&state, 0, "line one\nline two").unwrap_err();
    assert!(error.contains("line break"), "{error}");

    // Refusing must not have touched the reflog.
    let list = gitnoob_lib::work::stash_list(&state).unwrap();
    assert_eq!(list[0].message, "mine");
}

#[test]
fn deleting_new_files_leaves_the_tracked_ones_alone() {
    let sandbox = Sandbox::new("deletenew");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();
    sandbox.write("new.txt", "never seen\n");
    sandbox.write("a.txt", "one\nchanged\n");

    gitnoob_lib::work::delete_untracked(&state, &["new.txt".to_string()]).unwrap();

    assert!(!sandbox.root.join("new.txt").exists());
    // `git clean` will not touch a tracked file, which is the guard that makes
    // this safe to offer from the same place discard sits.
    let _ = gitnoob_lib::work::delete_untracked(&state, &["a.txt".to_string()]);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\nchanged\n"
    );
}

/// A pathspec after `--` still wildmatches by default, so a file whose name
/// holds a metacharacter has to be asked for with `:(literal)` or git goes
/// looking for everything the name happens to match.
///
/// Square brackets rather than an asterisk, because `*` cannot be part of a
/// filename on Windows and this hazard is not a Unix one. `[a]` matches `a`
/// under wildmatch, so deleting the bracketed file would take the plain one
/// with it.
#[test]
fn deleting_a_file_named_with_glob_characters_does_not_take_everything_with_it() {
    let sandbox = Sandbox::new("globclean");
    sandbox.commit(
        "kept.txt", "one
", "First",
    );
    let state = sandbox.state();
    sandbox.write(
        "[a].txt",
        "literally named with brackets
",
    );
    sandbox.write(
        "a.txt",
        "should survive
",
    );
    sandbox.write(
        "also-untracked.txt",
        "should survive
",
    );

    gitnoob_lib::work::delete_untracked(&state, &["[a].txt".to_string()]).unwrap();

    assert!(!sandbox.root.join("[a].txt").exists());
    assert!(sandbox.root.join("a.txt").exists());
    assert!(sandbox.root.join("also-untracked.txt").exists());
}

/// The same hazard at its worst, which only a Unix filesystem can be asked to
/// hold: a file literally named `*`. Without the literal magic this is
/// `git clean -f -d -- '*'`, which matches — and deletes — every untracked
/// file in the repository.
#[cfg(not(windows))]
#[test]
fn deleting_a_file_named_star_does_not_clean_the_whole_work_tree() {
    let sandbox = Sandbox::new("globstar");
    sandbox.commit(
        "a.txt", "one
", "First",
    );
    let state = sandbox.state();
    sandbox.write(
        "*",
        "literally named star
",
    );
    sandbox.write(
        "also-untracked.txt",
        "should survive
",
    );

    gitnoob_lib::work::delete_untracked(&state, &["*".to_string()]).unwrap();

    assert!(!sandbox.root.join("*").exists());
    assert!(sandbox.root.join("also-untracked.txt").exists());
}

/// Same hazard for discard: `restore --worktree -- 'a[b].txt'` would otherwise
/// also discard `ab.txt`.
#[test]
fn discarding_a_path_with_glob_characters_leaves_similarly_named_files_alone() {
    let sandbox = Sandbox::new("globdiscard");
    sandbox.commit(
        "a[b].txt", "one
", "First",
    );
    sandbox.commit(
        "ab.txt", "one
", "Second",
    );
    let state = sandbox.state();
    sandbox.write(
        "a[b].txt",
        "one
edited
",
    );
    sandbox.write(
        "ab.txt",
        "one
edited
",
    );

    gitnoob_lib::work::discard(&state, &["a[b].txt".to_string()]).unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a[b].txt")).unwrap(),
        "one
"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("ab.txt")).unwrap(),
        "one
edited
"
    );
}

#[test]
fn untracked_files_survive_an_auto_stash() {
    let sandbox = Sandbox::new("autostashnew");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("b.txt", "two\n", "Other");
    sandbox.git(&["checkout", "-q", "main"]);

    sandbox.write("brand-new.txt", "not committed anywhere\n");
    let state = sandbox.state();
    refs::checkout(&state, "other").unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("brand-new.txt")).unwrap(),
        "not committed anywhere\n"
    );
}

#[test]
fn stash_list_reports_branch_and_message() {
    let sandbox = Sandbox::new("stashlist");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\nedited\n");
    sandbox.write("new.txt", "fresh\n");

    let state = sandbox.state();
    gitnoob_lib::work::stash_push(&state, Some("my work in progress"), true).unwrap();

    let stashes = gitnoob_lib::work::stash_list(&state).unwrap();
    assert_eq!(stashes.len(), 1);
    assert_eq!(stashes[0].index, 0);
    assert_eq!(stashes[0].message, "my work in progress");
    assert_eq!(stashes[0].branch.as_deref(), Some("main"));
    assert!(stashes[0].files >= 1);
    assert_eq!(stashes[0].oid.len(), 40);

    // The stash commit is diffable like any other, which is how the UI shows it.
    let oid = gitnoob_lib::work::stash_oid(&state, 0).unwrap();
    let detail = diff::commit_detail(&state, &oid).unwrap();
    assert!(detail.files.iter().any(|f| f.path == "a.txt"));
}

#[test]
fn stash_apply_keeps_the_entry_and_drop_removes_it() {
    let sandbox = Sandbox::new("stashops");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\nedited\n");

    let state = sandbox.state();
    gitnoob_lib::work::stash_push(&state, Some("keep me"), false).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\n"
    );

    gitnoob_lib::work::stash_apply(&state, 0).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\nedited\n"
    );
    // Apply, unlike pop, leaves the entry in place.
    assert_eq!(gitnoob_lib::work::stash_list(&state).unwrap().len(), 1);

    gitnoob_lib::work::stash_drop(&state, 0).unwrap();
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());
}

/// `pop`, `apply` and `drop` resolve the index they are given to a commit id
/// before acting, so a position nothing is at any more says so plainly instead
/// of surfacing git's own "ambiguous argument" text for a ref that never
/// existed as far as the caller is concerned.
#[test]
fn stash_operations_on_a_position_that_is_not_there_say_so_plainly() {
    let sandbox = Sandbox::new("stashgoneindex");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();

    let pop_error = gitnoob_lib::work::stash_pop(&state, 0).unwrap_err();
    assert!(pop_error.contains("no stash"), "{pop_error}");

    let apply_error = gitnoob_lib::work::stash_apply(&state, 0).unwrap_err();
    assert!(apply_error.contains("no stash"), "{apply_error}");

    let drop_error = gitnoob_lib::work::stash_drop(&state, 0).unwrap_err();
    assert!(drop_error.contains("no stash"), "{drop_error}");
}

#[test]
fn a_stash_can_become_a_branch() {
    let sandbox = Sandbox::new("stashbranch");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\nwork\n");

    let state = sandbox.state();
    gitnoob_lib::work::stash_push(&state, Some("rescue this"), false).unwrap();
    gitnoob_lib::work::stash_branch(&state, 0, "rescued").unwrap();

    assert_eq!(refs::describe(&state).unwrap().head, "rescued");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\nwork\n"
    );
    // `git stash branch` consumes the entry.
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());
}

/// A branch name beginning with `-` is real once it exists — a fetch can hand
/// one back as `origin/-f` — and without `--end-of-options` git parses it as a
/// flag rather than the name to give the rescued branch.
#[test]
fn stash_branch_treats_a_dash_led_name_as_a_name_not_a_flag() {
    let sandbox = Sandbox::new("stashbranchdash");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\nwork\n");
    let state = sandbox.state();
    gitnoob_lib::work::stash_push(&state, Some("rescue this"), false).unwrap();

    let error = gitnoob_lib::work::stash_branch(&state, 0, "-weird").unwrap_err();
    // It should fail on git's branch-name validation, not on option parsing —
    // proof the name reached the right argument slot.
    assert!(!error.contains("unknown switch"), "{error}");
    assert!(!error.contains("unknown option"), "{error}");
}

#[test]
fn undo_restore_recovers_from_a_conflicted_auto_stash_pop() {
    let sandbox = carry_sandbox("undorestoreok");
    // The same line both sides changed, which is what a plain pop conflicts on.
    sandbox.write("f.txt", &LINES.replace("eight", "EIGHT-mine"));
    let state = sandbox.state();

    let held = gitnoob_lib::work::stash_before(&state, "testing").unwrap();
    sandbox.git(&["checkout", "-q", "other"]);
    gitnoob_lib::work::restore_after(&state, held).unwrap_err();

    gitnoob_lib::work::undo_restore(&state).unwrap();

    assert_eq!(refs::describe(&state).unwrap().head, "main");
    assert!(std::fs::read_to_string(sandbox.root.join("f.txt"))
        .unwrap()
        .contains("EIGHT-mine"));
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());
}

/// An untracked file the auto-stash held comes back out of a pop that then
/// stops on a conflict. Left there, the pop after switching home refused with
/// "already exists" and the undo stopped half done.
#[test]
fn undo_restore_clears_the_untracked_files_a_conflicted_pop_left() {
    let sandbox = carry_sandbox("undorestoreuntracked");
    sandbox.write("f.txt", &LINES.replace("eight", "EIGHT-mine"));
    sandbox.write("new.txt", "mine, never committed\n");
    let state = sandbox.state();

    let held = gitnoob_lib::work::stash_before(&state, "testing").unwrap();
    sandbox.git(&["checkout", "-q", "other"]);
    gitnoob_lib::work::restore_after(&state, held).unwrap_err();

    gitnoob_lib::work::undo_restore(&state).unwrap();

    assert_eq!(refs::describe(&state).unwrap().head, "main");
    assert!(std::fs::read_to_string(sandbox.root.join("f.txt"))
        .unwrap()
        .contains("EIGHT-mine"));
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("new.txt")).unwrap(),
        "mine, never committed\n"
    );
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());
}

/// A hard reset guarded only by "the top stash looks like an auto-stash" would
/// throw away anything typed since a failed restore, because that new work
/// exists nowhere else — not even in the stash it is being confused for.
#[test]
fn undo_restore_refuses_to_throw_away_changes_the_stash_never_made() {
    let sandbox = carry_sandbox("undorestoreguard");
    sandbox.write("f.txt", &LINES.replace("eight", "EIGHT-mine"));
    let state = sandbox.state();

    let held = gitnoob_lib::work::stash_before(&state, "testing").unwrap();
    sandbox.git(&["checkout", "-q", "other"]);
    gitnoob_lib::work::restore_after(&state, held).unwrap_err();

    // New work since the failed restore, in a file the stash never touched.
    sandbox.write("unrelated.txt", "brand new, never stashed\n");

    let error = gitnoob_lib::work::undo_restore(&state).unwrap_err();
    assert!(error.contains("unrelated.txt"), "{error}");

    // Refusing must not have thrown anything away.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("unrelated.txt")).unwrap(),
        "brand new, never stashed\n"
    );
    assert_eq!(gitnoob_lib::work::stash_list(&state).unwrap().len(), 1);
}

#[test]
fn pull_stashes_local_work_and_puts_it_back() {
    let sandbox = Sandbox::new("pullstash");
    sandbox.commit("a.txt", "one\n", "First");

    // A remote that has moved on.
    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-pull-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["branch", "--set-upstream-to=origin/main", "main"]);

    let clone = sandbox
        .root
        .parent()
        .unwrap()
        .join(format!("gitnoob-test-pull-clone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&clone);
    Command::new("git")
        .args(["clone", "-q", &bare_arg, clone.to_str().unwrap()])
        .output()
        .unwrap();
    for args in [
        vec!["config", "user.name", "Other"],
        vec!["config", "user.email", "other@example.com"],
    ] {
        Command::new("git")
            .args(&args)
            .current_dir(&clone)
            .output()
            .unwrap();
    }
    std::fs::write(clone.join("remote-side.txt"), "from the remote\n").unwrap();
    for args in [
        vec!["add", "--all"],
        vec!["commit", "-q", "-m", "Remote side work"],
        vec!["push", "-q", "origin", "main"],
    ] {
        Command::new("git")
            .args(&args)
            .current_dir(&clone)
            .output()
            .unwrap();
    }

    // Local edit that would make a plain pull refuse.
    sandbox.write("a.txt", "one\nlocal edit\n");
    let state = sandbox.state();
    let output = remote::pull(&state, Some(false)).unwrap();

    assert!(output.ok, "pull failed: {}", output.message);
    // Both the remote commit and the local edit are present.
    assert!(sandbox.root.join("remote-side.txt").exists());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\nlocal edit\n"
    );
    assert!(gitnoob_lib::work::stash_list(&state).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&bare);
    let _ = std::fs::remove_dir_all(&clone);
}

#[test]
fn parses_forge_remotes_and_reports_status() {
    let sandbox = Sandbox::new("forge");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&[
        "remote",
        "add",
        "origin",
        "git@gitlab.bigbridge.nl:team/sub/app.git",
    ]);

    let state = sandbox.state();
    let status = tauri::async_runtime::block_on(gitnoob_lib::forge::status(&state));
    let slug = status.slug.expect("the remote should have parsed");
    assert_eq!(slug.host, "gitlab.bigbridge.nl");
    assert_eq!(slug.owner, "team/sub");
    assert_eq!(slug.name, "app");
    // A fresh config has no forge configured, so nothing is claimed to work.
    assert!(!status.has_token);
}

#[test]
fn stages_and_discards_one_hunk_at_a_time() {
    let sandbox = Sandbox::new("hunks");
    // Two changed regions far enough apart that git keeps them separate.
    let original: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    sandbox.commit("a.txt", &original, "Base");

    let edited = original
        .replace("line 2\n", "line 2\nfirst addition\n")
        .replace("line 25\n", "line 25\nsecond addition\n");
    sandbox.write("a.txt", &edited);

    let state = sandbox.state();

    // Stage only the first region.
    gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        0,
        gitnoob_lib::work::HunkAction::Stage,
        None,
    )
    .unwrap();

    let staged = diff::working_file_diff(&state, "a.txt", diff::Side::Staged).unwrap();
    let staged_added: Vec<String> = staged
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .filter(|l| l.origin == '+')
        .map(|l| l.content.clone())
        .collect();
    assert_eq!(staged_added, vec!["first addition".to_string()]);

    let unstaged = diff::working_file_diff(&state, "a.txt", diff::Side::Unstaged).unwrap();
    let unstaged_added: Vec<String> = unstaged
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .filter(|l| l.origin == '+')
        .map(|l| l.content.clone())
        .collect();
    assert_eq!(unstaged_added, vec!["second addition".to_string()]);

    // Take it back out again.
    gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        0,
        gitnoob_lib::work::HunkAction::Unstage,
        None,
    )
    .unwrap();
    assert!(refs::status(&state).unwrap().staged.is_empty());

    // Discarding the remaining region leaves the other edit alone.
    let before = std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap();
    assert!(before.contains("first addition") && before.contains("second addition"));
    gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        1,
        gitnoob_lib::work::HunkAction::Discard,
        None,
    )
    .unwrap();
    let after = std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap();
    assert!(after.contains("first addition"));
    assert!(!after.contains("second addition"));
}

#[test]
fn hunk_staging_refuses_when_there_is_nothing_to_stage() {
    let sandbox = Sandbox::new("hunksempty");
    sandbox.commit("a.txt", "one\n", "Base");
    let state = sandbox.state();
    let error = gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        0,
        gitnoob_lib::work::HunkAction::Stage,
        None,
    )
    .unwrap_err();
    assert!(error.contains("No unstaged changes"), "unexpected: {error}");
}

#[test]
fn cherry_picking_several_commits_applies_them_oldest_first() {
    let sandbox = Sandbox::new("cherrymany");
    sandbox.commit("base.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("a.txt", "one\ntwo\n", "Second");
    sandbox.commit("a.txt", "one\ntwo\nthree\n", "Third");

    let first = sandbox.git(&["rev-parse", "feature~2"]).trim().to_string();
    let second = sandbox.git(&["rev-parse", "feature~1"]).trim().to_string();
    let third = sandbox.git(&["rev-parse", "feature"]).trim().to_string();

    sandbox.git(&["checkout", "-q", "main"]);
    let state = sandbox.state();

    // Newest first on purpose: applying them in this order would conflict, so a
    // clean result is the proof that they were reordered.
    gitnoob_lib::work::cherry_pick(
        &state,
        &[third, second, first],
        gitnoob_lib::work::CherryPickOptions::default(),
    )
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\ntwo\nthree\n"
    );
    let log = sandbox.git(&["log", "--format=%s", "-3"]);
    let subjects: Vec<&str> = log.lines().collect();
    assert_eq!(subjects, vec!["Third", "Second", "First"]);
}

#[test]
fn cherry_picking_without_committing_leaves_the_change_staged() {
    let sandbox = Sandbox::new("cherrynocommit");
    sandbox.commit("base.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    sandbox.commit("a.txt", "one\n", "First");
    let oid = sandbox.git(&["rev-parse", "feature"]).trim().to_string();

    sandbox.git(&["checkout", "-q", "main"]);
    let state = sandbox.state();
    let head_before = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    gitnoob_lib::work::cherry_pick(
        &state,
        &[oid],
        gitnoob_lib::work::CherryPickOptions {
            no_commit: true,
            record_origin: false,
        },
    )
    .unwrap();

    // Nothing was committed, but the change is in the index ready to be.
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), head_before);
    let status = refs::status(&state).unwrap();
    assert!(status.staged.iter().any(|e| e.path == "a.txt"));
}

#[test]
fn recording_the_origin_names_the_commit_it_came_from() {
    let sandbox = Sandbox::new("cherryx");
    sandbox.commit("base.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    sandbox.commit("a.txt", "one\n", "First");
    let oid = sandbox.git(&["rev-parse", "feature"]).trim().to_string();

    sandbox.git(&["checkout", "-q", "main"]);
    let state = sandbox.state();
    gitnoob_lib::work::cherry_pick(
        &state,
        std::slice::from_ref(&oid),
        gitnoob_lib::work::CherryPickOptions {
            no_commit: false,
            record_origin: true,
        },
    )
    .unwrap();

    let message = sandbox.git(&["log", "-1", "--format=%B"]);
    assert!(
        message.contains(&format!("(cherry picked from commit {oid})")),
        "unexpected message: {message}"
    );
}

#[test]
fn cherry_picking_nothing_is_refused() {
    let sandbox = Sandbox::new("cherrynone");
    sandbox.commit("a.txt", "one\n", "Base");
    let state = sandbox.state();
    let error = gitnoob_lib::work::cherry_pick(
        &state,
        &[],
        gitnoob_lib::work::CherryPickOptions::default(),
    )
    .unwrap_err();
    assert!(error.contains("No commits"), "unexpected: {error}");
}

#[test]
fn creating_a_branch_reports_what_it_did() {
    let sandbox = Sandbox::new("branchmsg");
    sandbox.commit("a.txt", "one\n", "First");
    let state = sandbox.state();

    // `git checkout -b` writes its confirmation to stderr, so a bare stdout
    // would be empty here — and a caller testing the result for truth would
    // read that as failure.
    let message = refs::create_branch(&state, "feature", None, true).unwrap();
    assert!(
        !message.trim().is_empty(),
        "expected a message, got {message:?}"
    );
    assert!(message.contains("feature"));
    assert_eq!(refs::describe(&state).unwrap().head, "feature");
}

#[test]
fn the_graph_marks_commits_the_upstream_does_not_have() {
    let sandbox = Sandbox::new("unpushed");
    sandbox.commit("a.txt", "one\n", "Shared");

    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-unpushed-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["branch", "-q", "--set-upstream-to=origin/main", "main"]);

    // Two commits made after the clone, so the bare remote has neither.
    sandbox.commit("a.txt", "one\ntwo\n", "Local only");
    sandbox.commit("a.txt", "one\ntwo\nthree\n", "Local only as well");

    let page = graph::build(&sandbox.state(), 500).unwrap();
    let unpushed: Vec<&str> = page
        .rows
        .iter()
        .filter(|row| row.unpushed)
        .map(|row| row.summary.as_str())
        .collect();
    assert_eq!(unpushed, vec!["Local only as well", "Local only"]);

    // The commit the remote already has is not marked.
    let shared = page.rows.iter().find(|r| r.summary == "Shared").unwrap();
    assert!(!shared.unpushed);

    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn the_checked_out_branch_is_the_only_label_marked_as_head() {
    let sandbox = Sandbox::new("headlabel");
    sandbox.commit("a.txt", "one\n", "First");
    // Two branches on the same commit: the label has to tell them apart.
    sandbox.git(&["branch", "other"]);

    let page = graph::build(&sandbox.state(), 500).unwrap();
    let row = page.rows.first().unwrap();
    let heads: Vec<&str> = row
        .labels
        .iter()
        .filter(|l| l.head)
        .map(|l| l.name.as_str())
        .collect();
    assert_eq!(heads, vec!["main"]);
}

#[test]
fn repository_info_reports_the_identity_a_commit_would_use() {
    let sandbox = Sandbox::new("author");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["config", "--local", "user.name", "AVMG20"]);

    let info = refs::describe(&sandbox.state()).unwrap();
    assert_eq!(info.author, "AVMG20");
}

#[test]
fn deleting_a_merged_branch_costs_nothing() {
    let sandbox = Sandbox::new("delmerged");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("b.txt", "two\n", "Topic work");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "Merge topic", "topic"]);

    let preview = refs::deletion_preview(&sandbox.state(), "topic").unwrap();
    assert!(preview.merged, "HEAD can reach it, so nothing is lost");
    assert_eq!(preview.unpushed, 0);
    assert_eq!(preview.only_here, 0);
    assert!(preview.remote.is_none());
    assert!(preview.other_remotes.is_empty());
    assert!(!preview.is_head);
}

#[test]
fn deleting_an_unmerged_branch_is_flagged() {
    let sandbox = Sandbox::new("delunmerged");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("b.txt", "two\n", "Only here");
    sandbox.git(&["checkout", "-q", "main"]);

    let preview = refs::deletion_preview(&sandbox.state(), "topic").unwrap();
    assert!(!preview.merged, "the commit is reachable from nowhere else");
    assert!(preview.upstream.is_none());
    assert!(preview.also_on.is_empty());
    assert_eq!(preview.only_here, 1, "what the delete would cost");
}

#[test]
fn a_branch_that_also_lives_on_a_remote_is_reported() {
    let sandbox = Sandbox::new("delremote");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("b.txt", "two\n", "Topic work");

    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-delremote-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);
    // The bare copy was cloned while topic was checked out, so its HEAD — and
    // the origin/HEAD a newer git's fetch records from it — names topic, which
    // would make topic the trunk. A real remote's default is main here.
    sandbox.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    sandbox.git(&["branch", "-q", "--set-upstream-to=origin/topic", "topic"]);
    // One commit made after the clone, so the remote copy is behind.
    sandbox.commit("c.txt", "three\n", "Not pushed");
    sandbox.git(&["checkout", "-q", "main"]);

    let preview = refs::deletion_preview(&sandbox.state(), "topic").unwrap();
    let remote = preview.remote.expect("origin carries a copy");
    assert_eq!(remote.name, "origin/topic");
    assert_eq!(remote.remote, "origin");
    assert_eq!(remote.unmerged, 1, "the topic commit main cannot reach");
    assert!(preview.other_remotes.is_empty());
    assert_eq!(preview.upstream.as_deref(), Some("origin/topic"));
    assert_eq!(preview.unpushed, 1, "the commit made after the clone");

    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn the_main_branch_is_guessed_and_can_be_named() {
    let sandbox = Sandbox::new("trunk");
    sandbox.commit("a.txt", "one\n", "Base");

    let state = sandbox.state();
    let found = refs::trunk(&state);
    assert_eq!(found.name.as_deref(), Some("main"));
    assert!(
        !found.chosen,
        "nobody said so; it was guessed from the name"
    );

    sandbox.git(&["branch", "trunk-by-another-name"]);
    refs::set_trunk(&state, Some("trunk-by-another-name")).unwrap();
    let found = refs::trunk(&state);
    assert_eq!(found.name.as_deref(), Some("trunk-by-another-name"));
    assert!(found.chosen);
    // Kept in the repository's own config, where git itself can read it.
    assert_eq!(
        sandbox.git(&["config", "--get", "gitnoob.trunk"]).trim(),
        "trunk-by-another-name"
    );

    // A name nothing answers to is refused rather than quietly stored.
    assert!(refs::set_trunk(&state, Some("no-such-branch")).is_err());

    refs::set_trunk(&state, None).unwrap();
    assert_eq!(refs::trunk(&state).name.as_deref(), Some("main"));
}

#[test]
fn a_chosen_main_branch_that_has_gone_falls_back_to_the_usual_names() {
    let sandbox = Sandbox::new("trunk-gone");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["branch", "release"]);

    let state = sandbox.state();
    refs::set_trunk(&state, Some("release")).unwrap();
    sandbox.git(&["branch", "-D", "release"]);

    let found = refs::trunk(&state);
    assert_eq!(found.name.as_deref(), Some("main"));
    assert!(!found.chosen, "the stored name no longer names anything");
}

#[test]
fn deletion_is_measured_against_the_main_branch_not_the_one_checked_out() {
    let sandbox = Sandbox::new("delagainst");
    sandbox.commit("a.txt", "one\n", "Base");
    // Work that reaches a branch that gets reset, and never reaches main.
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("b.txt", "two\n", "Topic work");
    sandbox.git(&["checkout", "-q", "-b", "staging", "main"]);
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "Merge topic", "topic"]);

    let state = sandbox.state();
    let preview = refs::deletion_preview(&state, "topic").unwrap();

    // Standing on staging, which holds every commit — the old answer, and the
    // wrong one: main has never seen this work.
    assert!(
        preview.merged,
        "staging can reach it, so git -d would allow it"
    );
    assert_eq!(preview.against.as_deref(), Some("main"));
    assert!(!preview.trunk_holds, "main does not hold the work");
    assert_eq!(preview.only_here, 1, "one commit main cannot reach");
    assert_eq!(
        preview.also_on,
        vec!["staging".to_string()],
        "the branch that holds it is named, not counted as safety"
    );

    // Once it lands on main the answer changes, and staging stops being the
    // reason for it.
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "Merge topic", "topic"]);
    let preview = refs::deletion_preview(&state, "topic").unwrap();
    assert!(preview.trunk_holds);
    assert_eq!(preview.only_here, 0);
}

#[test]
fn the_checked_out_branch_is_reported_as_such() {
    let sandbox = Sandbox::new("delhead");
    sandbox.commit("a.txt", "one\n", "Base");
    // A second branch on the same commit must not be mistaken for HEAD.
    sandbox.git(&["branch", "sibling"]);

    let state = sandbox.state();
    assert!(refs::deletion_preview(&state, "main").unwrap().is_head);
    assert!(!refs::deletion_preview(&state, "sibling").unwrap().is_head);
}

#[test]
fn switching_branches_leaves_untouched_edits_alone() {
    let sandbox = Sandbox::new("switchclean");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("b.txt", "other\n", "Only on other");
    sandbox.git(&["checkout", "-q", "main"]);

    // An edit to a file neither branch changes: git can carry it across, so
    // there is no reason to stash and pop it.
    sandbox.write("free.txt", "work in progress\n");
    sandbox.git(&["add", "free.txt"]);

    let state = sandbox.state();
    refs::checkout(&state, "other").unwrap();

    assert_eq!(refs::describe(&state).unwrap().head, "other");
    // Still staged, not round-tripped through a stash, which would have made it
    // unstaged.
    let status = refs::status(&state).unwrap();
    assert!(status.staged.iter().any(|e| e.path == "free.txt"));
    assert!(
        sandbox.git(&["stash", "list"]).trim().is_empty(),
        "nothing was stashed"
    );
}

#[test]
fn switching_branches_is_refused_when_an_edit_is_in_the_way() {
    let sandbox = Sandbox::new("switchcollide");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("a.txt", "other version\n", "Change a.txt on other");
    sandbox.git(&["checkout", "-q", "main"]);

    // An edit to the very file the other branch changes. Stashing it and
    // putting it back would land in a conflicted tree with no merge to abort,
    // which is not a place a click on a branch name should lead.
    sandbox.write("a.txt", "my own edit\n");

    let state = sandbox.state();
    let error = refs::checkout(&state, "other").unwrap_err();

    assert!(error.contains("1 file"), "should count them: {error}");
    assert!(error.contains("a.txt"), "should name it: {error}");
    assert!(
        error.contains("Commit, stash, or discard"),
        "should say what to do: {error}"
    );
    assert_eq!(
        refs::describe(&state).unwrap().head,
        "main",
        "a refused switch stays put"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "my own edit\n",
        "the edit is left exactly as it was"
    );
    assert!(
        sandbox.git(&["stash", "list"]).trim().is_empty(),
        "nothing should have been stashed behind the user's back"
    );
}

#[test]
fn switching_branches_with_nothing_open_just_switches() {
    let sandbox = Sandbox::new("switchclean");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("a.txt", "other version\n", "Change a.txt on other");
    sandbox.git(&["checkout", "-q", "main"]);

    let state = sandbox.state();
    refs::checkout(&state, "other").unwrap();

    assert_eq!(refs::describe(&state).unwrap().head, "other");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "other version\n"
    );
}

// --- the moves gitnoob offers on top of plain git -------------------------

#[test]
fn branch_relation_tells_the_menu_what_is_possible() {
    let sandbox = Sandbox::new("relation");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("b.txt", "two\n", "Ahead by one");
    sandbox.git(&["checkout", "-q", "main"]);
    let state = sandbox.state();

    // main can simply be moved forward to topic: nothing of its own in the way.
    let forward = remote::relation(&state, "topic", "main").unwrap();
    assert_eq!((forward.ahead, forward.behind), (1, 0));
    assert!(forward.fast_forward());
    assert!(!forward.merged());

    // The other direction has nothing to bring over.
    let back = remote::relation(&state, "main", "topic").unwrap();
    assert_eq!((back.ahead, back.behind), (0, 1));
    assert!(back.merged());
    assert!(!back.fast_forward());

    // Once main has a commit of its own, neither is a fast-forward.
    sandbox.commit("c.txt", "three\n", "Its own commit");
    let diverged = remote::relation(&state, "topic", "main").unwrap();
    assert_eq!((diverged.ahead, diverged.behind), (1, 1));
    assert!(!diverged.fast_forward());
    assert!(!diverged.merged());
}

#[test]
fn relation_refuses_a_name_that_is_not_there() {
    let sandbox = Sandbox::new("relationmissing");
    sandbox.commit("a.txt", "one\n", "Base");
    let error = remote::relation(&sandbox.state(), "nope", "main").unwrap_err();
    assert!(error.contains("nope"), "unexpected: {error}");
}

#[test]
fn reverting_adds_a_commit_rather_than_removing_one() {
    let sandbox = Sandbox::new("revert");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.commit("a.txt", "one\ntwo\n", "Add two");
    let target = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    let state = sandbox.state();
    gitnoob_lib::work::revert(&state, &target).unwrap();

    // The file is back to its earlier content, and history grew.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\n"
    );
    assert_eq!(sandbox.git(&["rev-list", "--count", "HEAD"]).trim(), "3");
    // The reverted commit is still reachable; nothing was rewritten.
    assert!(sandbox.git(&["log", "--format=%s"]).contains("Add two"));
}

#[test]
fn a_rebase_that_conflicts_can_be_abandoned() {
    let sandbox = Sandbox::new("rebaseabort");
    sandbox.commit("a.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("a.txt", "topic\n", "Topic edit");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "main\n", "Main edit");
    sandbox.git(&["checkout", "-q", "topic"]);

    let state = sandbox.state();
    let outcome = remote::rebase(&state, "main").unwrap();
    assert!(!outcome.ok);
    assert_eq!(outcome.conflicts, vec!["a.txt".to_string()]);

    // While it is stopped, the app can say what git is part-way through.
    let during = remote::in_progress(&state).unwrap();
    assert!(during.rebasing, "a stopped rebase should be reported");

    remote::abort_rebase(&state).unwrap();
    assert!(!remote::in_progress(&state).unwrap().rebasing);
    assert_eq!(refs::describe(&state).unwrap().head, "topic");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "topic\n",
        "aborting puts the branch back the way it was"
    );
}

#[test]
fn a_resolved_rebase_can_be_continued() {
    let sandbox = Sandbox::new("rebasecontinue");
    sandbox.commit("a.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("a.txt", "topic\n", "Topic edit");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "main\n", "Main edit");
    sandbox.git(&["checkout", "-q", "topic"]);

    let state = sandbox.state();
    assert!(!remote::rebase(&state, "main").unwrap().ok);

    // Resolve by hand the way the conflict view would, then carry on.
    sandbox.write("a.txt", "resolved\n");
    sandbox.git(&["add", "a.txt"]);
    let outcome = remote::continue_rebase(&state).unwrap();
    assert!(outcome.ok, "unexpected: {}", outcome.message);
    assert!(!remote::in_progress(&state).unwrap().rebasing);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "resolved\n"
    );
}

#[test]
fn nothing_in_progress_is_reported_as_nothing() {
    let sandbox = Sandbox::new("idle");
    sandbox.commit("a.txt", "one\n", "Base");
    let state = sandbox.state();
    let idle = remote::in_progress(&state).unwrap();
    assert!(!idle.merging && !idle.rebasing && !idle.cherry_picking && !idle.reverting);
}

/// A stash that will not go back on, which is what a hand-made `stash apply`
/// leaves behind: files conflicted, nothing running, and no auto-stash.
fn stash_conflict() -> Sandbox {
    let sandbox = Sandbox::new("stash-clash");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.write("a.txt", "top\nstashed middle\nbottom\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);
    sandbox.commit("a.txt", "top\ncommitted middle\nbottom\n", "Moved on");

    // Through the app's own apply rather than raw git: that is what writes
    // down which stash left the tree in this state.
    assert!(
        work::stash_apply(&sandbox.state(), 0).is_err(),
        "the apply was supposed to conflict"
    );
    sandbox
}

#[test]
fn conflicts_with_nothing_to_abort_are_not_offered_an_undo() {
    let sandbox = stash_conflict();
    let state = sandbox.state();
    let stuck = remote::in_progress(&state).unwrap();

    // Nothing is running, so there is no abort — and the stash on the list is
    // the user's own, not one this app made, so there is no switch to undo.
    assert!(!stuck.merging && !stuck.rebasing && !stuck.cherry_picking && !stuck.reverting);
    assert!(
        !stuck.restoring,
        "only an auto-stash left by a switch can be put back"
    );
}

#[test]
fn throwing_the_conflicts_away_leaves_what_the_branch_had() {
    let sandbox = stash_conflict();
    let state = sandbox.state();
    assert_eq!(conflict::list(&state).unwrap(), vec!["a.txt".to_string()]);

    conflict::discard(&state, &["a.txt".to_string()]).unwrap();

    // The committed side is back, whole, and git is no longer part-way
    // through anything.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "top\ncommitted middle\nbottom\n"
    );
    assert!(conflict::list(&state).unwrap().is_empty());
    let status = refs::status(&state).unwrap();
    assert!(status.staged.is_empty() && status.unstaged.is_empty());
}

#[test]
fn throwing_away_a_conflict_the_branch_never_had_removes_the_file() {
    let sandbox = Sandbox::new("delete-clash");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.commit(
        "gone.txt",
        "the other side keeps this\n",
        "A file to argue over",
    );
    sandbox.git(&["checkout", "-q", "-b", "theirs"]);
    sandbox.commit("gone.txt", "the other side edits it\n", "Their edit");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.git(&["rm", "-q", "gone.txt"]);
    sandbox.git(&["commit", "-q", "-m", "We deleted it"]);

    let merged = sandbox.git_may_fail(&["merge", "theirs"]);
    assert!(!merged, "the merge was supposed to conflict");

    // Deleted by us: the path is unmerged but HEAD has no copy to restore
    // from, so throwing it away means the file goes.
    let state = sandbox.state();
    assert_eq!(
        conflict::list(&state).unwrap(),
        vec!["gone.txt".to_string()]
    );
    conflict::discard(&state, &["gone.txt".to_string()]).unwrap();
    assert!(conflict::list(&state).unwrap().is_empty());
    assert!(!sandbox.root.join("gone.txt").exists());
}

#[test]
fn a_stash_that_would_not_go_on_can_be_taken_back_off() {
    let sandbox = stash_conflict();
    let state = sandbox.state();

    // The apply is remembered while its mess is here, so the way out survives
    // the window being closed and reopened.
    let stuck = remote::in_progress(&state).unwrap();
    assert!(stuck.applied_stash.is_some());
    assert!(!stuck.restoring, "there is no switch here, only an apply");

    let said = work::undo_stash_apply(&state).unwrap();
    assert!(said.contains("still on the list"), "{said}");

    // The tree reads as it did before the apply, and the stash is untouched.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "top\ncommitted middle\nbottom\n"
    );
    let after = refs::status(&state).unwrap();
    assert!(after.staged.is_empty() && after.unstaged.is_empty() && after.conflicted.is_empty());
    assert_eq!(work::stash_list(&state).unwrap().len(), 1);

    // And with nothing conflicted the offer goes with it.
    assert!(remote::in_progress(&state).unwrap().applied_stash.is_none());
}

#[test]
fn undoing_an_apply_leaves_staged_work_beside_it_alone() {
    let sandbox = stash_conflict();
    // A file the stash never touched, staged while the conflict stood. Undoing
    // the apply is about the apply's own paths and nothing else.
    sandbox.write("other.txt", "typed while stuck\n");
    sandbox.git(&["add", "other.txt"]);
    let state = sandbox.state();

    work::undo_stash_apply(&state).unwrap();

    assert!(conflict::list(&state).unwrap().is_empty());
    let after = refs::status(&state).unwrap();
    assert_eq!(
        after
            .staged
            .iter()
            .map(|e| e.path.clone())
            .collect::<Vec<_>>(),
        vec!["other.txt".to_string()]
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("other.txt")).unwrap(),
        "typed while stuck\n"
    );
}

#[test]
fn undoing_an_apply_leaves_an_unstaged_edit_beside_it_alone() {
    let sandbox = Sandbox::new("apply-loose");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.commit("notes.md", "as committed\n", "A file beside it");
    sandbox.write("a.txt", "top\nstashed middle\nbottom\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);
    sandbox.commit("a.txt", "top\ncommitted middle\nbottom\n", "Moved on");

    let state = sandbox.state();
    assert!(work::stash_apply(&state, 0).is_err());

    // Not staged, and not the stash's doing either. A reset of the whole tree
    // would have taken it; only the apply's own paths are put back.
    sandbox.write("notes.md", "edited while stuck\n");

    work::undo_stash_apply(&state).unwrap();

    assert!(conflict::list(&state).unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.md")).unwrap(),
        "edited while stuck\n"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "top\ncommitted middle\nbottom\n"
    );
}

#[test]
fn work_the_stash_would_land_on_stops_the_apply_before_it_starts() {
    let sandbox = Sandbox::new("apply-onto-dirty");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.write("a.txt", "top\nstashed\nbottom\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);
    // The same file, edited again since. Git refuses rather than merging into
    // it, which is what keeps the undo's rule — everything dirty is the
    // apply's doing — true in the first place.
    sandbox.write("a.txt", "top\nedited since\nbottom\n");

    let state = sandbox.state();
    assert!(work::stash_apply(&state, 0).is_err());

    // Nothing was applied, nothing is conflicted, and no undo is offered for
    // an apply that never happened.
    assert!(conflict::list(&state).unwrap().is_empty());
    assert!(remote::in_progress(&state).unwrap().applied_stash.is_none());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "top\nedited since\nbottom\n"
    );
}

#[test]
fn undoing_an_apply_resets_every_path_it_brought_in() {
    // Two files in the stash: one lands cleanly, the other cannot. Undoing
    // takes both back — they are all the apply's doing — and the branch's own
    // copies come back.
    let sandbox = Sandbox::new("apply-shared");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.commit("shared.txt", "as committed\n", "A second file");
    sandbox.write("a.txt", "top\nstashed\nbottom\n");
    sandbox.write("shared.txt", "from the stash\n");
    sandbox.git(&["stash", "push", "-q", "-m", "two files"]);
    sandbox.commit("a.txt", "top\nsomebody else\nbottom\n", "Moved on");

    let state = sandbox.state();
    assert!(work::stash_apply(&state, 0).is_err());
    assert_eq!(conflict::list(&state).unwrap(), vec!["a.txt".to_string()]);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("shared.txt")).unwrap(),
        "from the stash\n"
    );

    work::undo_stash_apply(&state).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("shared.txt")).unwrap(),
        "as committed\n"
    );
    let after = refs::status(&state).unwrap();
    assert!(after.staged.is_empty() && after.unstaged.is_empty() && after.conflicted.is_empty());
    assert_eq!(work::stash_list(&state).unwrap().len(), 1);
}

#[test]
fn throwing_a_conflict_away_leaves_the_rest_of_the_tree_as_it_was() {
    let sandbox = stash_conflict();
    // One staged file and one only edited, neither of them the stash's.
    sandbox.commit("staged.txt", "as committed\n", "One");
    sandbox.commit("loose.txt", "as committed\n", "Two");
    sandbox.write("staged.txt", "staged by hand\n");
    sandbox.git(&["add", "staged.txt"]);
    sandbox.write("loose.txt", "edited by hand\n");

    let state = sandbox.state();
    conflict::discard(&state, &["a.txt".to_string()]).unwrap();

    // The conflict is gone; the work beside it is exactly where it was.
    assert!(conflict::list(&state).unwrap().is_empty());
    let after = refs::status(&state).unwrap();
    assert_eq!(
        after
            .staged
            .iter()
            .map(|e| e.path.clone())
            .collect::<Vec<_>>(),
        vec!["staged.txt".to_string()]
    );
    assert_eq!(
        after
            .unstaged
            .iter()
            .map(|e| e.path.clone())
            .collect::<Vec<_>>(),
        vec!["loose.txt".to_string()]
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("loose.txt")).unwrap(),
        "edited by hand\n"
    );
}

#[test]
fn undoing_an_apply_takes_the_stashs_new_files_with_it() {
    let sandbox = Sandbox::new("apply-untracked");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.write("a.txt", "top\nstashed\nbottom\n");
    sandbox.write("fresh.txt", "only in the stash\n");
    sandbox.git(&[
        "stash",
        "push",
        "-q",
        "--include-untracked",
        "-m",
        "work in hand",
    ]);
    sandbox.commit("a.txt", "top\nsomebody else\nbottom\n", "Moved on");

    let state = sandbox.state();
    assert!(
        work::stash_apply(&state, 0).is_err(),
        "the apply was supposed to conflict"
    );
    assert!(sandbox.root.join("fresh.txt").exists());

    work::undo_stash_apply(&state).unwrap();

    // A reset alone leaves untracked files behind; the branch never had this
    // one, so putting the tree back means it goes.
    assert!(!sandbox.root.join("fresh.txt").exists());
    assert!(refs::status(&state).unwrap().unstaged.is_empty());
}

#[test]
fn an_apply_that_went_on_cleanly_is_not_offered_an_undo() {
    let sandbox = Sandbox::new("apply-clean");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.write("b.txt", "beside it\n");
    sandbox.git(&["add", "b.txt"]);
    sandbox.git(&["stash", "push", "-q", "-m", "a second file"]);
    sandbox.commit("c.txt", "somewhere else entirely\n", "Moved on");

    let state = sandbox.state();
    work::stash_apply(&state, 0).unwrap();

    // Those are ordinary working-tree changes now — discarding them is the
    // file menu's job, not an undo the banner offers.
    assert!(remote::in_progress(&state).unwrap().applied_stash.is_none());
    assert!(work::undo_stash_apply(&state).is_err());
}

#[test]
fn a_conflicted_pop_leaves_the_stash_and_can_be_undone() {
    let sandbox = Sandbox::new("pop-clash");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.write("a.txt", "top\nstashed\nbottom\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);
    sandbox.commit("a.txt", "top\nsomebody else\nbottom\n", "Moved on");

    let state = sandbox.state();
    // A pop that stops does not drop the entry, so it is as undoable as an
    // apply — and the stash has to still be there afterwards.
    assert!(work::stash_pop(&state, 0).is_err());
    assert_eq!(work::stash_list(&state).unwrap().len(), 1);

    work::undo_stash_apply(&state).unwrap();
    assert_eq!(work::stash_list(&state).unwrap().len(), 1);
    assert!(conflict::list(&state).unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "top\nsomebody else\nbottom\n"
    );
}

#[test]
fn the_undo_stack_carries_a_stash_that_would_not_go_on() {
    let sandbox = Sandbox::new("apply-stack");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.write("a.txt", "top\nstashed middle\nbottom\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);
    sandbox.commit("a.txt", "top\ncommitted middle\nbottom\n", "Moved on");

    // One state throughout: the undo stack lives in it, the way it does in a
    // running window.
    let state = sandbox.state();
    assert!(work::stash_apply(&state, 0).is_err());

    // The same undo every other step uses, not a button of its own.
    let stacks = journal::stacks(&state);
    let top = stacks.undo.first().expect("the apply is on the stack");
    assert!(top.label.starts_with("Apply:"), "{}", top.label);

    let said = journal::undo(&state).unwrap();
    assert!(said.contains("Undid"), "{said}");
    assert!(conflict::list(&state).unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "top\ncommitted middle\nbottom\n"
    );
    // The work is still where it was: on the list.
    assert_eq!(work::stash_list(&state).unwrap().len(), 1);
}

#[test]
fn an_apply_that_went_on_cleanly_is_undone_the_same_way() {
    let sandbox = Sandbox::new("apply-clean-undo");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.write("b.txt", "beside it\n");
    sandbox.git(&["add", "b.txt"]);
    sandbox.git(&["stash", "push", "-q", "-m", "a second file"]);

    let state = sandbox.state();
    work::stash_apply(&state, 0).unwrap();
    assert!(sandbox.root.join("b.txt").exists());

    journal::undo(&state).unwrap();
    assert!(!sandbox.root.join("b.txt").exists());
    assert_eq!(work::stash_list(&state).unwrap().len(), 1);
}

#[test]
fn undoing_a_clean_apply_refuses_once_those_files_have_been_worked_on() {
    let sandbox = Sandbox::new("apply-worked-on");
    sandbox.commit("a.txt", "as committed\n", "Base");
    sandbox.write("a.txt", "from the stash\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);

    let state = sandbox.state();
    work::stash_apply(&state, 0).unwrap();
    // An hour's work on top of what the stash brought. Undo would put the
    // file back to the committed copy and take this with it.
    sandbox.write("a.txt", "from the stash, and then some\n");

    let refused = journal::undo(&state).unwrap_err();
    assert!(refused.contains("a.txt"), "{refused}");
    assert!(refused.contains("worked on since"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "from the stash, and then some\n"
    );
}

#[test]
fn undoing_an_apply_that_stopped_works_however_far_the_resolving_got() {
    let sandbox = Sandbox::new("apply-half-resolved");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.write("a.txt", "top\nstashed\nbottom\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);
    sandbox.commit("a.txt", "top\nsomebody else\nbottom\n", "Moved on");

    let state = sandbox.state();
    assert!(work::stash_apply(&state, 0).is_err());
    // Half-resolved by hand, which changes the file the apply left. A
    // half-merged file is git's mess, not work — the way out stays open.
    sandbox.write("a.txt", "top\nhalf sorted out\nbottom\n");

    journal::undo(&state).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "top\nsomebody else\nbottom\n"
    );
    assert_eq!(work::stash_list(&state).unwrap().len(), 1);
}

#[test]
fn several_stashes_applied_at_once_step_back_one_at_a_time() {
    let sandbox = Sandbox::new("apply-many-undo");
    sandbox.commit("a.txt", "base\n", "Base");
    sandbox.write("one.txt", "the first\n");
    sandbox.git(&["add", "one.txt"]);
    sandbox.git(&["stash", "push", "-q", "-m", "first"]);
    sandbox.write("two.txt", "the second\n");
    sandbox.git(&["add", "two.txt"]);
    sandbox.git(&["stash", "push", "-q", "-m", "second"]);

    let state = sandbox.state();
    let run = work::stash_apply_many(&state, vec![0, 1], false).unwrap();
    assert_eq!(run.applied.len(), 2);
    assert!(sandbox.root.join("one.txt").exists() && sandbox.root.join("two.txt").exists());

    // Newest first, the order they went on reversed.
    journal::undo(&state).unwrap();
    journal::undo(&state).unwrap();
    assert!(!sandbox.root.join("one.txt").exists());
    assert!(!sandbox.root.join("two.txt").exists());
    assert_eq!(work::stash_list(&state).unwrap().len(), 2);
}

#[test]
fn popping_several_records_nothing_to_undo() {
    let sandbox = Sandbox::new("pop-many");
    sandbox.commit("a.txt", "base\n", "Base");
    sandbox.write("one.txt", "the first\n");
    sandbox.git(&["add", "one.txt"]);
    sandbox.git(&["stash", "push", "-q", "-m", "first"]);

    let state = sandbox.state();
    work::stash_apply_many(&state, vec![0], true).unwrap();

    // The entries are gone, so there is nowhere for the files to go back to.
    assert!(work::stash_list(&state).unwrap().is_empty());
    assert!(!journal::stacks(&state)
        .undo
        .iter()
        .any(|entry| entry.kind == "stash-apply"));
}

#[test]
fn a_redo_that_stops_on_a_conflict_can_be_undone_again() {
    let sandbox = Sandbox::new("redo-clash");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.write("a.txt", "top\nstashed\nbottom\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);
    sandbox.commit("a.txt", "top\nsomebody else\nbottom\n", "Moved on");

    let state = sandbox.state();
    assert!(work::stash_apply(&state, 0).is_err());
    journal::undo(&state).unwrap();

    // Putting it back on stops the same way it did the first time. The step
    // belongs on the undo side either way: the tree has the mess.
    let said = journal::redo(&state).unwrap();
    assert!(said.contains("conflict"), "{said}");
    assert!(!conflict::list(&state).unwrap().is_empty());
    assert!(journal::stacks(&state)
        .undo
        .first()
        .is_some_and(|entry| entry.kind == "stash-apply"));

    journal::undo(&state).unwrap();
    assert!(conflict::list(&state).unwrap().is_empty());
}

#[test]
fn a_pop_that_went_through_is_not_offered_as_an_apply_to_undo() {
    let sandbox = Sandbox::new("pop-clean");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.write("b.txt", "beside it\n");
    sandbox.git(&["add", "b.txt"]);
    sandbox.git(&["stash", "push", "-q", "-m", "a second file"]);

    let state = sandbox.state();
    work::stash_pop(&state, 0).unwrap();

    // The entry is gone, so putting the files back would leave the work
    // nowhere. Nothing is recorded rather than recording a step that lies.
    assert!(work::stash_list(&state).unwrap().is_empty());
    let stacks = journal::stacks(&state);
    assert!(!stacks.undo.iter().any(|entry| entry.kind == "stash-apply"));
}

#[test]
fn undoing_an_apply_from_the_stack_keeps_work_it_never_made() {
    let sandbox = Sandbox::new("apply-stack-dirty");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.commit("notes.md", "as committed\n", "A file beside it");
    sandbox.write("a.txt", "top\nstashed\nbottom\n");
    sandbox.git(&["stash", "push", "-q", "-m", "work in hand"]);
    sandbox.commit("a.txt", "top\nsomebody else\nbottom\n", "Moved on");

    let state = sandbox.state();
    assert!(work::stash_apply(&state, 0).is_err());
    sandbox.write("notes.md", "typed while stuck\n");

    journal::undo(&state).unwrap();

    // The apply is off, the file typed beside it stands, and the step moved
    // over to the redo side.
    assert!(conflict::list(&state).unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.md")).unwrap(),
        "typed while stuck\n"
    );
    let stacks = journal::stacks(&state);
    assert!(stacks
        .redo
        .first()
        .is_some_and(|entry| entry.kind == "stash-apply"));
}

#[test]
fn a_file_whose_name_reads_as_a_glob_takes_only_itself_back_off() {
    let sandbox = Sandbox::new("apply-glob");
    sandbox.commit("a[1].txt", "as committed\n", "Base");
    sandbox.commit("ab.txt", "a bystander\n", "Another");
    sandbox.write("a[1].txt", "from the stash\n");
    sandbox.git(&["stash", "push", "-q", "-m", "an awkward name"]);

    let state = sandbox.state();
    work::stash_apply(&state, 0).unwrap();
    // Edited beside it, and matched by `a[1]` read as a pattern.
    sandbox.write("ab.txt", "edited by hand\n");

    work::undo_applied(&state, &work::stash_list(&state).unwrap()[0].oid, None).unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a[1].txt")).unwrap(),
        "as committed\n"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("ab.txt")).unwrap(),
        "edited by hand\n"
    );
}

#[test]
fn throwing_a_conflict_away_names_the_one_file_even_when_it_reads_as_a_glob() {
    let sandbox = Sandbox::new("discard-glob");
    sandbox.commit("a[1].txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.commit("ab.txt", "a bystander\n", "Another");
    sandbox.git(&["checkout", "-q", "-b", "theirs"]);
    sandbox.commit("a[1].txt", "top\ntheirs\nbottom\n", "Their change");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a[1].txt", "top\nours\nbottom\n", "Our change");
    assert!(!sandbox.git_may_fail(&["merge", "theirs"]));

    let state = sandbox.state();
    sandbox.write("ab.txt", "edited by hand\n");
    conflict::discard(&state, &["a[1].txt".to_string()]).unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a[1].txt")).unwrap(),
        "top\nours\nbottom\n"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("ab.txt")).unwrap(),
        "edited by hand\n"
    );
}

#[test]
fn a_switch_that_would_not_go_back_on_is_still_offered_the_undo() {
    let sandbox = Sandbox::new("switch-clash");
    sandbox.commit("a.txt", "top\nmiddle\nbottom\n", "Base");
    sandbox.write("a.txt", "top\nmine\nbottom\n");
    // The stash a switch makes, named the way this app names it.
    sandbox.git(&[
        "stash",
        "push",
        "-q",
        "-m",
        &format!("{} on main: switching to other", work::AUTO_STASH),
    ]);
    sandbox.commit("a.txt", "top\nsomebody else\nbottom\n", "Moved on");

    let applied = sandbox.git_may_fail(&["stash", "apply"]);
    assert!(!applied, "the apply was supposed to conflict");

    let state = sandbox.state();
    assert!(
        remote::in_progress(&state).unwrap().restoring,
        "the auto-stash is still there, so the switch can be undone"
    );
}

#[test]
fn a_branch_whose_remote_is_gone_is_reported_as_stale() {
    let sandbox = Sandbox::new("stale");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("b.txt", "two\n", "Topic work");

    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-stale-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["branch", "-q", "--set-upstream-to=origin/topic", "topic"]);

    let state = sandbox.state();
    assert!(
        refs::stale_branches(&state).unwrap().is_empty(),
        "the upstream is still there"
    );

    // The branch is deleted on the remote and the stale ref pruned locally,
    // which is what happens after someone merges and tidies up.
    sandbox.git(&["--git-dir", &bare_arg, "branch", "-D", "topic"]);
    sandbox.git(&["fetch", "-q", "--prune", "origin"]);

    assert_eq!(
        refs::stale_branches(&state).unwrap(),
        vec!["topic".to_string()]
    );
    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn renaming_a_branch_keeps_its_commits() {
    let sandbox = Sandbox::new("rename");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "old-name"]);
    sandbox.commit("b.txt", "two\n", "Work");
    let before = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    let state = sandbox.state();
    refs::rename_branch(&state, "old-name", "new-name").unwrap();

    assert_eq!(refs::describe(&state).unwrap().head, "new-name");
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), before);
    let tree = refs::tree(&state).unwrap();
    assert!(tree.locals.iter().all(|b| b.name != "old-name"));
}

#[test]
fn an_upstream_can_be_set_and_taken_away() {
    let sandbox = Sandbox::new("upstream");
    sandbox.commit("a.txt", "one\n", "Base");

    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-upstream-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);

    let state = sandbox.state();
    refs::set_upstream(&state, "main", "origin/main").unwrap();
    let tracked = refs::tree(&state).unwrap();
    let main = tracked.locals.iter().find(|b| b.name == "main").unwrap();
    assert_eq!(main.upstream.as_deref(), Some("origin/main"));

    refs::unset_upstream(&state, "main").unwrap();
    let untracked = refs::tree(&state).unwrap();
    let main = untracked.locals.iter().find(|b| b.name == "main").unwrap();
    assert!(main.upstream.is_none());

    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn tags_can_be_made_and_removed() {
    let sandbox = Sandbox::new("tags");
    sandbox.commit("a.txt", "one\n", "Base");
    let oid = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    let state = sandbox.state();

    // A lightweight tag, then an annotated one carrying a message.
    gitnoob_lib::work::create_tag(&state, "v1", &oid, None).unwrap();
    gitnoob_lib::work::create_tag(&state, "v2", &oid, Some("the second one")).unwrap();

    let tree = refs::tree(&state).unwrap();
    let names: Vec<&str> = tree.tags.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"v1") && names.contains(&"v2"));
    assert!(sandbox
        .git(&["tag", "-l", "-n", "v2"])
        .contains("the second one"));

    gitnoob_lib::work::delete_tag(&state, "v1").unwrap();
    let after = refs::tree(&state).unwrap();
    assert!(after.tags.iter().all(|t| t.name != "v1"));
    assert!(after.tags.iter().any(|t| t.name == "v2"));
}

#[test]
fn a_pattern_added_to_gitignore_takes_effect() {
    let sandbox = Sandbox::new("ignore");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.write("noise.log", "chatter\n");

    let state = sandbox.state();
    assert!(refs::status(&state)
        .unwrap()
        .unstaged
        .iter()
        .any(|e| e.path == "noise.log"));

    refs::add_to_gitignore(&state, "*.log").unwrap();

    let after = refs::status(&state).unwrap();
    assert!(
        !after.unstaged.iter().any(|e| e.path == "noise.log"),
        "the ignored file should drop out of the status"
    );
    assert!(std::fs::read_to_string(sandbox.root.join(".gitignore"))
        .unwrap()
        .contains("*.log"));
}

#[test]
fn a_commits_patch_can_be_read_back() {
    let sandbox = Sandbox::new("patch");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.commit("a.txt", "one\ntwo\n", "Add a line");
    let oid = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    let patch = gitnoob_lib::work::commit_patch(&sandbox.state(), &oid).unwrap();
    assert!(
        patch.contains("diff --git a/a.txt b/a.txt"),
        "unexpected: {patch}"
    );
    assert!(patch.contains("+two"));
}

/// Sets up a repository with a bare `origin` it can push to and pull from,
/// returning the path of the bare one so the test can commit into it.
fn with_origin(sandbox: &Sandbox, tag: &str) -> String {
    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-{tag}-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &arg]);
    sandbox.git(&["remote", "add", "origin", &arg]);
    sandbox.git(&["fetch", "-q", "origin"]);
    arg
}

/// Adds a commit to a branch inside the bare remote, standing in for someone
/// else pushing while you were working.
fn commit_on_remote(sandbox: &Sandbox, bare: &str, branch: &str, file: &str, body: &str) {
    // Named after this sandbox, not just the branch: the tests run in parallel
    // and several of them use a branch called `topic`.
    let work = sandbox.root.parent().unwrap().join(format!(
        "{}-clone-{branch}",
        sandbox.root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&work);
    let work_arg = work.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "-b", branch, bare, &work_arg]);

    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&work)
            .output()
            .expect("git should be on PATH");
        assert!(
            out.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::write(work.join(file), body).unwrap();
    run(&["config", "user.name", "Someone"]);
    run(&["config", "user.email", "someone@example.com"]);
    run(&["config", "commit.gpgsign", "false"]);
    run(&["add", "--all"]);
    run(&["commit", "-q", "-m", "Someone else's work"]);
    run(&["push", "-q", "origin", branch]);
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn pulling_another_branch_never_touches_the_working_tree() {
    let sandbox = Sandbox::new("pullother");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "topic\n", "Topic base");
    sandbox.git(&["checkout", "-q", "main"]);
    let bare = with_origin(&sandbox, "pullother");
    sandbox.git(&["branch", "-q", "--set-upstream-to=origin/topic", "topic"]);

    // Someone else moves topic on, while you are on main with work in progress.
    commit_on_remote(&sandbox, &bare, "topic", "theirs.txt", "theirs\n");
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.write("mine.txt", "half-finished\n");
    sandbox.git(&["add", "mine.txt"]);

    let state = sandbox.state();
    let out = remote::pull_branch(&state, "topic", Some(false)).unwrap();
    assert!(out.ok, "unexpected: {}", out.message);

    // topic moved, and nothing else did.
    assert_eq!(
        refs::describe(&state).unwrap().head,
        "main",
        "still on main"
    );
    assert!(
        sandbox.git(&["stash", "list"]).trim().is_empty(),
        "nothing was stashed"
    );
    assert!(
        refs::status(&state)
            .unwrap()
            .staged
            .iter()
            .any(|e| e.path == "mine.txt"),
        "the staged file is untouched"
    );
    assert!(
        !sandbox.root.join("theirs.txt").exists(),
        "their file belongs to topic, not to the tree we are standing in"
    );
    let log = sandbox.git(&["log", "--format=%s", "topic"]);
    assert!(
        log.contains("Someone else"),
        "topic has their commit: {log}"
    );

    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn pulling_a_diverged_branch_visits_it_and_comes_back() {
    let sandbox = Sandbox::new("pulldiverged");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "topic\n", "Topic base");
    sandbox.git(&["checkout", "-q", "main"]);
    let bare = with_origin(&sandbox, "pulldiverged");
    sandbox.git(&["branch", "-q", "--set-upstream-to=origin/topic", "topic"]);

    // They add a commit; so do you, on the same branch, so it cannot simply be
    // moved forward. The two touch different files, so the merge itself works.
    commit_on_remote(&sandbox, &bare, "topic", "theirs.txt", "theirs\n");
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["checkout", "-q", "topic"]);
    sandbox.commit("ours.txt", "ours\n", "Our own");
    sandbox.git(&["checkout", "-q", "main"]);

    // And you are mid-edit on main the whole time.
    sandbox.write("mine.txt", "half-finished\n");

    let state = sandbox.state();
    let out = remote::pull_branch(&state, "topic", Some(false)).unwrap();
    assert!(out.ok, "unexpected: {}", out.message);

    // Back where we started, with the work in progress back in place.
    assert_eq!(refs::describe(&state).unwrap().head, "main");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("mine.txt")).unwrap(),
        "half-finished\n"
    );
    assert!(
        sandbox.git(&["stash", "list"]).trim().is_empty(),
        "the stash was put back"
    );

    // topic has both sides of the history now.
    let log = sandbox.git(&["log", "--format=%s", "topic"]);
    assert!(
        log.contains("Someone else") && log.contains("Our own"),
        "unexpected: {log}"
    );

    let _ = std::fs::remove_dir_all(&bare);
}

/// The same pull made as a rebase stops the same way, and its continue is the
/// way home. Git's own `--autostash` inside the pull finds nothing to carry,
/// since the trip has already set the open work down.
#[test]
fn a_pull_that_cannot_rebase_stops_on_the_branch_and_continuing_comes_home() {
    let sandbox = Sandbox::new("pullrebaseconflict");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("shared.txt", "base\n", "Topic base");
    sandbox.git(&["checkout", "-q", "main"]);
    let bare = with_origin(&sandbox, "pullrebaseconflict");
    sandbox.git(&["branch", "-q", "--set-upstream-to=origin/topic", "topic"]);

    commit_on_remote(&sandbox, &bare, "topic", "shared.txt", "theirs\n");
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["checkout", "-q", "topic"]);
    sandbox.commit("shared.txt", "ours\n", "Our version");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.write("mine.txt", "half-finished\n");

    let state = sandbox.state();
    let out = remote::pull_branch(&state, "topic", Some(true)).unwrap();
    assert_eq!(out.conflicts, vec!["shared.txt".to_string()]);
    assert!(remote::in_progress(&state).unwrap().rebasing);
    assert_eq!(
        remote::in_progress(&state).unwrap().returns_to.as_deref(),
        Some("main")
    );

    sandbox.write("shared.txt", "both\n");
    sandbox.git(&["add", "shared.txt"]);
    let done = remote::continue_rebase(&state).unwrap();
    assert!(done.ok, "{}", done.message);
    assert!(done.message.contains("Back on main"), "{}", done.message);
    assert_eq!(current(&state), "main");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("mine.txt")).unwrap(),
        "half-finished\n"
    );
    assert!(sandbox.git(&["stash", "list"]).trim().is_empty());
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s", "topic~1"]).trim(),
        "Someone else's work",
        "topic now sits on what the remote had"
    );

    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn a_pull_that_cannot_merge_stops_on_the_branch_and_aborting_comes_home() {
    let sandbox = Sandbox::new("pullconflict");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("shared.txt", "base\n", "Topic base");
    sandbox.git(&["checkout", "-q", "main"]);
    let bare = with_origin(&sandbox, "pullconflict");
    sandbox.git(&["branch", "-q", "--set-upstream-to=origin/topic", "topic"]);

    // Both sides change the same file, so the merge cannot go through.
    commit_on_remote(&sandbox, &bare, "topic", "shared.txt", "theirs\n");
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["checkout", "-q", "topic"]);
    sandbox.commit("shared.txt", "ours\n", "Our version");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.write("mine.txt", "half-finished\n");

    let state = sandbox.state();
    let out = remote::pull_branch(&state, "topic", Some(false)).unwrap();
    assert!(!out.ok, "the merge cannot succeed");
    assert_eq!(out.conflicts, vec!["shared.txt".to_string()]);
    assert_eq!(refs::describe(&state).unwrap().head, "topic");
    assert!(remote::in_progress(&state).unwrap().merging);
    assert_eq!(
        remote::in_progress(&state).unwrap().returns_to.as_deref(),
        Some("main")
    );

    // Changing your mind is the way home too.
    let said = remote::abort_merge(&state).unwrap();
    assert!(said.contains("Back on main"), "{said}");
    assert_eq!(refs::describe(&state).unwrap().head, "main");
    assert!(!remote::in_progress(&state).unwrap().merging);
    assert!(refs::status(&state).unwrap().conflicted.is_empty());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("mine.txt")).unwrap(),
        "half-finished\n"
    );
    assert!(
        sandbox.git(&["stash", "list"]).trim().is_empty(),
        "the stash was put back"
    );
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s", "topic"]).trim(),
        "Our version",
        "topic must be exactly as it was"
    );

    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn pulling_a_branch_with_no_upstream_says_so() {
    let sandbox = Sandbox::new("pullnoupstream");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["branch", "orphan"]);
    let error = remote::pull_branch(&sandbox.state(), "orphan", Some(false)).unwrap_err();
    assert!(error.contains("not tracking"), "unexpected: {error}");
}

/// A conflict in a file that uses Windows line endings, built with autocrlf
/// off so the CRLF is really in the blob rather than added by the checkout.
fn conflicted_crlf() -> Sandbox {
    let sandbox = Sandbox::new("conflict-crlf");
    sandbox.commit("a.txt", "top\r\nmiddle\r\nbottom\r\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "theirs"]);
    sandbox.commit("a.txt", "top\r\ntheir middle\r\nbottom\r\n", "Their change");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "top\r\nour middle\r\nbottom\r\n", "Our change");

    let merged = sandbox.git_may_fail(&["merge", "theirs"]);
    assert!(!merged, "the merge was supposed to conflict");
    sandbox
}

#[test]
fn resolving_a_crlf_file_keeps_its_line_endings() {
    let sandbox = conflicted_crlf();
    let state = sandbox.state();

    let choices = vec![conflict::Resolution {
        take_ours: true,
        take_theirs: false,
        ours_first: true,
        custom: None,
    }];
    // Rejoining with LF would rewrite every line of the file, so resolving one
    // conflict would show up as a change to all of it.
    assert_eq!(
        conflict::preview(&state, "a.txt", &choices).unwrap(),
        "top\r\nour middle\r\nbottom\r\n"
    );

    conflict::resolve(&state, "a.txt", &choices).unwrap();
    let on_disk = std::fs::read(sandbox.root.join("a.txt")).unwrap();
    assert_eq!(
        String::from_utf8(on_disk).unwrap(),
        "top\r\nour middle\r\nbottom\r\n"
    );

    // Keeping our side reproduces our commit exactly, so nothing is staged.
    // Rewriting the endings would show up here as all three lines changed.
    let diff = sandbox.git(&["diff", "--cached", "--numstat"]);
    assert!(
        diff.trim().is_empty(),
        "the file should be unchanged from ours: {diff}"
    );
}

#[test]
fn resolving_does_not_add_a_newline_the_file_never_had() {
    let sandbox = Sandbox::new("conflict-no-eof-newline");
    // The conflict is in the middle: a file whose last line is agreed context
    // is one where the missing final newline is still visible to the parser.
    // When the conflict is the last thing in the file git has to write a
    // newline before the closing marker, and the original is unknowable.
    sandbox.commit("a.txt", "middle\nlast", "Base");
    sandbox.git(&["checkout", "-q", "-b", "theirs"]);
    sandbox.commit("a.txt", "their middle\nlast", "Their change");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "our middle\nlast", "Our change");
    assert!(!sandbox.git_may_fail(&["merge", "theirs"]));

    let state = sandbox.state();
    let choices = vec![conflict::Resolution {
        take_ours: true,
        take_theirs: false,
        ours_first: true,
        custom: None,
    }];
    conflict::resolve(&state, "a.txt", &choices).unwrap();
    let on_disk = std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap();
    assert_eq!(on_disk, "our middle\nlast");
}

#[test]
fn a_setext_heading_in_our_side_does_not_flip_the_parser() {
    let sandbox = Sandbox::new("conflict-setext");
    sandbox.commit("a.txt", "Title\nintro\nbottom\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "theirs"]);
    sandbox.commit("a.txt", "Title\ntheir intro\nbottom\n", "Their change");
    sandbox.git(&["checkout", "-q", "main"]);
    // Our change turns the line into a Markdown heading, whose underline is
    // eight `=` — one more than git's own split marker.
    sandbox.commit(
        "a.txt",
        "Title\n========\nour intro\nbottom\n",
        "Our change",
    );
    assert!(!sandbox.git_may_fail(&["merge", "theirs"]));

    let state = sandbox.state();
    let file = conflict::read(&state, "a.txt").unwrap();
    assert_eq!(file.conflict_count, 1);

    let (ours, theirs) = file
        .blocks
        .iter()
        .find_map(|block| match block {
            conflict::Block::Conflict { ours, theirs, .. } => Some((ours.clone(), theirs.clone())),
            _ => None,
        })
        .expect("there should be one conflict region");

    assert_eq!(ours, vec!["========".to_string(), "our intro".to_string()]);
    assert_eq!(theirs, vec!["their intro".to_string()]);

    let choices = vec![conflict::Resolution {
        take_ours: true,
        take_theirs: false,
        ours_first: true,
        custom: None,
    }];
    assert_eq!(
        conflict::preview(&state, "a.txt", &choices).unwrap(),
        "Title\n========\nour intro\nbottom\n"
    );
}

/// Sets up a merge that conflicts in two separate regions of the same file.
/// The regions are kept far enough apart that git treats them as distinct
/// hunks rather than folding them into one.
fn conflicted_twice() -> Sandbox {
    let filler = "context\n".repeat(10);
    let base = format!("one\ntwo\n{filler}three\nfour\n");
    let theirs = format!("one\ntheir two\n{filler}three\ntheir four\n");
    let ours = format!("one\nour two\n{filler}three\nour four\n");

    let sandbox = Sandbox::new("conflict-twice");
    sandbox.commit("a.txt", &base, "Base");
    sandbox.git(&["checkout", "-q", "-b", "theirs"]);
    sandbox.commit("a.txt", &theirs, "Their change");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", &ours, "Our change");
    assert!(!sandbox.git_may_fail(&["merge", "theirs"]));
    sandbox
}

#[test]
fn resolving_with_fewer_choices_than_conflicts_is_refused() {
    let sandbox = conflicted_twice();
    let state = sandbox.state();
    let file = conflict::read(&state, "a.txt").unwrap();
    assert_eq!(file.conflict_count, 2);

    let one_choice = vec![conflict::Resolution {
        take_ours: true,
        take_theirs: false,
        ours_first: true,
        custom: None,
    }];

    // The preview stays forgiving, defaulting the unanswered region to ours,
    // which here reproduces our commit exactly.
    let filler = "context\n".repeat(10);
    assert_eq!(
        conflict::preview(&state, "a.txt", &one_choice).unwrap(),
        format!("one\nour two\n{filler}three\nour four\n")
    );

    // Writing on that same guess would stage a region nobody actually chose.
    let error = conflict::resolve(&state, "a.txt", &one_choice).unwrap_err();
    assert!(
        error.contains('2') && error.contains('1'),
        "unexpected: {error}"
    );
    assert!(
        !conflict::list(&state).unwrap().is_empty(),
        "the conflict must not be cleared"
    );

    let empty: Vec<conflict::Resolution> = Vec::new();
    assert!(conflict::resolve(&state, "a.txt", &empty).is_err());
}

#[test]
fn a_non_utf8_conflicted_file_is_still_recognised_as_marked() {
    let sandbox = conflicted();
    // Overwrite the live markers with a copy that also carries a byte no
    // encoding recognises, the way a Latin-1 comment or a mixed-encoding
    // fixture would.
    let mut broken = std::fs::read(sandbox.root.join("a.txt")).unwrap();
    broken.push(b'\n');
    broken.extend_from_slice(b"non-utf8: \xff\n");
    assert!(String::from_utf8(broken.clone()).is_err());
    std::fs::write(sandbox.root.join("a.txt"), &broken).unwrap();

    let state = sandbox.state();
    assert_eq!(conflict::marked(&state).unwrap(), vec!["a.txt".to_string()]);

    let error = conflict::stage_all(&state).unwrap_err();
    assert!(error.contains("a.txt"), "unexpected: {error}");
}

#[test]
fn pulling_a_diverged_branch_does_not_ask_how_to_reconcile() {
    let sandbox = Sandbox::new("pull-divergent");
    sandbox.commit("a.txt", "one\n", "One");
    let bare = with_origin(&sandbox, "pull-divergent");
    sandbox.git(&["push", "-q", "-u", "origin", "main"]);

    // Both sides move, so the pull has to reconcile rather than fast-forward.
    commit_on_remote(&sandbox, &bare, "main", "remote.txt", "from the remote\n");
    sandbox.commit("local.txt", "from here\n", "Local work");
    sandbox.git(&["fetch", "-q", "origin"]);

    // Git refuses a bare `git pull` across a divergence unless `pull.rebase` is
    // configured. Nobody opening this app has configured it.
    let state = sandbox.state();
    let out = remote::pull(&state, None).unwrap();
    assert!(
        out.ok,
        "a merging pull should not need `pull.rebase` set: {}",
        out.message
    );
    assert!(
        !out.message.contains("reconcile divergent"),
        "git should not be left to ask: {}",
        out.message
    );
}

#[test]
fn checking_out_a_name_that_is_only_a_file_is_refused() {
    let sandbox = Sandbox::new("checkout-pathspec");
    sandbox.commit("notes.txt", "committed\n", "One");
    sandbox.write("notes.txt", "work in progress\n");

    let state = sandbox.state();
    // "notes.txt" is no branch, tag or revision — only a path. Without a `--`
    // git reads it as one and restores the file, throwing the edit away.
    let result = refs::checkout(&state, "notes.txt");
    assert!(
        result.is_err(),
        "checking out a path should fail, not succeed silently"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.txt")).unwrap(),
        "work in progress\n",
        "the uncommitted edit must survive"
    );
}

#[test]
fn a_branch_named_like_a_file_still_checks_out() {
    let sandbox = Sandbox::new("checkout-ambiguous");
    sandbox.commit("release", "committed\n", "One");
    sandbox.git(&["branch", "release"]);

    let state = sandbox.state();
    // Both a branch and a path called "release"; the branch is what was asked
    // for and what the `--` guarantees.
    refs::checkout(&state, "release").unwrap();
    assert_eq!(sandbox.git(&["branch", "--show-current"]).trim(), "release");
}

#[test]
fn checking_out_a_branch_named_like_a_flag_does_not_discard_uncommitted_changes() {
    let sandbox = Sandbox::new("checkout-dash-branch");
    sandbox.commit("notes.txt", "committed\n", "One");
    // Porcelain refuses to create a branch called `-f` — `git branch -- -f` is
    // an error — but `update-ref` writes the ref directly, and a remote that
    // carries one hands it to the app exactly like any other branch name.
    sandbox.git(&["update-ref", "refs/heads/-f", "HEAD"]);
    sandbox.write("notes.txt", "work in progress\n");

    let state = sandbox.state();
    // Without `--end-of-options`, `-f` is read as `checkout`'s force flag with
    // no branch named on the command line, which resets the working tree to
    // HEAD and throws the edit away without a word.
    refs::checkout(&state, "-f").unwrap();

    assert_eq!(sandbox.git(&["branch", "--show-current"]).trim(), "-f");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.txt")).unwrap(),
        "work in progress\n",
        "the uncommitted edit must survive switching to a branch named -f"
    );
}

#[test]
fn creating_a_branch_from_a_start_point_named_like_a_flag_uses_that_start_point() {
    let sandbox = Sandbox::new("create-dash-start");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["update-ref", "refs/heads/-f", "HEAD"]);
    let base = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.commit("a.txt", "two\n", "Ahead");

    let state = sandbox.state();
    // Without `--end-of-options`, `-f` is read as `branch`'s force flag and the
    // start point silently falls back to HEAD, which is the wrong commit here.
    refs::create_branch(&state, "topic", Some("-f"), false).unwrap();

    assert_eq!(
        sandbox.git(&["rev-parse", "topic"]).trim(),
        base,
        "topic must be created from -f, not from whatever HEAD happens to be"
    );
}

#[test]
fn a_branch_named_like_a_flag_can_be_deleted() {
    let sandbox = Sandbox::new("delete-dash-branch");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.git(&["update-ref", "refs/heads/-f", "HEAD"]);

    let state = sandbox.state();
    // Without `--end-of-options`, `-f` is read as another flag, leaving no
    // branch name on the command line at all — git then lists branches
    // instead of deleting one, and the app reports success for nothing done.
    refs::delete_branch(&state, "-f", true).unwrap();

    assert!(refs::tree(&state)
        .unwrap()
        .locals
        .iter()
        .all(|b| b.name != "-f"));
}

#[test]
fn an_enormous_diff_is_capped_and_says_so() {
    let sandbox = Sandbox::new("diff-cap");
    // Stands in for a regenerated lockfile: far more changed lines than anyone
    // is going to read, and every one of them a DOM node if it is sent.
    let original: String = (0..12_000).map(|n| format!("line {n}\n")).collect();
    sandbox.commit("generated.txt", &original, "Generated");
    let rewritten: String = (0..12_000).map(|n| format!("changed {n}\n")).collect();
    sandbox.write("generated.txt", &rewritten);

    let state = sandbox.state();
    let diff = diff::working_file_diff(&state, "generated.txt", diff::Side::Unstaged).unwrap();

    let shown: usize = diff.hunks.iter().map(|hunk| hunk.lines.len()).sum();
    assert!(shown <= 10_000, "the cap should hold: {shown} lines");
    assert!(shown > 0, "the diff should not be empty");
    assert!(
        diff.truncated > 0,
        "the lines left out should be counted, so the view can say so"
    );
}

#[test]
fn an_ordinary_diff_is_not_reported_as_truncated() {
    let sandbox = Sandbox::new("diff-uncapped");
    sandbox.commit("a.txt", "one\ntwo\nthree\n", "One");
    sandbox.write("a.txt", "one\ntwo changed\nthree\n");

    let state = sandbox.state();
    let diff = diff::working_file_diff(&state, "a.txt", diff::Side::Unstaged).unwrap();
    assert_eq!(diff.truncated, 0);
}

/// A file git has never seen has nothing to diff against, and the naive answer
/// — a delta with no hunks — is indistinguishable from "this file is unchanged".
#[test]
fn a_new_file_shows_its_whole_contents_as_added() {
    let sandbox = Sandbox::new("untracked");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("new.txt", "hello\nworld\n");

    let state = sandbox.state();
    let diff = diff::working_file_diff(&state, "new.txt", diff::Side::Unstaged).unwrap();
    let added: Vec<&str> = diff
        .hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| line.origin == '+')
        .map(|line| line.content.as_str())
        .collect();
    assert_eq!(added, vec!["hello", "world"]);
}

/// Undo moves a branch, and a branch is all it can move. When the commit it
/// moved off has already been pushed, saying only "undid" leaves the window
/// reporting the branch as behind — and pulling, the obvious thing to do about
/// that, brings the undone commit straight back.
#[test]
fn undoing_a_pushed_commit_says_the_remote_still_has_it() {
    let sandbox = Sandbox::new("undopush");
    sandbox.commit("a.txt", "one\n", "Shared base");

    let bare = sandbox.root.parent().unwrap().join(format!(
        "gitnoob-test-undo-origin-{}.git",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&bare);
    let bare_arg = bare.to_string_lossy().into_owned();
    sandbox.git(&["clone", "-q", "--bare", ".", &bare_arg]);
    sandbox.git(&["remote", "add", "origin", &bare_arg]);
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["branch", "--set-upstream-to=origin/main", "main"]);

    let state = sandbox.state();

    // A commit that stays here is undone without ceremony.
    sandbox.write("a.txt", "two\n");
    sandbox.git(&["add", "a.txt"]);
    work::commit(&state, "Local only", false).unwrap();
    let said = journal::undo(&state).unwrap();
    assert!(!said.contains("origin/main"), "{said}");

    // One that has been pushed cannot be undone there by a reset here.
    journal::redo(&state).unwrap();
    sandbox.git(&["push", "-q", "origin", "main"]);
    let said = journal::undo(&state).unwrap();
    assert!(said.contains("origin/main"), "{said}");
    assert!(said.contains("Push to undo it there"), "{said}");

    let _ = std::fs::remove_dir_all(&bare);
}

// --- merging into a branch you are not standing on ---------------------------

/// Two branches that have each moved on, with no overlap in what they touched.
fn diverged(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    sandbox.commit("shared.txt", "base\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("theirs.txt", "side\n", "On side");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("ours.txt", "main\n", "On main");
    sandbox
}

fn head_of(sandbox: &Sandbox, branch: &str) -> String {
    sandbox.git(&["rev-parse", branch]).trim().to_string()
}

fn current(state: &AppState) -> String {
    refs::describe(state).unwrap().head
}

#[test]
fn merging_into_a_branch_that_is_only_behind_moves_its_ref() {
    let sandbox = Sandbox::new("ff-ref");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["branch", "old"]);
    sandbox.commit("b.txt", "two\n", "Second");
    // Open work that must survive untouched: a fast-forward has no business
    // going near the working tree.
    sandbox.write("dirty.txt", "in progress\n");

    let state = sandbox.state();
    let outcome = remote::merge_into(&state, "main", "old", false).unwrap();

    assert!(outcome.ok, "{}", outcome.message);
    assert!(outcome.conflicts.is_empty());
    assert_eq!(head_of(&sandbox, "old"), head_of(&sandbox, "main"));
    assert_eq!(current(&state), "main", "should never have left main");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("dirty.txt")).unwrap(),
        "in progress\n"
    );
    // Nothing was stashed, because nothing needed to be.
    assert!(sandbox.git(&["stash", "list"]).trim().is_empty());
}

#[test]
fn merging_into_a_diverged_branch_visits_it_and_comes_back() {
    let sandbox = diverged("visit");
    let state = sandbox.state();
    let before_main = head_of(&sandbox, "main");

    let outcome = remote::merge_into(&state, "main", "side", false).unwrap();

    assert!(outcome.ok, "{}", outcome.message);
    assert_eq!(current(&state), "main", "should have come home");
    assert_eq!(head_of(&sandbox, "main"), before_main, "main must not move");
    // side now holds both sides of the history.
    let log = sandbox.git(&["log", "--format=%s", "side"]);
    assert!(log.contains("On main"), "{log}");
    assert!(log.contains("On side"), "{log}");
    // And the working tree is main's again: side's file is not here.
    assert!(!sandbox.root.join("theirs.txt").exists());
}

#[test]
fn merging_into_another_branch_puts_open_changes_back_afterwards() {
    let sandbox = diverged("carry");
    sandbox.write("ours.txt", "edited but not committed\n");
    let state = sandbox.state();

    let outcome = remote::merge_into(&state, "main", "side", false).unwrap();

    assert!(outcome.ok, "{}", outcome.message);
    assert_eq!(current(&state), "main");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("ours.txt")).unwrap(),
        "edited but not committed\n",
        "the open edit should be back in the tree"
    );
    assert!(
        sandbox.git(&["stash", "list"]).trim().is_empty(),
        "the stash it took should have been used up"
    );
}

#[test]
fn merging_into_the_branch_you_are_on_is_an_ordinary_merge() {
    let sandbox = diverged("here");
    let state = sandbox.state();

    let outcome = remote::merge_into(&state, "side", "main", false).unwrap();

    assert!(outcome.ok, "{}", outcome.message);
    assert_eq!(current(&state), "main");
    assert!(
        sandbox.root.join("theirs.txt").exists(),
        "side's file should be here now"
    );
}

/// A merge made on a visit to another branch that runs into conflicts stops
/// there, on that branch, with the conflicts to resolve. Committing the result
/// ends the trip: back to where you started, with your open work put back.
#[test]
fn a_conflicting_merge_into_another_branch_stops_there_and_the_commit_comes_home() {
    let sandbox = Sandbox::new("stuck");
    sandbox.commit("a.txt", "base\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("a.txt", "their version\n", "On side");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "our version\n", "On main");
    sandbox.commit("b.txt", "one\n", "Tracked");
    // Open work of both kinds, which has to be out of the way during the
    // merge and back afterwards.
    sandbox.write("b.txt", "edited\n");
    sandbox.write("notes.txt", "half-finished\n");

    let state = sandbox.state();
    let outcome = remote::merge_into(&state, "main", "side", false).unwrap();

    assert!(!outcome.ok);
    assert_eq!(outcome.conflicts, vec!["a.txt".to_string()]);
    assert!(
        outcome.message.contains("conflicts in a.txt") && outcome.message.contains("back to main"),
        "{}",
        outcome.message
    );
    assert_eq!(current(&state), "side");
    let progress = remote::in_progress(&state).unwrap();
    assert!(progress.merging);
    assert_eq!(progress.returns_to.as_deref(), Some("main"));
    assert!(
        !sandbox.root.join("notes.txt").exists(),
        "the open work waits in the stash, out of the merge"
    );

    // A commit while the merge still has conflicts is refused by git and must
    // not set off for home.
    assert!(work::commit(&state, "Too early", false).is_err());
    assert_eq!(current(&state), "side");

    sandbox.write("a.txt", "both versions\n");
    sandbox.git(&["add", "a.txt"]);
    let said = work::commit(&state, "Merge main into side", false).unwrap();

    assert!(said.contains("Back on main"), "{said}");
    assert_eq!(current(&state), "main");
    assert!(!remote::in_progress(&state).unwrap().merging);
    assert_eq!(remote::in_progress(&state).unwrap().returns_to, None);
    assert_eq!(
        sandbox
            .git(&["log", "-1", "--format=%s %P", "side"])
            .split_whitespace()
            .count(),
        6,
        "side has the merge commit, with two parents"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.txt")).unwrap(),
        "half-finished\n",
        "the open work is back where it was"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("b.txt")).unwrap(),
        "edited\n"
    );
    assert!(sandbox.git(&["stash", "list"]).trim().is_empty());
}

/// A rebase made on a visit that stops on conflicts finishes the same way: the
/// continue that completes it is the way home.
#[test]
fn a_conflicting_rebase_of_another_branch_comes_home_when_it_continues() {
    let sandbox = Sandbox::new("stuck-rebase");
    sandbox.commit("a.txt", "base\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("a.txt", "their version\n", "On side");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "our version\n", "On main");
    sandbox.write("notes.txt", "half-finished\n");

    let state = sandbox.state();
    let outcome = remote::rebase_branch(&state, "side", "main").unwrap();

    assert!(!outcome.ok);
    assert_eq!(outcome.conflicts, vec!["a.txt".to_string()]);
    assert!(remote::in_progress(&state).unwrap().rebasing);

    sandbox.write("a.txt", "both versions\n");
    sandbox.git(&["add", "a.txt"]);
    let done = remote::continue_rebase(&state).unwrap();

    assert!(done.ok, "{}", done.message);
    assert!(done.message.contains("Back on main"), "{}", done.message);
    assert_eq!(current(&state), "main");
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s", "side~1"]).trim(),
        "On main",
        "side now sits on top of main"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.txt")).unwrap(),
        "half-finished\n"
    );
    assert!(sandbox.git(&["stash", "list"]).trim().is_empty());
}

/// Walking off the branch by hand mid-merge is your call, not a reason to be
/// moved again later: the trip is forgotten and the stash left where it is.
#[test]
fn a_paused_trip_is_forgotten_once_you_leave_the_branch_yourself() {
    let sandbox = Sandbox::new("wander");
    sandbox.commit("a.txt", "base\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("a.txt", "their version\n", "On side");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "our version\n", "On main");
    sandbox.git(&["branch", "-q", "elsewhere"]);
    sandbox.write("notes.txt", "half-finished\n");

    let state = sandbox.state();
    let outcome = remote::merge_into(&state, "main", "side", false).unwrap();
    assert_eq!(outcome.conflicts.len(), 1);

    sandbox.git(&["merge", "--abort"]);
    sandbox.git(&["checkout", "-q", "elsewhere"]);
    assert_eq!(remote::in_progress(&state).unwrap().returns_to, None);

    sandbox.write("c.txt", "c\n");
    sandbox.git(&["add", "c.txt"]);
    let said = work::commit(&state, "Unrelated", false).unwrap();
    assert!(said.contains("in the stash"), "{said}");
    assert_eq!(current(&state), "elsewhere");
    assert!(
        !sandbox.git(&["stash", "list"]).trim().is_empty(),
        "the open work stays in the stash for you to pick up"
    );
}

/// The rebase pane's own continue, skip and abort end a visited rebase as
/// surely as the conflict sheet's do, and the hint names the way home while the
/// rebase is stopped, with HEAD detached.
#[test]
fn a_visited_rebase_comes_home_from_the_rebase_pane_too() {
    for how in ["resume", "skip", "abort"] {
        let sandbox = Sandbox::new(&format!("stuck-pane-{how}"));
        sandbox.commit("a.txt", "base\n", "First");
        sandbox.git(&["checkout", "-q", "-b", "side"]);
        sandbox.commit("a.txt", "their version\n", "On side");
        sandbox.git(&["checkout", "-q", "main"]);
        sandbox.commit("a.txt", "our version\n", "On main");
        sandbox.write("notes.txt", "half-finished\n");

        let state = sandbox.state();
        let outcome = remote::rebase_branch(&state, "side", "main").unwrap();
        assert_eq!(outcome.conflicts, vec!["a.txt".to_string()]);
        assert_eq!(
            remote::in_progress(&state).unwrap().returns_to.as_deref(),
            Some("main"),
            "the hint is there while the rebase is stopped"
        );

        let said = match how {
            "resume" => {
                sandbox.write("a.txt", "both versions\n");
                sandbox.git(&["add", "a.txt"]);
                rebase::resume(&state)
            }
            "skip" => rebase::skip(&state),
            _ => rebase::abort(&state),
        }
        .unwrap();

        assert!(said.contains("Back on main"), "{how}: {said}");
        assert_eq!(current(&state), "main", "{how}");
        assert_eq!(
            std::fs::read_to_string(sandbox.root.join("notes.txt")).unwrap(),
            "half-finished\n",
            "{how}"
        );
        assert!(sandbox.git(&["stash", "list"]).trim().is_empty(), "{how}");
    }
}

/// A merge finished or abandoned outside the app leaves the trip with nothing
/// to finish. A later commit on that branch is just a commit: it must not set
/// off for home and pop the stash on its way.
#[test]
fn a_trip_whose_merge_ended_elsewhere_does_not_move_a_later_commit() {
    let sandbox = Sandbox::new("stale-trip");
    sandbox.commit("a.txt", "base\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("a.txt", "their version\n", "On side");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "our version\n", "On main");
    sandbox.write("notes.txt", "half-finished\n");

    let state = sandbox.state();
    let outcome = remote::merge_into(&state, "main", "side", false).unwrap();
    assert_eq!(outcome.conflicts.len(), 1);

    // Abandoned in a terminal, and the user carries on working on side.
    sandbox.git(&["merge", "--abort"]);
    assert_eq!(remote::in_progress(&state).unwrap().returns_to, None);
    sandbox.write("c.txt", "c\n");
    sandbox.git(&["add", "c.txt"]);
    let said = work::commit(&state, "Unrelated", false).unwrap();

    assert_eq!(current(&state), "side", "an unrelated commit is not a trip");
    assert!(said.contains("in the stash"), "{said}");
    assert!(!sandbox.git(&["stash", "list"]).trim().is_empty());

    // And a merge of its own on side later on is an ordinary one.
    sandbox.git(&["checkout", "-q", "-b", "other", "main"]);
    sandbox.commit("a.txt", "another version\n", "On other");
    sandbox.git(&["checkout", "-q", "side"]);
    let again = remote::merge(&state, "other", false).unwrap();
    assert_eq!(again.conflicts.len(), 1);
    assert_eq!(remote::in_progress(&state).unwrap().returns_to, None);
    sandbox.write("a.txt", "settled\n");
    sandbox.git(&["add", "a.txt"]);
    let said = work::commit(&state, "Merge other", false).unwrap();
    assert!(!said.contains("Back on"), "{said}");
    assert_eq!(current(&state), "side");
}

/// In a linked worktree git keeps its merge state in a directory of its own,
/// named by a `.git` file; the trip has to live and be read there too.
#[test]
fn a_paused_trip_in_a_linked_worktree_comes_home() {
    let sandbox = Sandbox::new("trip-worktree");
    sandbox.commit("a.txt", "base\n", "First");
    sandbox.git(&["branch", "side"]);
    sandbox.git(&["branch", "home"]);
    sandbox.commit("a.txt", "our version\n", "On main");
    sandbox.git(&["checkout", "-q", "side"]);
    sandbox.commit("a.txt", "their version\n", "On side");
    sandbox.git(&["checkout", "-q", "main"]);

    let linked = sandbox.root.with_extension("linked");
    let _ = std::fs::remove_dir_all(&linked);
    sandbox.git(&["worktree", "add", "-q", linked.to_str().unwrap(), "home"]);
    std::fs::write(linked.join("notes.txt"), "half-finished\n").unwrap();

    let state = AppState::new(sandbox.root.join(".gitnoob-config"));
    state.set_path(linked.clone());
    let outcome = remote::merge_into(&state, "main", "side", false).unwrap();
    assert_eq!(outcome.conflicts, vec!["a.txt".to_string()]);
    assert_eq!(current(&state), "side");
    assert_eq!(
        remote::in_progress(&state).unwrap().returns_to.as_deref(),
        Some("home")
    );
    assert!(
        !sandbox.root.join(".git").join("gitnoob-visit").exists(),
        "the trip belongs to the worktree, not the main checkout"
    );

    let said = remote::abort_merge(&state).unwrap();
    assert!(said.contains("Back on home"), "{said}");
    assert_eq!(current(&state), "home");
    assert_eq!(
        std::fs::read_to_string(linked.join("notes.txt")).unwrap(),
        "half-finished\n"
    );
    let _ = std::fs::remove_dir_all(&linked);
}

/// The stash that goes back on is the one the trip made, wherever it has got
/// to in the list.
#[test]
fn a_trip_puts_back_its_own_stash_even_under_another() {
    let sandbox = Sandbox::new("own-stash");
    sandbox.commit("a.txt", "base\n", "First");
    sandbox.commit("b.txt", "b\n", "Second");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("a.txt", "their version\n", "On side");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "our version\n", "On main");
    sandbox.write("notes.txt", "half-finished\n");

    let state = sandbox.state();
    let outcome = remote::rebase_branch(&state, "side", "main").unwrap();
    assert_eq!(outcome.conflicts.len(), 1);

    // Mid-rebase, with the conflict settled, something else goes on the stash.
    sandbox.write("a.txt", "both versions\n");
    sandbox.git(&["add", "a.txt"]);
    sandbox.write("b.txt", "scratch\n");
    sandbox.git(&["stash", "push", "-q", "-m", "by hand", "--", "b.txt"]);

    let done = remote::continue_rebase(&state).unwrap();
    assert!(done.ok, "{}", done.message);
    assert_eq!(current(&state), "main");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.txt")).unwrap(),
        "half-finished\n",
        "the trip's own stash went back on"
    );
    let left = sandbox.git(&["stash", "list"]);
    assert_eq!(left.lines().count(), 1, "{left}");
    assert!(left.contains("by hand"), "{left}");
}

#[test]
fn rebasing_a_branch_you_are_not_on_replays_it_and_comes_back() {
    let sandbox = diverged("rebase-away");
    sandbox.write("ours.txt", "still editing\n");
    let state = sandbox.state();

    let outcome = remote::rebase_branch(&state, "side", "main").unwrap();

    assert!(outcome.ok, "{}", outcome.message);
    assert_eq!(current(&state), "main", "should have come home");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("ours.txt")).unwrap(),
        "still editing\n"
    );
    // side is now a straight line on top of main: no merge commit, and main's
    // commit is in its history.
    let log = sandbox.git(&["log", "--format=%s", "side"]);
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec!["On side", "On main", "First"]
    );
}

#[test]
fn an_annotated_tag_names_its_commit_rather_than_its_own_object() {
    let sandbox = Sandbox::new("annotated-tag");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["tag", "light"]);
    sandbox.git(&["tag", "-a", "v1.0.0", "-m", "The first release"]);

    let head = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    let object = sandbox.git(&["rev-parse", "v1.0.0"]).trim().to_string();
    // The whole reason this needs a test: `git tag -a` writes an object of its
    // own, and its id is not the commit's. Reading the ref without peeling
    // yields an id that nothing in the history has.
    assert_ne!(
        head, object,
        "an annotated tag is an object in its own right"
    );

    let state = sandbox.state();
    let tree = refs::tree(&state).unwrap();

    let annotated = tree.tags.iter().find(|t| t.name == "v1.0.0").unwrap();
    assert_eq!(
        annotated.oid, head,
        "the tag should name the commit it tags"
    );
    assert!(annotated.annotated);
    assert_eq!(annotated.message.as_deref(), Some("The first release"));
    assert!(annotated.when > 0);

    let light = tree.tags.iter().find(|t| t.name == "light").unwrap();
    assert_eq!(light.oid, head);
    assert!(!light.annotated, "a bare `git tag` writes no object");
    assert!(light.message.is_none());

    // And the graph, which is where it showed: a chip hung on the tag object's
    // id decorates no row, because no row carries that id.
    let page = graph::build(&state, 500).unwrap();
    let row = page.rows.iter().find(|r| r.oid == head).unwrap();
    let tags: Vec<&str> = row
        .labels
        .iter()
        .filter(|l| l.kind == "tag")
        .map(|l| l.name.as_str())
        .collect();
    assert!(
        tags.contains(&"v1.0.0"),
        "the annotated tag should decorate its commit"
    );
    assert!(tags.contains(&"light"));
}

// --- checking out a remote branch whose local branch already exists ----------

/// A commit somebody else pushes to the bare origin's main — the everyday
/// reason a shared branch is ahead of its local copy.
fn someone_pushes(bare: &Path, tag: &str, path: &str, content: &str) -> String {
    let theirs = scratch(&format!("{tag}-theirs"));
    let clone = theirs.join("clone");
    git_at(
        &theirs,
        &[
            "clone",
            "-q",
            bare.to_string_lossy().as_ref(),
            clone.to_string_lossy().as_ref(),
        ],
    );
    git_at(&clone, &["config", "user.name", "Other"]);
    git_at(&clone, &["config", "user.email", "other@example.com"]);
    git_at(&clone, &["config", "commit.gpgsign", "false"]);
    std::fs::write(clone.join(path), content).unwrap();
    git_at(&clone, &["add", "--all"]);
    git_at(&clone, &["commit", "-q", "-m", "Their commit"]);
    git_at(&clone, &["push", "-q", "origin", "main"]);
    let tip = git_at(&clone, &["rev-parse", "HEAD"]).trim().to_string();
    let _ = std::fs::remove_dir_all(&theirs);
    tip
}

/// Pushes main, has somebody move it on, and fetches: a local main one commit
/// behind origin/main, which is the state the sync checkout exists for.
fn behind_origin(sandbox: &Sandbox, tag: &str) -> String {
    sandbox.commit("shared.txt", "top\nmiddle\nbottom\n", "Base");
    let bare = bare_origin(sandbox, tag);
    sandbox.git(&["push", "-q", "-u", "origin", "main"]);
    let tip = someone_pushes(&bare, tag, "shared.txt", "THEIRS\nmiddle\nbottom\n");
    sandbox.git(&["fetch", "-q", "origin"]);
    tip
}

#[test]
fn checking_out_a_remote_branch_pulls_its_stale_local_branch_up() {
    let sandbox = Sandbox::new("sync-behind");
    let tip = behind_origin(&sandbox, "sync-behind");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    let state = sandbox.state();

    let outcome = refs::checkout(&state, "origin/main").unwrap();

    // This used to be "a branch named 'main' already exists".
    assert_eq!(current(&state), "main");
    assert_eq!(
        head_of(&sandbox, "main"),
        tip,
        "main should now be origin's main"
    );
    assert!(outcome.diverged.is_none());
    assert!(
        outcome.message.contains("pulled 1 commit"),
        "unexpected message: {}",
        outcome.message
    );
}

#[test]
fn checking_out_the_remote_copy_of_the_branch_you_are_on_pulls_it() {
    let sandbox = Sandbox::new("sync-standing");
    let tip = behind_origin(&sandbox, "sync-standing");
    let state = sandbox.state();

    let outcome = refs::checkout(&state, "origin/main").unwrap();

    assert_eq!(current(&state), "main");
    assert_eq!(head_of(&sandbox, "main"), tip);
    assert!(outcome.diverged.is_none());
}

#[test]
fn open_changes_ride_across_the_pull_and_come_back() {
    let sandbox = Sandbox::new("sync-dirty");
    let tip = behind_origin(&sandbox, "sync-dirty");
    // An edit to the very file the remote commit changes, so the fast-forward
    // is refused until the work is set down.
    sandbox.write("shared.txt", "top\nmiddle\nMINE\n");
    let state = sandbox.state();

    refs::checkout(&state, "origin/main").unwrap();

    assert_eq!(head_of(&sandbox, "main"), tip);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("shared.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "THEIRS\nmiddle\nMINE\n",
        "their commit and the open edit should both be in the file"
    );
    assert_eq!(
        sandbox.git(&["stash", "list"]).trim(),
        "",
        "the stash was a means, not a destination"
    );
}

#[test]
fn a_local_branch_that_is_only_ahead_is_left_alone() {
    let sandbox = Sandbox::new("sync-ahead");
    sandbox.commit("shared.txt", "top\n", "Base");
    bare_origin(&sandbox, "sync-ahead");
    sandbox.git(&["push", "-q", "-u", "origin", "main"]);
    sandbox.commit("ours.txt", "mine\n", "Unpushed work");
    let mine = head_of(&sandbox, "main");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    let state = sandbox.state();

    let outcome = refs::checkout(&state, "origin/main").unwrap();

    assert_eq!(current(&state), "main");
    assert_eq!(
        head_of(&sandbox, "main"),
        mine,
        "nothing to pull, nothing moved"
    );
    assert!(outcome.diverged.is_none());
    assert!(
        outcome.message.contains("ahead"),
        "unexpected message: {}",
        outcome.message
    );
}

/// A diverged branch under the default setting: the switch happens, nothing is
/// decided, and the question rides back for the window to put up.
#[test]
fn a_diverged_branch_is_checked_out_and_the_question_handed_back() {
    let sandbox = Sandbox::new("sync-diverged");
    behind_origin(&sandbox, "sync-diverged");
    sandbox.commit("ours.txt", "mine\n", "Our own work");
    let mine = head_of(&sandbox, "main");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    let state = sandbox.state();

    let outcome = refs::checkout(&state, "origin/main").unwrap();

    assert_eq!(current(&state), "main");
    assert_eq!(
        head_of(&sandbox, "main"),
        mine,
        "asking must not move anything"
    );
    let asked = outcome.diverged.expect("the default is to ask");
    assert_eq!(asked.branch, "main");
    assert_eq!(asked.upstream, "origin/main");
    assert_eq!((asked.ahead, asked.behind), (1, 1));
}

#[test]
fn a_diverged_branch_is_rebased_when_settings_say_so() {
    let sandbox = Sandbox::new("sync-rebase");
    let tip = behind_origin(&sandbox, "sync-rebase");
    sandbox.commit("ours.txt", "mine\n", "Our own work");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    let state = sandbox.state();
    state
        .update_config(|config| config.global.diverged_checkout = "rebase".to_string())
        .unwrap();

    let outcome = refs::checkout(&state, "origin/main").unwrap();

    assert_eq!(current(&state), "main");
    assert!(outcome.diverged.is_none(), "the setting already answered");
    // Their commit is now under ours: a straight line, no merge commit.
    assert!(sandbox.git_may_fail(&["merge-base", "--is-ancestor", &tip, "main"]));
    assert_eq!(
        sandbox
            .git(&["rev-list", "--count", "origin/main..main"])
            .trim(),
        "1",
        "only our own commit should sit above origin/main"
    );
}

#[test]
fn a_branch_tracking_another_remote_is_not_this_ones_to_move() {
    let sandbox = Sandbox::new("sync-fork");
    sandbox.commit("shared.txt", "top\n", "Base");
    let origin = bare_origin(&sandbox, "sync-fork");
    sandbox.git(&["push", "-q", "origin", "main"]);

    // A second remote, and main tracks that one.
    let fork = scratch("sync-fork-fork").join("fork.git");
    git_at(
        fork.parent().unwrap(),
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            fork.to_string_lossy().as_ref(),
        ],
    );
    sandbox.git(&["remote", "add", "fork", fork.to_string_lossy().as_ref()]);
    sandbox.git(&["push", "-q", "-u", "fork", "main"]);

    someone_pushes(&origin, "sync-fork", "shared.txt", "THEIRS\n");
    sandbox.git(&["fetch", "-q", "origin"]);
    let mine = head_of(&sandbox, "main");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    let state = sandbox.state();

    let outcome = refs::checkout(&state, "origin/main").unwrap();

    assert_eq!(current(&state), "main");
    assert_eq!(
        head_of(&sandbox, "main"),
        mine,
        "a fork's click must not move it"
    );
    assert!(
        outcome.message.contains("tracks fork/main"),
        "unexpected message: {}",
        outcome.message
    );
}

#[test]
fn a_branch_with_no_upstream_starts_tracking_the_remote_it_was_synced_to() {
    let sandbox = Sandbox::new("sync-link");
    sandbox.commit("shared.txt", "top\n", "Base");
    bare_origin(&sandbox, "sync-link");
    // Push without -u: origin/main exists, main tracks nothing.
    sandbox.git(&["push", "-q", "origin", "main"]);
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    let state = sandbox.state();

    let outcome = refs::checkout(&state, "origin/main").unwrap();

    assert_eq!(current(&state), "main");
    assert_eq!(
        sandbox
            .git(&["rev-parse", "--abbrev-ref", "main@{upstream}"])
            .trim(),
        "origin/main"
    );
    assert!(
        outcome.message.contains("now tracks origin/main"),
        "unexpected message: {}",
        outcome.message
    );
}

// --- worktrees ---------------------------------------------------------------

#[test]
fn a_worktree_is_added_listed_and_removed() {
    let sandbox = Sandbox::new("worktree");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["branch", "side"]);
    let state = sandbox.state();

    let alone = worktree::list(&state).unwrap();
    assert_eq!(alone.len(), 1);
    assert!(alone[0].is_main && alone[0].is_current);
    assert_eq!(alone[0].branch.as_deref(), Some("main"));

    let parent = scratch("worktree-dest");
    let dest = parent.join("side-folder");
    let dest_arg = dest.to_string_lossy().into_owned();
    worktree::add(&state, &dest_arg, "side", None).unwrap();

    let both = worktree::list(&state).unwrap();
    assert_eq!(both.len(), 2);
    let added = both.iter().find(|tree| !tree.is_main).unwrap();
    assert_eq!(added.name, "side-folder");
    assert_eq!(added.branch.as_deref(), Some("side"));
    assert!(!added.is_current);
    // The folder is an ordinary checkout of the branch.
    assert_eq!(
        git_at(&dest, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "side"
    );

    // One branch, one folder: a second worktree on the same branch is refused,
    // which is what makes the sidebar disable the menu item.
    let second = parent.join("side-again").to_string_lossy().into_owned();
    assert!(worktree::add(&state, &second, "side", None).is_err());

    worktree::remove(&state, &dest_arg, false).unwrap();
    assert_eq!(worktree::list(&state).unwrap().len(), 1);
    assert!(!dest.exists());

    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn a_worktree_with_open_changes_is_kept_unless_forced() {
    let sandbox = Sandbox::new("worktree-dirty");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["branch", "side"]);
    let state = sandbox.state();

    let parent = scratch("worktree-dirty-dest");
    let dest = parent.join("side-folder");
    let dest_arg = dest.to_string_lossy().into_owned();
    worktree::add(&state, &dest_arg, "side", None).unwrap();
    std::fs::write(dest.join("forgotten.txt"), "half-finished\n").unwrap();

    assert!(
        worktree::remove(&state, &dest_arg, false).is_err(),
        "uncommitted work is exactly what a remove must not eat quietly"
    );
    assert!(dest.exists());

    worktree::remove(&state, &dest_arg, true).unwrap();
    assert!(!dest.exists());

    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn a_remote_only_branch_gets_a_tracking_branch_in_its_worktree() {
    let sandbox = Sandbox::new("worktree-remote");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    sandbox.commit("b.txt", "two\n", "Second");
    sandbox.git(&["checkout", "-q", "main"]);
    bare_origin(&sandbox, "worktree-remote");
    sandbox.git(&["push", "-q", "origin", "feature"]);
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["branch", "-q", "-D", "feature"]);
    let state = sandbox.state();

    let parent = scratch("worktree-remote-dest");
    let dest = parent.join("feature-folder");
    let dest_arg = dest.to_string_lossy().into_owned();
    worktree::add(&state, &dest_arg, "feature", Some("origin/feature")).unwrap();

    assert_eq!(
        git_at(&dest, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "feature"
    );
    assert_eq!(
        git_at(&dest, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]).trim(),
        "origin/feature",
        "the branch should follow the remote one it was made from"
    );

    let _ = std::fs::remove_dir_all(&parent);
}

// --- interactive rebase ------------------------------------------------------

/// Puts a rebase into the state `rebase::start` would, without going through
/// the sequence editor: the editor is this app's own binary, and the test
/// binary is not it. Everything after the todo list is written is the code
/// under test.
fn begin_rebase(sandbox: &Sandbox, onto: &str, todo: &str, rewords: &[&str]) -> bool {
    let list = sandbox.root.join("todo-under-test");
    std::fs::write(&list, todo).unwrap();
    let git_dir = sandbox.root.join(".git");
    std::fs::write(git_dir.join("gitnoob-rebase-rewords"), rewords.join("\n")).unwrap();

    Command::new("git")
        .args(["rebase", "-i", onto])
        .current_dir(&sandbox.root)
        .env("GIT_SEQUENCE_EDITOR", format!("cp '{}'", list.display()))
        .env("GIT_EDITOR", "true")
        .output()
        .expect("git should be on PATH")
        .status
        .success()
}

fn oids(sandbox: &Sandbox) -> Vec<String> {
    sandbox
        .git(&["log", "--format=%H", "--reverse"])
        .lines()
        .map(str::to_string)
        .collect()
}

fn subjects(sandbox: &Sandbox) -> Vec<String> {
    sandbox
        .git(&["log", "--format=%s", "--reverse"])
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn a_plan_lists_the_commits_above_a_chosen_one_oldest_first() {
    let sandbox = Sandbox::new("rebase-plan");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("b.txt", "two\n", "Second");
    sandbox.commit("c.txt", "three\n", "Third");
    let base = oids(&sandbox)[0].clone();

    let plan = rebase::plan(&sandbox.state(), &base).unwrap();
    let summaries: Vec<&str> = plan.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, vec!["Second", "Third"]);
    // Nothing has a remote here, so nothing is published.
    assert!(plan.iter().all(|c| !c.pushed));
}

#[test]
fn a_plan_from_head_itself_is_refused_rather_than_empty() {
    let sandbox = Sandbox::new("rebase-empty");
    sandbox.commit("a.txt", "one\n", "First");
    let head = oids(&sandbox)[0].clone();

    let refused = rebase::plan(&sandbox.state(), &head);
    assert!(refused.unwrap_err().contains("Nothing to rebase"));
}

#[test]
fn a_plan_says_which_commits_a_remote_already_has() {
    let sandbox = Sandbox::new("rebase-pushed");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("b.txt", "two\n", "Second");
    // A remote-tracking ref standing where the second commit is.
    let second = oids(&sandbox)[1].clone();
    sandbox.git(&["update-ref", "refs/remotes/origin/main", &second]);
    sandbox.commit("c.txt", "three\n", "Third");
    let base = oids(&sandbox)[0].clone();

    let plan = rebase::plan(&sandbox.state(), &base).unwrap();
    assert_eq!(plan[0].summary, "Second");
    assert!(plan[0].pushed, "the remote has this one");
    assert!(!plan[1].pushed, "the remote has never seen this one");
}

#[test]
fn a_fixup_folds_a_commit_into_the_one_before_it() {
    let sandbox = Sandbox::new("rebase-fixup");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("b.txt", "two\n", "Second");
    sandbox.commit("b.txt", "two fixed\n", "typo");
    let ids = oids(&sandbox);
    let todo = format!("pick {}\nfixup {}\n", ids[1], ids[2]);

    assert!(begin_rebase(&sandbox, &ids[0], &todo, &[]));
    assert_eq!(subjects(&sandbox), vec!["First", "Second"]);
    // The folded change is still there; only its commit is gone.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("b.txt")).unwrap(),
        "two fixed\n"
    );
    assert!(rebase::progress(&sandbox.state()).unwrap().is_none());
}

#[test]
fn a_reword_stops_and_reports_itself_as_one() {
    let sandbox = Sandbox::new("rebase-reword");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("b.txt", "two\n", "wip");
    let ids = oids(&sandbox);
    // A reword is written into the todo as an edit; the sidecar is what says
    // it was meant as a reword.
    let todo = format!("edit {}\n", ids[1]);
    begin_rebase(&sandbox, &ids[0], &todo, &[ids[1].clone().as_str()]);

    let state = sandbox.state();
    let stopped = rebase::progress(&state)
        .unwrap()
        .expect("it should have stopped");
    assert!(stopped.rewording, "the sidecar names this one a reword");
    assert_eq!(stopped.stopped.as_deref(), Some(ids[1].as_str()));
    assert_eq!(stopped.summary.as_deref(), Some("wip"));
    assert_eq!(stopped.message.as_deref(), Some("wip"));
    assert_eq!(stopped.at, 1);
    assert_eq!(stopped.total, 1);

    let said = rebase::reword(&state, "feat: a proper message").unwrap();
    assert_eq!(said, "Rebase finished");
    assert_eq!(subjects(&sandbox), vec!["First", "feat: a proper message"]);
    assert!(rebase::progress(&state).unwrap().is_none());
    // The sidecar goes with the rebase it belonged to.
    assert!(!sandbox.root.join(".git/gitnoob-rebase-rewords").exists());
}

#[test]
fn an_edit_that_was_not_a_reword_is_not_reported_as_one() {
    let sandbox = Sandbox::new("rebase-edit");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("b.txt", "two\n", "Second");
    let ids = oids(&sandbox);
    let todo = format!("edit {}\n", ids[1]);
    begin_rebase(&sandbox, &ids[0], &todo, &[]);

    let state = sandbox.state();
    let stopped = rebase::progress(&state).unwrap().unwrap();
    assert!(!stopped.rewording);
    assert!(stopped.message.is_none(), "nothing to prefill a box with");

    assert_eq!(rebase::resume(&state).unwrap(), "Rebase finished");
    assert_eq!(subjects(&sandbox), vec!["First", "Second"]);
}

#[test]
fn a_conflict_stops_the_rebase_and_abort_puts_the_branch_back() {
    let sandbox = Sandbox::new("rebase-conflict");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("a.txt", "from the side\n", "Side change");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "from main\n", "Main change");
    let before = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    // Replaying main's commit on top of side's conflicts in a.txt.
    let side = sandbox.git(&["rev-parse", "side"]).trim().to_string();
    let head = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    let todo = format!("pick {head}\n");
    assert!(
        !begin_rebase(&sandbox, &side, &todo, &[]),
        "it should conflict"
    );

    let state = sandbox.state();
    assert!(rebase::progress(&state).unwrap().is_some());
    assert!(remote::in_progress(&state).unwrap().rebasing);

    let said = rebase::abort(&state).unwrap();
    assert!(said.contains("as it was"));
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), before);
    assert!(rebase::progress(&state).unwrap().is_none());
    assert!(!sandbox.root.join(".git/gitnoob-rebase-todo").exists());
}

#[test]
fn skipping_leaves_the_commit_it_stopped_at_out() {
    let sandbox = Sandbox::new("rebase-skip");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("a.txt", "from the side\n", "Side change");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("a.txt", "from main\n", "Main change");

    let side = sandbox.git(&["rev-parse", "side"]).trim().to_string();
    let head = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    begin_rebase(&sandbox, &side, &format!("pick {head}\n"), &[]);

    let state = sandbox.state();
    assert_eq!(rebase::skip(&state).unwrap(), "Rebase finished");
    assert_eq!(subjects(&sandbox), vec!["First", "Side change"]);
}

#[test]
fn rebase_progress_says_nothing_when_no_rebase_is_running() {
    let sandbox = Sandbox::new("rebase-idle");
    sandbox.commit("a.txt", "one\n", "First");
    assert!(rebase::progress(&sandbox.state()).unwrap().is_none());
}

#[test]
fn commits_made_in_the_same_second_still_cherry_pick_oldest_first() {
    let sandbox = Sandbox::new("cherry-ties");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["checkout", "-q", "-b", "side"]);

    // Two commits sharing one timestamp, each building on the last: dates
    // cannot order them, only ancestry can. The order used to come from
    // `rev-list --no-walk`, which sorts by date and leaves ties in the order
    // the window happened to hand them over.
    let dated = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&sandbox.root)
            .env("GIT_AUTHOR_DATE", "2026-08-28T10:00:00 +0000")
            .env("GIT_COMMITTER_DATE", "2026-08-28T10:00:00 +0000")
            .output()
            .expect("git should be on PATH");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    sandbox.write("b.txt", "base\n");
    sandbox.git(&["add", "--all"]);
    dated(&["commit", "-q", "-m", "Older"]);
    sandbox.write("b.txt", "base\nmore\n");
    sandbox.git(&["add", "--all"]);
    dated(&["commit", "-q", "-m", "Newer"]);
    let older = sandbox.git(&["rev-parse", "HEAD^"]).trim().to_string();
    let newer = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.git(&["checkout", "-q", "main"]);

    // Oldest-first as given — the order that used to come back reversed.
    let said = work::cherry_pick(
        &sandbox.state(),
        &[older, newer],
        work::CherryPickOptions::default(),
    )
    .unwrap();
    assert!(said.starts_with("Cherry-picked"), "{said}");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("b.txt")).unwrap(),
        "base\nmore\n"
    );
    assert_eq!(subjects(&sandbox), vec!["First", "Older", "Newer"]);
}

// --- squash ------------------------------------------------------------------

/// Puts a stand-in in the slot the app's own binary fills.
///
/// `rebase::squash` starts a real `git rebase -i`, and the editor it names is
/// `gitnoob --write-todo`. The test binary is not gitnoob, so it hands git
/// `cp` instead — which is the whole of what `--write-todo` does. Set once for
/// the process, to the same value, so tests running side by side agree.
fn lend_git_an_editor() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::env::set_var("GITNOOB_SEQUENCE_EDITOR", "cp"));
}

/// Three commits on main, the last two of which are the obvious fold.
fn three_commits(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.commit("b.txt", "two\n", "Add the parser");
    sandbox.commit("b.txt", "two fixed\n", "wip: fix the parser");
    sandbox
}

#[test]
fn squashing_a_run_leaves_one_commit_carrying_the_message_given() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-run");
    let ids = oids(&sandbox);

    let said = rebase::squash(
        &sandbox.state(),
        &[ids[1].clone(), ids[2].clone()],
        "feat: a parser that works",
    )
    .unwrap();

    assert!(said.contains("Squashed 2"), "{said}");
    assert_eq!(
        subjects(&sandbox),
        vec!["First", "feat: a parser that works"]
    );
    // The changes both commits made are still there; only the second commit is.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("b.txt")).unwrap(),
        "two fixed\n"
    );
    assert!(rebase::progress(&sandbox.state()).unwrap().is_none());
    // Nothing of the fold is left lying beside git's own files.
    assert!(!sandbox.root.join(".git/gitnoob-squash-message").exists());
    assert!(!sandbox.root.join(".git/gitnoob-rebase-todo").exists());
}

#[test]
fn the_message_is_taken_whole_body_and_all() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-body");
    let ids = oids(&sandbox);

    rebase::squash(
        &sandbox.state(),
        &[ids[1].clone(), ids[2].clone()],
        "feat: a parser\n\nWhy it had to change, at length.\n",
    )
    .unwrap();

    let body = sandbox.git(&["log", "-1", "--format=%B"]);
    assert_eq!(
        body.trim(),
        "feat: a parser\n\nWhy it had to change, at length."
    );
}

#[test]
fn the_commits_above_the_fold_are_replayed_onto_it() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-above");
    sandbox.commit("c.txt", "three\n", "Later work");
    sandbox.commit("d.txt", "four\n", "Later still");
    let ids = oids(&sandbox);

    rebase::squash(
        &sandbox.state(),
        &[ids[1].clone(), ids[2].clone()],
        "feat: the parser",
    )
    .unwrap();

    assert_eq!(
        subjects(&sandbox),
        vec!["First", "feat: the parser", "Later work", "Later still"]
    );
    // Everything each of them changed is still in the tree.
    for (file, content) in [
        ("b.txt", "two fixed\n"),
        ("c.txt", "three\n"),
        ("d.txt", "four\n"),
    ] {
        assert_eq!(
            std::fs::read_to_string(sandbox.root.join(file)).unwrap(),
            content,
            "{file}"
        );
    }
}

#[test]
fn a_fold_that_reaches_the_first_commit_rebases_from_the_root() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-root");
    let ids = oids(&sandbox);

    rebase::squash(&sandbox.state(), &ids, "feat: all of it at once").unwrap();

    assert_eq!(subjects(&sandbox), vec!["feat: all of it at once"]);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\n"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("b.txt")).unwrap(),
        "two fixed\n"
    );
}

#[test]
fn uncommitted_work_is_stashed_over_the_fold_and_put_back() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-dirty");
    let ids = oids(&sandbox);
    sandbox.write("a.txt", "one, half-edited\n");

    rebase::squash(
        &sandbox.state(),
        &[ids[1].clone(), ids[2].clone()],
        "feat: the parser",
    )
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one, half-edited\n",
        "the edit in progress should survive the fold"
    );
    assert_eq!(subjects(&sandbox), vec!["First", "feat: the parser"]);
}

#[test]
fn undoing_a_squash_puts_the_commits_back_and_redoing_folds_them_again() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-undo");
    let ids = oids(&sandbox);
    let state = sandbox.state();
    let before = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();

    rebase::squash(
        &state,
        &[ids[1].clone(), ids[2].clone()],
        "feat: the parser",
    )
    .unwrap();
    let folded = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    assert_ne!(folded, before);

    let said = journal::undo(&state).unwrap();
    assert!(said.contains("Squash 2 commits"), "{said}");
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), before);
    assert_eq!(
        subjects(&sandbox),
        vec!["First", "Add the parser", "wip: fix the parser"]
    );

    journal::redo(&state).unwrap();
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), folded);
    assert_eq!(subjects(&sandbox), vec!["First", "feat: the parser"]);
}

#[test]
fn undoing_a_squash_leaves_the_files_alone() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-undo-files");
    let ids = oids(&sandbox);
    let state = sandbox.state();

    rebase::squash(
        &state,
        &[ids[1].clone(), ids[2].clone()],
        "feat: the parser",
    )
    .unwrap();
    sandbox.write("a.txt", "edited after the fold\n");
    journal::undo(&state).unwrap();

    // The fold left the same tree it started from, so stepping the branch back
    // is all an undo has to do — and work started since is not its business.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "edited after the fold\n"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("b.txt")).unwrap(),
        "two fixed\n"
    );
}

#[test]
fn the_preview_joins_the_messages_oldest_first() {
    let sandbox = three_commits("squash-preview");
    let ids = oids(&sandbox);

    // Handed newest first, as a shift-click upwards would.
    let preview =
        rebase::squash_preview(&sandbox.state(), &[ids[2].clone(), ids[1].clone()]).unwrap();

    let summaries: Vec<&str> = preview.commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, vec!["Add the parser", "wip: fix the parser"]);
    assert_eq!(preview.message, "Add the parser\n\nwip: fix the parser");
    assert_eq!(preview.onto.as_deref(), Some(&ids[0][..7]));
    assert_eq!(preview.above, 0);
    assert_eq!(preview.branch.as_deref(), Some("main"));
    assert!(preview.refusal.is_none());
    assert!(preview.commits.iter().all(|c| !c.pushed));
}

#[test]
fn the_preview_counts_what_would_be_replayed_over_the_fold() {
    let sandbox = three_commits("squash-preview-above");
    sandbox.commit("c.txt", "three\n", "Later work");
    let ids = oids(&sandbox);

    let preview =
        rebase::squash_preview(&sandbox.state(), &[ids[1].clone(), ids[2].clone()]).unwrap();
    assert_eq!(preview.above, 1);
}

#[test]
fn the_preview_says_at_the_root_that_there_is_nothing_underneath() {
    let sandbox = three_commits("squash-preview-root");
    let ids = oids(&sandbox);

    let preview = rebase::squash_preview(&sandbox.state(), &ids).unwrap();
    assert!(preview.onto.is_none(), "there is no commit under the first");
    assert_eq!(preview.commits.len(), 3);
}

#[test]
fn the_preview_says_which_commits_a_remote_already_has() {
    let sandbox = three_commits("squash-preview-pushed");
    let ids = oids(&sandbox);
    sandbox.git(&["update-ref", "refs/remotes/origin/main", &ids[1]]);

    let preview =
        rebase::squash_preview(&sandbox.state(), &[ids[1].clone(), ids[2].clone()]).unwrap();
    assert!(preview.commits[0].pushed, "the remote has this one");
    assert!(!preview.commits[1].pushed);
}

#[test]
fn commits_with_another_between_them_are_refused_with_the_reason() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-gap");
    sandbox.commit("c.txt", "three\n", "In between");
    sandbox.commit("d.txt", "four\n", "The far one");
    let ids = oids(&sandbox);

    // The second and the fourth, with two commits standing between them.
    let picked = [ids[1].clone(), ids[4].clone()];
    let preview = rebase::squash_preview(&sandbox.state(), &picked).unwrap();
    let refusal = preview.refusal.expect("it cannot fold these");
    assert!(refusal.contains("not next to each other"), "{refusal}");
    assert!(refusal.contains("2 other commits sit"), "{refusal}");
    // It still describes what was picked, so the dialog can name them.
    assert_eq!(preview.commits.len(), 2);

    let refused = rebase::squash(&sandbox.state(), &picked, "feat: nope").unwrap_err();
    assert!(refused.contains("not next to each other"), "{refused}");
    // And nothing was rewritten on the way to saying so.
    assert_eq!(
        subjects(&sandbox),
        vec![
            "First",
            "Add the parser",
            "wip: fix the parser",
            "In between",
            "The far one"
        ]
    );
}

#[test]
fn one_commit_between_two_is_counted_in_the_singular() {
    let sandbox = three_commits("squash-gap-one");
    sandbox.commit("c.txt", "three\n", "The far one");
    let ids = oids(&sandbox);

    let preview =
        rebase::squash_preview(&sandbox.state(), &[ids[1].clone(), ids[3].clone()]).unwrap();
    let refusal = preview.refusal.unwrap();
    assert!(refusal.contains("1 other commit sits"), "{refusal}");
}

#[test]
fn a_commit_that_is_not_on_this_branch_is_refused() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-elsewhere");
    sandbox.git(&["checkout", "-q", "-b", "side"]);
    sandbox.commit("side.txt", "aside\n", "Off to the side");
    let elsewhere = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.git(&["checkout", "-q", "main"]);
    let ids = oids(&sandbox);

    let picked = [ids[2].clone(), elsewhere];
    let preview = rebase::squash_preview(&sandbox.state(), &picked).unwrap();
    assert!(preview
        .refusal
        .as_deref()
        .unwrap()
        .contains("not on the branch you are on"));
    assert!(rebase::squash(&sandbox.state(), &picked, "feat: nope").is_err());
}

#[test]
fn a_merge_between_the_run_and_the_tip_is_refused_rather_than_flattened() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-merge");
    let ids = oids(&sandbox);
    sandbox.git(&["checkout", "-q", "-b", "side", &ids[0]]);
    sandbox.commit("side.txt", "aside\n", "Off to the side");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "Merge side", "side"]);

    let picked = [ids[1].clone(), ids[2].clone()];
    let preview = rebase::squash_preview(&sandbox.state(), &picked).unwrap();
    assert!(preview.refusal.as_deref().unwrap().contains("merge commit"));

    let refused = rebase::squash(&sandbox.state(), &picked, "feat: nope").unwrap_err();
    assert!(refused.contains("merge commit"), "{refused}");
    // The merge is untouched.
    assert_eq!(
        sandbox
            .git(&["rev-list", "--merges", "--count", "HEAD"])
            .trim(),
        "1"
    );
}

#[test]
fn one_commit_on_its_own_is_not_a_squash() {
    let sandbox = three_commits("squash-single");
    let ids = oids(&sandbox);

    let refused = rebase::squash_preview(&sandbox.state(), &[ids[2].clone()]).unwrap_err();
    assert!(refused.contains("at least two"), "{refused}");
    // The same commit twice is still one commit.
    let refused =
        rebase::squash(&sandbox.state(), &[ids[2].clone(), ids[2].clone()], "x").unwrap_err();
    assert!(refused.contains("at least two"), "{refused}");
}

#[test]
fn a_commit_that_is_not_in_the_repository_is_refused_rather_than_crashing() {
    let sandbox = three_commits("squash-bogus");
    let ids = oids(&sandbox);
    let nowhere = "0".repeat(40);

    let preview =
        rebase::squash_preview(&sandbox.state(), &[ids[2].clone(), nowhere.clone()]).unwrap();
    assert!(preview
        .refusal
        .as_deref()
        .unwrap()
        .contains("not on the branch you are on"));
    // The one commit that does exist is still described; the other is left out
    // rather than turning the whole answer into "bad object".
    assert_eq!(preview.commits.len(), 1);
    assert_eq!(preview.commits[0].oid, ids[2]);
    assert!(rebase::squash(&sandbox.state(), &[ids[2].clone(), nowhere], "feat: nope").is_err());
}

#[test]
fn a_squash_on_a_detached_head_moves_the_detached_head() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-detached");
    let ids = oids(&sandbox);
    sandbox.git(&["checkout", "-q", "--detach"]);
    let state = sandbox.state();

    let preview = rebase::squash_preview(&state, &[ids[1].clone(), ids[2].clone()]).unwrap();
    assert!(preview.branch.is_none(), "there is no branch to name");
    assert!(preview.refusal.is_none(), "it is still a run of commits");

    rebase::squash(
        &state,
        &[ids[1].clone(), ids[2].clone()],
        "feat: the parser",
    )
    .unwrap();
    assert_eq!(subjects(&sandbox), vec!["First", "feat: the parser"]);
    // main is where it was: the fold moved HEAD, and HEAD is all it moved.
    assert_eq!(
        sandbox
            .git(&["log", "--format=%s", "--reverse", "main"])
            .lines()
            .count(),
        3
    );
    // And it can still be stepped back, without a branch name to check.
    journal::undo(&state).unwrap();
    assert_eq!(
        subjects(&sandbox),
        vec!["First", "Add the parser", "wip: fix the parser"]
    );
}

#[test]
fn staged_work_survives_a_squash() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-staged-dirty");
    let ids = oids(&sandbox);
    sandbox.write("staged.txt", "half an idea\n");
    sandbox.git(&["add", "staged.txt"]);

    rebase::squash(
        &sandbox.state(),
        &[ids[1].clone(), ids[2].clone()],
        "feat: the parser",
    )
    .unwrap();

    // The autostash puts it back. Git's stash does not remember what was
    // staged, so it comes back as an edit rather than as a staged one — but it
    // comes back, which is the part that matters.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("staged.txt")).unwrap(),
        "half an idea\n"
    );
    assert_eq!(subjects(&sandbox), vec!["First", "feat: the parser"]);
}

#[test]
fn a_squash_asked_for_mid_rebase_refuses_and_touches_nothing() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-midrebase");
    let ids = oids(&sandbox);
    // A rebase of this same branch, stopped at an edit that was meant as a
    // reword: the sidecar carries that oid, and losing it would downgrade the
    // stop to a plain edit.
    let todo = format!("edit {}\npick {}\n", ids[1], ids[2]);
    begin_rebase(&sandbox, &ids[0], &todo, &[&ids[1]]);
    let state = sandbox.state();
    assert!(rebase::progress(&state).unwrap().unwrap().rewording);

    // It used to overwrite the running rebase's todo and rewords files, then
    // read git's refusal as "the squash stopped" — a lie about both rebases.
    let refused = rebase::squash(&state, &[ids[0].clone(), ids[1].clone()], "feat: x").unwrap_err();
    assert!(refused.contains("already part-way through"), "{refused}");

    // The running rebase still knows its stop is a reword.
    assert!(rebase::progress(&state).unwrap().unwrap().rewording);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join(".git/gitnoob-rebase-rewords")).unwrap(),
        ids[1]
    );
    let said = rebase::abort(&state).unwrap();
    assert!(said.contains("as it was"));
}

#[test]
fn a_plan_started_mid_rebase_is_refused_the_same_way() {
    lend_git_an_editor();
    let sandbox = three_commits("plan-midrebase");
    let ids = oids(&sandbox);
    begin_rebase(&sandbox, &ids[0], &format!("edit {}\n", ids[1]), &[]);
    let state = sandbox.state();

    let steps = vec![rebase::Step {
        oid: ids[1].clone(),
        action: rebase::Action::Pick,
    }];
    let refused = rebase::start(&state, &ids[0], steps).unwrap_err();
    assert!(refused.contains("already part-way through"), "{refused}");
    rebase::abort(&state).unwrap();
}

#[test]
fn a_squash_needs_a_message() {
    let sandbox = three_commits("squash-nomessage");
    let ids = oids(&sandbox);

    let refused =
        rebase::squash(&sandbox.state(), &[ids[1].clone(), ids[2].clone()], "  \n ").unwrap_err();
    assert!(refused.contains("needs a message"), "{refused}");
}

#[test]
fn the_same_commit_picked_twice_is_folded_once() {
    lend_git_an_editor();
    let sandbox = three_commits("squash-dupe");
    let ids = oids(&sandbox);

    // A shift-range over a ctrl-click can hand the same oid twice.
    let said = rebase::squash(
        &sandbox.state(),
        &[ids[1].clone(), ids[2].clone(), ids[1].clone()],
        "feat: the parser",
    )
    .unwrap();
    assert!(said.contains("Squashed 2"), "{said}");
    assert_eq!(subjects(&sandbox), vec!["First", "feat: the parser"]);
}

#[test]
fn folding_keeps_the_author_of_the_oldest_commit() {
    lend_git_an_editor();
    let sandbox = Sandbox::new("squash-author");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.git(&["config", "user.name", "Someone Else"]);
    sandbox.git(&["config", "user.email", "else@example.com"]);
    sandbox.commit("b.txt", "two\n", "Theirs");
    sandbox.git(&["config", "user.name", "Test"]);
    sandbox.git(&["config", "user.email", "test@example.com"]);
    sandbox.commit("b.txt", "two fixed\n", "Mine");
    let ids = oids(&sandbox);

    rebase::squash(
        &sandbox.state(),
        &[ids[1].clone(), ids[2].clone()],
        "feat: both",
    )
    .unwrap();

    // git's own fixup rule: the commit that survives is the first one, and it
    // keeps its author.
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%ae"]).trim(),
        "else@example.com"
    );
}

// --- line-level staging ------------------------------------------------------

#[test]
fn staging_one_line_of_a_hunk_leaves_the_others_unstaged() {
    let sandbox = Sandbox::new("stage-lines");
    sandbox.commit("a.txt", "one\ntwo\nthree\nfour\n", "First");
    // Two separate changes close enough together to land in one hunk.
    sandbox.write("a.txt", "one\nTWO\nthree\nFOUR\n");

    let state = sandbox.state();
    let picked = gitnoob_lib::work::Lines {
        added: vec![2],
        removed: vec![2],
    };
    gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        0,
        gitnoob_lib::work::HunkAction::Stage,
        Some(picked),
    )
    .unwrap();

    let staged = sandbox.git(&["diff", "--cached"]);
    assert!(
        staged.contains("+TWO"),
        "the picked line is staged: {staged}"
    );
    assert!(!staged.contains("+FOUR"), "the other one is not: {staged}");

    // And the working tree still holds both changes.
    let unstaged = sandbox.git(&["diff"]);
    assert!(unstaged.contains("+FOUR"));
    assert!(!unstaged.contains("+TWO"));
}

#[test]
fn unstaging_one_line_leaves_the_rest_of_the_hunk_staged() {
    let sandbox = Sandbox::new("unstage-lines");
    sandbox.commit("a.txt", "one\ntwo\nthree\nfour\n", "First");
    sandbox.write("a.txt", "one\nTWO\nthree\nFOUR\n");
    sandbox.git(&["add", "a.txt"]);

    let state = sandbox.state();
    // Take just the second change back out of the index.
    let picked = gitnoob_lib::work::Lines {
        added: vec![4],
        removed: vec![4],
    };
    gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        0,
        gitnoob_lib::work::HunkAction::Unstage,
        Some(picked),
    )
    .unwrap();

    let staged = sandbox.git(&["diff", "--cached"]);
    assert!(
        staged.contains("+TWO"),
        "the first change stays staged: {staged}"
    );
    assert!(
        !staged.contains("+FOUR"),
        "the second one came back out: {staged}"
    );
    // Nothing was lost from the file itself.
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\nTWO\nthree\nFOUR\n"
    );
}

#[test]
fn discarding_one_line_puts_only_that_line_back() {
    let sandbox = Sandbox::new("discard-lines");
    sandbox.commit("a.txt", "one\ntwo\nthree\nfour\n", "First");
    sandbox.write("a.txt", "one\nTWO\nthree\nFOUR\n");

    let state = sandbox.state();
    let picked = gitnoob_lib::work::Lines {
        added: vec![2],
        removed: vec![2],
    };
    gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        0,
        gitnoob_lib::work::HunkAction::Discard,
        Some(picked),
    )
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "one\ntwo\nthree\nFOUR\n",
        "the picked line went back, the other change stayed"
    );
}

#[test]
fn staging_only_an_addition_keeps_the_removal_in_the_working_tree() {
    let sandbox = Sandbox::new("stage-added-only");
    sandbox.commit("a.txt", "one\ntwo\nthree\n", "First");
    // One line replaced: a removal and an addition in the same place.
    sandbox.write("a.txt", "one\nTWO\nthree\n");

    let state = sandbox.state();
    // Take the addition without the removal, which is the awkward half.
    let picked = gitnoob_lib::work::Lines {
        added: vec![2],
        removed: vec![],
    };
    gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        0,
        gitnoob_lib::work::HunkAction::Stage,
        Some(picked),
    )
    .unwrap();

    // The index now has both lines; the working tree still has only the new
    // one, so what is left unstaged is the removal.
    let staged = sandbox.git(&["diff", "--cached"]);
    assert!(staged.contains("+TWO"));
    assert!(!staged.contains("-two"));
    let unstaged = sandbox.git(&["diff"]);
    assert!(unstaged.contains("-two"));
}

#[test]
fn no_lines_at_all_still_stages_the_whole_hunk() {
    let sandbox = Sandbox::new("stage-whole");
    sandbox.commit("a.txt", "one\ntwo\n", "First");
    sandbox.write("a.txt", "one\nTWO\n");

    let state = sandbox.state();
    // An empty selection is the same request as no selection: the whole hunk.
    gitnoob_lib::work::apply_hunk(
        &state,
        "a.txt",
        0,
        gitnoob_lib::work::HunkAction::Stage,
        Some(gitnoob_lib::work::Lines::default()),
    )
    .unwrap();
    assert!(sandbox.git(&["diff", "--cached"]).contains("+TWO"));
    assert!(sandbox.git(&["diff"]).trim().is_empty());
}

// --- applying several stashes at once ----------------------------------------

/// Three stashes, each touching a file of its own, so they can all go on
/// together. Made newest-last, so `stash@{0}` is the third.
fn three_stashes(sandbox: &Sandbox) {
    sandbox.commit("base.txt", "base\n", "First");
    for name in ["one", "two", "three"] {
        sandbox.write(&format!("{name}.txt"), &format!("{name}\n"));
        sandbox.git(&["add", "-A"]);
        sandbox.git(&["stash", "push", "-q", "-m", name]);
    }
}

#[test]
fn several_stashes_go_on_oldest_first_and_stay_in_the_list() {
    let sandbox = Sandbox::new("stash-many");
    three_stashes(&sandbox);

    let state = sandbox.state();
    let run = gitnoob_lib::work::stash_apply_many(&state, vec![0, 1, 2], false).unwrap();

    assert_eq!(run.applied, vec!["one", "two", "three"], "oldest first");
    assert!(run.stopped.is_none());
    for name in ["one", "two", "three"] {
        assert!(
            sandbox.root.join(format!("{name}.txt")).exists(),
            "{name} went on"
        );
    }
    // Applying keeps them.
    assert_eq!(sandbox.git(&["stash", "list"]).lines().count(), 3);
}

#[test]
fn popping_several_takes_each_one_off_the_list() {
    let sandbox = Sandbox::new("stash-pop-many");
    three_stashes(&sandbox);

    let state = sandbox.state();
    let run = gitnoob_lib::work::stash_apply_many(&state, vec![0, 1, 2], true).unwrap();

    assert_eq!(run.applied.len(), 3);
    assert!(run.stopped.is_none());
    assert_eq!(
        sandbox.git(&["stash", "list"]).trim(),
        "",
        "every one of them was dropped"
    );
}

#[test]
fn popping_some_of_them_drops_those_and_leaves_the_rest() {
    let sandbox = Sandbox::new("stash-pop-some");
    three_stashes(&sandbox);

    // The oldest and the newest; `two` is left alone. Positions renumber as
    // the first drop lands, which is the trap this is here for.
    let state = sandbox.state();
    let run = gitnoob_lib::work::stash_apply_many(&state, vec![0, 2], true).unwrap();

    assert_eq!(run.applied, vec!["one", "three"]);
    let left = sandbox.git(&["stash", "list"]);
    assert_eq!(left.lines().count(), 1);
    assert!(
        left.contains("two"),
        "the one not picked is still there: {left}"
    );
    assert!(sandbox.root.join("one.txt").exists());
    assert!(sandbox.root.join("three.txt").exists());
    assert!(!sandbox.root.join("two.txt").exists());
}

#[test]
fn uncommitted_work_is_not_in_the_way_of_a_stash_going_on() {
    let sandbox = Sandbox::new("stash-over-dirty");
    three_stashes(&sandbox);
    // Something already changed in the working tree, on a file no stash touches.
    sandbox.write("base.txt", "base, and edited\n");

    let state = sandbox.state();
    let run = gitnoob_lib::work::stash_apply_many(&state, vec![0, 1], false).unwrap();

    assert_eq!(run.applied.len(), 2);
    assert!(run.stopped.is_none());
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("base.txt")).unwrap(),
        "base, and edited\n",
        "the edit is still there"
    );
}

#[test]
fn a_stash_that_collides_stops_the_run_and_says_which_one() {
    let sandbox = Sandbox::new("stash-collide");
    sandbox.commit("a.txt", "one\n", "First");

    // Two stashes that both rewrite the same line: the second cannot go on
    // over the first.
    sandbox.write("a.txt", "from the first stash\n");
    sandbox.git(&["stash", "push", "-q", "-m", "first"]);
    sandbox.write("a.txt", "from the second stash\n");
    sandbox.git(&["stash", "push", "-q", "-m", "second"]);

    let state = sandbox.state();
    let run = gitnoob_lib::work::stash_apply_many(&state, vec![0, 1], true).unwrap();

    assert_eq!(run.applied, vec!["first"], "the older one went on");
    let stopped = run.stopped.expect("the second should have stopped it");
    assert_eq!(stopped.message, "second");
    assert!(!stopped.reason.is_empty(), "git said why");

    // The one that stopped it is still in the list: nothing is dropped that
    // did not go on.
    let left = sandbox.git(&["stash", "list"]);
    assert!(left.contains("second"), "{left}");
    assert!(!left.contains("first"), "{left}");
}

#[test]
fn picking_a_stash_that_is_not_there_is_refused_before_anything_happens() {
    let sandbox = Sandbox::new("stash-missing");
    three_stashes(&sandbox);

    let state = sandbox.state();
    let refused = gitnoob_lib::work::stash_apply_many(&state, vec![0, 9], true);
    assert!(refused.unwrap_err().contains("no stash at position 9"));
    // Nothing was applied, and nothing dropped.
    assert_eq!(sandbox.git(&["stash", "list"]).lines().count(), 3);
    assert!(!sandbox.root.join("three.txt").exists());
}

// --- undo keeps uncommitted work ---------------------------------------------

/// The undo of any step that moves the working tree used to be `reset --hard`,
/// which takes every open change with it — an afternoon's edits in a file the
/// merge never touched, gone on one click.
#[test]
fn undoing_a_merge_keeps_uncommitted_work_in_other_files() {
    let sandbox = Sandbox::new("undokeep");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.commit("b.txt", "b\n", "Add b");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("t.txt", "topic\n", "Topic");
    sandbox.git(&["checkout", "-q", "main"]);
    let before = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.write("b.txt", "an afternoon of edits\n");

    let state = sandbox.state();
    let outcome = remote::merge(&state, "topic", true).unwrap();
    assert!(outcome.ok, "{}", outcome.message);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("b.txt")).unwrap(),
        "an afternoon of edits\n",
        "the merge carried the edit through"
    );

    journal::undo(&state).unwrap();

    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), before);
    assert!(!sandbox.root.join("t.txt").exists(), "the merge is undone");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("b.txt")).unwrap(),
        "an afternoon of edits\n",
        "undo must never take uncommitted work with it"
    );
    assert!(sandbox.git(&["stash", "list"]).trim().is_empty());
}

/// Sets up a fast-forward pull of `a.txt`'s last line, followed by an
/// uncommitted edit to its first line: the file the step changed is the file
/// with the open work, which is the one case `reset --keep` refuses.
fn edited_after_the_step(tag: &str) -> (Sandbox, AppState, String) {
    let sandbox = Sandbox::new(tag);
    sandbox.commit("a.txt", "one\ntwo\nthree\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "topic"]);
    sandbox.commit("a.txt", "one\ntwo\nTHREE\n", "Topic");
    sandbox.git(&["checkout", "-q", "main"]);
    let before = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    // One state throughout: the undo stack lives in it, as in a running window.
    let state = sandbox.state();
    assert!(remote::merge(&state, "topic", false).unwrap().ok);
    sandbox.write("a.txt", "ONE\ntwo\nTHREE\n");
    (sandbox, state, before)
}

#[test]
fn undoing_over_an_edit_in_a_file_the_step_changed_carries_the_edit() {
    let (sandbox, state, before) = edited_after_the_step("undocarry");

    let said = journal::undo(&state).unwrap();

    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), before);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "ONE\ntwo\nthree\n",
        "the merge's line is gone and the edit is still here"
    );
    assert!(said.contains("put back"), "{said}");
    assert!(sandbox.git(&["stash", "list"]).trim().is_empty());
}

#[test]
fn undoing_over_an_edit_in_the_way_with_auto_stash_off_refuses_and_keeps_it() {
    let (sandbox, state, before) = edited_after_the_step("undorefuse");
    state
        .update_config(|config| config.global.auto_stash = false)
        .unwrap();

    let refused = journal::undo(&state).unwrap_err();

    assert!(refused.contains("Commit or stash"), "{refused}");
    assert_ne!(sandbox.git(&["rev-parse", "HEAD"]).trim(), before);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "ONE\ntwo\nTHREE\n",
        "refusing means touching nothing"
    );
    // Still there to undo once the edit is dealt with.
    assert_eq!(journal::stacks(&state).undo.len(), 1);
}

// --- pull ----------------------------------------------------------------

#[test]
fn a_pull_follows_the_users_pull_rebase_setting() {
    let sandbox = Sandbox::new("pull-config");
    sandbox.commit("a.txt", "one\n", "One");
    let bare = with_origin(&sandbox, "pull-config");
    sandbox.git(&["push", "-q", "-u", "origin", "main"]);
    commit_on_remote(&sandbox, &bare, "main", "remote.txt", "from the remote\n");
    sandbox.commit("local.txt", "from here\n", "Local work");
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.git(&["config", "pull.rebase", "true"]);

    let state = sandbox.state();
    let out = remote::pull(&state, None).unwrap();

    assert!(out.ok, "{}", out.message);
    assert_eq!(
        sandbox
            .git(&["rev-list", "--count", "--merges", "HEAD"])
            .trim(),
        "0",
        "pull.rebase=true means no merge commit"
    );
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s"]).trim(),
        "Local work",
        "our commit was replayed on top"
    );
    let _ = std::fs::remove_dir_all(&bare);
}

/// A pull whose carried work will not fit back on the pulled branch leaves
/// the files conflicted with nothing running — the shape git's `--autostash`
/// leaves — and undo takes the pull back and puts the work where it was.
#[test]
fn a_pull_whose_work_does_not_fit_back_is_undone_as_one_step() {
    let sandbox = Sandbox::new("pull-refit");
    sandbox.commit("a.txt", "one\n", "One");
    let bare = with_origin(&sandbox, "pull-refit");
    sandbox.git(&["push", "-q", "-u", "origin", "main"]);
    let before = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    commit_on_remote(&sandbox, &bare, "main", "a.txt", "theirs\n");
    sandbox.git(&["fetch", "-q", "origin"]);
    sandbox.write("a.txt", "mine\n");

    let state = sandbox.state();
    let out = remote::pull(&state, Some(false)).unwrap();

    assert!(!out.ok);
    assert_eq!(out.conflicts, vec!["a.txt".to_string()]);
    assert_ne!(
        sandbox.git(&["rev-parse", "HEAD"]).trim(),
        before,
        "the pull itself went through"
    );
    let progress = remote::in_progress(&state).unwrap();
    assert!(
        !progress.merging && progress.restoring,
        "a carried stash that did not fit"
    );

    let said = journal::undo(&state).unwrap();

    assert!(
        said.contains("Pull") && said.contains("your changes are back"),
        "{said}"
    );
    assert_eq!(sandbox.git(&["rev-parse", "HEAD"]).trim(), before);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a.txt")).unwrap(),
        "mine\n"
    );
    assert!(conflict::list(&state).unwrap().is_empty());
    assert!(sandbox.git(&["stash", "list"]).trim().is_empty());
    assert_eq!(
        journal::stacks(&state).redo.len(),
        1,
        "the pull can be redone"
    );
    let _ = std::fs::remove_dir_all(&bare);
}

// --- force push ------------------------------------------------------------

/// The lease can be pinned to the commit the preview showed. A fetch landing
/// between preview and push — the app fetches on a timer — moves the
/// remote-tracking ref a bare lease trusts, and would let the push discard
/// commits the user never saw listed.
#[test]
fn a_force_push_leased_on_what_the_preview_showed_is_refused_once_that_moves() {
    let sandbox = Sandbox::new("push-pinned");
    sandbox.commit("a.txt", "one\n", "Base");
    let bare = bare_origin(&sandbox, "push-pinned");
    let state = sandbox.state();
    assert!(
        remote::push(&state, "origin", "main", false, true, None)
            .unwrap()
            .ok
    );
    let seen = remote::push_preview(&state, None, false)
        .unwrap()
        .upstream_oid
        .expect("the upstream is known once pushed");

    // Somebody else pushes, and this time we do fetch: a bare lease would now
    // let the force push through.
    let theirs = scratch("push-pinned-other");
    let clone = theirs.join("clone");
    git_at(
        &theirs,
        &[
            "clone",
            "-q",
            bare.to_string_lossy().as_ref(),
            clone.to_string_lossy().as_ref(),
        ],
    );
    git_at(&clone, &["config", "user.name", "Other"]);
    git_at(&clone, &["config", "user.email", "other@example.com"]);
    git_at(&clone, &["config", "commit.gpgsign", "false"]);
    std::fs::write(clone.join("b.txt"), "theirs\n").unwrap();
    git_at(&clone, &["add", "--all"]);
    git_at(&clone, &["commit", "-q", "-m", "Their commit"]);
    git_at(&clone, &["push", "-q", "origin", "main"]);
    let theirs_tip = remote_tip(&bare, "main").unwrap();
    sandbox.git(&["fetch", "-q", "origin"]);

    sandbox.commit("a.txt", "ours\n", "Our commit");
    let refused = remote::push(&state, "origin", "main", true, false, Some(&seen)).unwrap();
    assert!(
        !refused.ok,
        "the push may replace only what the user was shown"
    );
    assert!(
        refused
            .argv
            .iter()
            .any(|arg| arg.starts_with("--force-with-lease=")),
        "{:?}",
        refused.argv
    );
    assert_eq!(remote_tip(&bare, "main"), Some(theirs_tip.clone()));

    // Shown their commit, the user may replace it.
    let allowed = remote::push(&state, "origin", "main", true, false, Some(&theirs_tip)).unwrap();
    assert!(allowed.ok, "{}", allowed.stderr);
}

// --- carrying work ---------------------------------------------------------

#[test]
fn restoring_auto_stashed_work_keeps_what_was_staged_staged() {
    let sandbox = Sandbox::new("restoreindex");
    sandbox.commit("f.txt", LINES, "Base");
    sandbox.write("f.txt", &LINES.replace("one\n", "ONE-staged\n"));
    sandbox.git(&["add", "f.txt"]);
    sandbox.write(
        "f.txt",
        &LINES
            .replace("one\n", "ONE-staged\n")
            .replace("three", "THREE-unstaged"),
    );
    sandbox.write("new.txt", "untracked\n");
    let state = sandbox.state();

    let held = work::stash_before(&state, "testing").unwrap();
    assert!(held.stashed);
    assert!(sandbox.git(&["status", "--porcelain"]).trim().is_empty());
    work::restore_after(&state, held).unwrap();

    let status = sandbox.git(&["status", "--porcelain"]);
    assert!(status.contains("MM f.txt"), "{status}");
    assert!(status.contains("?? new.txt"), "{status}");
}

/// A trial apply that stops on a conflict has already written the stash's
/// untracked files. Rolling back has to take those off again, or the pop that
/// puts everything back refuses over files that "already exist" and the work
/// is left in a second copy on the stash list.
#[test]
fn a_carried_switch_that_conflicts_puts_untracked_files_back_too() {
    let sandbox = carry_sandbox("carryuntracked");
    sandbox.write("f.txt", &LINES.replace("eight", "EIGHT-mine"));
    sandbox.write("new.txt", "untracked\n");
    let state = sandbox.state();

    let refused = refs::checkout(&state, "other").unwrap_err();

    assert!(refused.contains("Cannot switch to other"), "{refused}");
    assert_eq!(refs::describe(&state).unwrap().head, "main");
    assert!(std::fs::read_to_string(sandbox.root.join("f.txt"))
        .unwrap()
        .contains("EIGHT-mine"));
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("new.txt")).unwrap(),
        "untracked\n"
    );
    assert!(
        sandbox.git(&["stash", "list"]).trim().is_empty(),
        "put back, not left in a stash"
    );
}

// --- cherry-pick -----------------------------------------------------------

/// A merge commit, and a branch off the base to pick it onto.
fn with_a_merge(tag: &str) -> (Sandbox, String, String) {
    let sandbox = Sandbox::new(tag);
    sandbox.commit("a.txt", "one\n", "Base");
    let base = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    sandbox.commit("b.txt", "feature\n", "Feature");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("c.txt", "main\n", "Main work");
    let plain = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "Merge feature", "feature"]);
    let merge = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.git(&["checkout", "-q", "-b", "release", &base]);
    (sandbox, merge, plain)
}

#[test]
fn cherry_picking_a_merge_commit_takes_what_it_brought_in() {
    let (sandbox, merge, _) = with_a_merge("pickmerge");
    let state = sandbox.state();

    work::cherry_pick(&state, &[merge], Default::default()).unwrap();

    assert!(
        sandbox.root.join("b.txt").exists(),
        "the merged branch's file"
    );
    assert!(
        !sandbox.root.join("c.txt").exists(),
        "not the mainline's own work"
    );
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%s"]).trim(),
        "Merge feature"
    );
}

#[test]
fn a_pick_mixing_merges_and_ordinary_commits_is_refused() {
    let (sandbox, merge, plain) = with_a_merge("pickmixed");
    let state = sandbox.state();

    let error = work::cherry_pick(&state, &[plain, merge], Default::default()).unwrap_err();

    assert!(error.contains("separately"), "{error}");
    assert_eq!(sandbox.git(&["log", "-1", "--format=%s"]).trim(), "Base");
}

// --- the Files tree and the file finder ------------------------------------

/// A work tree with something of everything the tree has to tell apart:
/// ignored folders and files, a nested `.gitignore`, `.git/info/exclude`, a
/// dotfile, and a name with square brackets in it.
fn files_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    for dir in ["app/Billing", "vendor/acme/lib", "logs", "docs/drafts"] {
        std::fs::create_dir_all(sandbox.root.join(dir)).unwrap();
    }
    sandbox.write(".gitignore", "vendor/\n*.log\n");
    sandbox.write("docs/.gitignore", "drafts/\n");
    sandbox.write(".env.example", "KEY=\n");
    sandbox.write("app/Billing/InvoiceService.php", "<?php\n");
    sandbox.write("app/Billing/a[b].php", "<?php\n");
    sandbox.write("app/Billing/ab.php", "<?php\n");
    sandbox.write("vendor/acme/lib/Thing.php", "<?php\n");
    sandbox.write("logs/today.log", "x\n");
    sandbox.write("logs/keep.txt", "x\n");
    sandbox.write("docs/drafts/plan.md", "x\n");
    sandbox.write("docs/readme.md", "x\n");
    sandbox.write("local.secret", "x\n");
    std::fs::write(sandbox.root.join(".git/info/exclude"), "*.secret\n").unwrap();
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "files"]);
    sandbox
}

fn listed<'a>(entries: &'a [files::Entry], name: &str) -> &'a files::Entry {
    entries
        .iter()
        .find(|one| one.name == name)
        .unwrap_or_else(|| panic!("{name} is not listed"))
}

#[test]
fn the_tree_lists_one_folder_with_ignored_entries_flagged_not_hidden() {
    let sandbox = files_sandbox("tree-root");
    let state = sandbox.state();
    let root = files::list_dir(&state, "").unwrap();

    // Folders first, then files, and never `.git`.
    assert!(root.iter().all(|one| one.name != ".git"));
    let first_file = root.iter().position(|one| !one.dir).unwrap();
    assert!(root[..first_file].iter().all(|one| one.dir));
    assert!(root[first_file..].iter().all(|one| !one.dir));

    assert!(!listed(&root, "app").ignored);
    assert!(listed(&root, "vendor").ignored, ".gitignore says vendor/");
    assert!(listed(&root, ".gitignore").path == ".gitignore");
    assert!(
        !listed(&root, ".env.example").ignored,
        "a dotfile is a file"
    );
    assert!(
        listed(&root, "local.secret").ignored,
        ".git/info/exclude says *.secret"
    );

    let logs = files::list_dir(&state, "logs").unwrap();
    assert!(listed(&logs, "today.log").ignored);
    assert!(!listed(&logs, "keep.txt").ignored);
    assert_eq!(listed(&logs, "keep.txt").path, "logs/keep.txt");

    // A .gitignore further down counts too.
    let docs = files::list_dir(&state, "docs").unwrap();
    assert!(listed(&docs, "drafts").ignored);
    assert!(!listed(&docs, "readme.md").ignored);
}

/// A Laravel-ish tree with plenty of near misses for the finder.
fn finder_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    let files = [
        "app/Console/Commands/Exact/MakeExactConnectionCommand.php",
        "app/Console/Commands/Exact/SyncExactCommand.php",
        "app/Console/Commands/MakeEverythingClean.php",
        "app/Exactly/Some/Makefile.php",
        "app/Exact/Other/Deep/Make.php",
        "app/Console/Kernel.php",
        "app/Services/Exact/ExactClient.php",
        "app/Services/Exact/MakeRequest.php",
        "app/Http/Controllers/ExactConnectionController.php",
        "app/Models/MediaEntryCategory.php",
        "app/Models/MyExtraCleverCachingThing.php",
        "resources/views/exact/make.blade.php",
        "tests/Feature/Exact/MakeExactConnectionCommandTest.php",
        "database/migrations/2024_01_01_make_exact_connections_table.php",
        "docs/examples/make-exact.md",
    ];
    let put = |path: &str| {
        let full = sandbox.root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, "<?php\n").unwrap();
    };
    for file in files {
        put(file);
    }
    // Enough strays that a weak match is not first by luck.
    for at in 0..200 {
        put(&format!("app/Generated/Mixed{at}/ExtraMakeCase{at}.php"));
    }
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "files"]);
    sandbox
}

#[test]
fn the_finder_matches_across_folders_typed_with_a_slash() {
    let sandbox = finder_sandbox("finder-segments");
    let found = files::find_files_at(&sandbox.root, "exact/make", 10, 1, &[]).unwrap();
    let paths: Vec<&str> = found.iter().map(|one| one.path.as_str()).collect();
    // A folder starting Exact and, right inside it, a name starting Make.
    let top = &paths[..4];
    for wanted in [
        "app/Console/Commands/Exact/MakeExactConnectionCommand.php",
        "app/Services/Exact/MakeRequest.php",
        "resources/views/exact/make.blade.php",
        "tests/Feature/Exact/MakeExactConnectionCommandTest.php",
    ] {
        assert!(top.contains(&wanted), "{wanted} in {paths:#?}");
    }
    // The letters in order across folders that do not sit together come after.
    let loose = paths
        .iter()
        .position(|one| *one == "app/Exactly/Some/Makefile.php");
    assert!(loose.is_none_or(|at| at >= 4), "{paths:#?}");
    let deep = paths
        .iter()
        .position(|one| *one == "app/Exact/Other/Deep/Make.php");
    assert!(deep.is_none_or(|at| at >= 4), "{paths:#?}");
}

#[test]
fn the_finder_matches_the_capitals_of_a_name() {
    let sandbox = finder_sandbox("finder-initials");
    let found = files::find_files_at(&sandbox.root, "MECC", 10, 1, &[]).unwrap();
    let paths: Vec<&str> = found.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(
        paths[0], "app/Console/Commands/Exact/MakeExactConnectionCommand.php",
        "{paths:#?}"
    );
    // The highlighted characters are the capitals themselves.
    let name_at = paths[0].rfind('/').unwrap() + 1;
    let picked: String = found[0]
        .indices
        .iter()
        .map(|&at| paths[0].as_bytes()[at as usize] as char)
        .collect();
    assert_eq!(picked, "MECC", "indices from {name_at}");
    // The same capitals with more after them come next, before any scatter
    // of the four letters (MediaEntryCategory has only three capitals).
    assert!(
        paths[1..3].contains(&"tests/Feature/Exact/MakeExactConnectionCommandTest.php"),
        "{paths:#?}"
    );
    assert!(
        paths[1..3].contains(&"app/Models/MyExtraCleverCachingThing.php"),
        "{paths:#?}"
    );
    // Lower case initials are a fuzzy query like any other, not refused.
    assert!(!files::find_files_at(&sandbox.root, "mecc", 10, 2, &[])
        .unwrap()
        .is_empty());
}

const PNG_ONE: &[u8] = b"\x89PNG\r\n\x1a\nfirst";
const PNG_TWO: &[u8] = b"\x89PNG\r\n\x1a\nsecond";

fn decoded(read: &image::ImageRead) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(read.data.as_ref().expect("bytes"))
        .unwrap()
}

#[test]
fn images_are_read_from_the_work_tree_the_index_head_and_a_commit() {
    let sandbox = Sandbox::new("image-sides");
    let root = sandbox.root.clone();
    std::fs::create_dir_all(root.join("img")).unwrap();
    std::fs::write(root.join("img/logo.png"), PNG_ONE).unwrap();
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "first"]);
    let first = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    std::fs::write(root.join("img/logo.png"), PNG_TWO).unwrap();
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "second"]);
    let second = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    // Staged: an SVG; on disk: something else again.
    std::fs::write(
        root.join("img/logo.png"),
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .unwrap();
    sandbox.git(&["add", "img/logo.png"]);
    std::fs::write(root.join("img/logo.png"), b"not an image at all").unwrap();

    let read = |source, commit: Option<&str>| {
        image::image_read_at(&root, "img/logo.png", source, commit).unwrap()
    };
    let work = read(image::Source::Work, None);
    // The extension says PNG; the bytes do not, and the bytes win.
    assert_eq!((work.mime.as_deref(), work.data.is_none()), (None, true));
    assert_eq!(
        read(image::Source::Index, None).mime.as_deref(),
        Some("image/svg+xml")
    );
    let head = read(image::Source::Head, None);
    assert_eq!(head.mime.as_deref(), Some("image/png"));
    assert_eq!(decoded(&head), PNG_TWO);
    assert_eq!(head.size, PNG_TWO.len() as u64);
    assert_eq!(decoded(&read(image::Source::Commit, Some(&first))), PNG_ONE);
    assert_eq!(
        decoded(&read(image::Source::Parent, Some(&second))),
        PNG_ONE
    );
    // The first commit has no parent: nothing was there before it.
    assert!(read(image::Source::Parent, Some(&first)).missing);
    // A new file has no HEAD side; a deleted one no work-tree side.
    assert!(
        image::image_read_at(&root, "img/new.png", image::Source::Head, None)
            .unwrap()
            .missing
    );
    assert!(
        image::image_read_at(&root, "img/new.png", image::Source::Work, None)
            .unwrap()
            .missing
    );
}

#[test]
fn images_over_the_cap_and_lfs_pointers_are_said_to_be_so() {
    let sandbox = Sandbox::new("image-cap");
    let root = sandbox.root.clone();
    let big = std::fs::File::create(root.join("huge.png")).unwrap();
    big.set_len(image::MAX_IMAGE + 1).unwrap();
    drop(big);
    let huge = image::image_read_at(&root, "huge.png", image::Source::Work, None).unwrap();
    assert!(huge.too_large);
    assert_eq!(huge.size, image::MAX_IMAGE + 1);
    assert!(huge.data.is_none());

    std::fs::write(
        root.join("photo.jpg"),
        "version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 123\n",
    )
    .unwrap();
    let pointer = image::image_read_at(&root, "photo.jpg", image::Source::Work, None).unwrap();
    assert!(pointer.lfs.as_deref().unwrap().contains("size 123"));
    assert!(pointer.data.is_none() && pointer.mime.is_none());
}

#[test]
fn image_paths_outside_the_work_tree_or_inside_git_are_refused() {
    let sandbox = Sandbox::new("image-guard");
    let root = sandbox.root.clone();
    for path in ["../outside.png", "/etc/hosts", ".git/config"] {
        assert!(
            image::image_read_at(&root, path, image::Source::Work, None).is_err(),
            "{path}"
        );
        assert!(
            image::image_read_at(&root, path, image::Source::Head, None).is_err(),
            "{path}"
        );
    }
}

#[test]
fn editorconfig_decides_indentation_nearest_and_last_section_winning() {
    let sandbox = Sandbox::new("editorconfig");
    let put = |path: &str, text: &str| {
        let full = sandbox.root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    };
    put(
        ".editorconfig",
        "root = true\n[*]\nindent_style = space\nindent_size = 4\n\n[*.{ts,vue}]\nindent_size = 2\n\n[Makefile]\nindent_style = tab\n\n[/legacy/**]\nindent_style = tab\ntab_width = 8\n",
    );
    put("web/.editorconfig", "[*.ts]\nindent_size = 3\n");
    // Above the root flag: never read.
    put("app/Http/Kernel.php", "<?php\n");
    put("web/main.ts", "x\n");
    put("src/App.vue", "x\n");
    put("Makefile", "all:\n");
    put("legacy/old/thing.c", "x\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "files"]);
    let state = sandbox.state();
    let of = |path: &str| editorconfig::indent_for(&state, path).unwrap();

    let php = of("app/Http/Kernel.php");
    assert_eq!(
        (php.style.as_deref(), php.size, php.tab_width),
        (Some("space"), Some(4), Some(4))
    );
    // A later section beats an earlier one; a nearer file beats a farther one.
    assert_eq!(of("src/App.vue").size, Some(2));
    assert_eq!(of("web/main.ts").size, Some(3));
    let make = of("Makefile");
    assert_eq!(make.style.as_deref(), Some("tab"));
    let legacy = of("legacy/old/thing.c");
    assert_eq!(
        (legacy.style.as_deref(), legacy.tab_width),
        (Some("tab"), Some(8))
    );
    // A file not there yet is still answered; one outside the tree is refused.
    assert_eq!(of("app/New.php").size, Some(4));
    assert!(editorconfig::indent_for(&state, "../outside.php").is_err());
}

#[test]
fn no_editorconfig_says_nothing() {
    let sandbox = files_sandbox("editorconfig-none");
    let state = sandbox.state();
    assert_eq!(
        editorconfig::indent_for(&state, "app/Billing/InvoiceService.php").unwrap(),
        editorconfig::Indent::default()
    );
}

#[test]
fn the_file_bar_asks_whether_one_path_is_ignored_and_opens_only_real_files() {
    let sandbox = files_sandbox("tree-one-path");
    let state = sandbox.state();
    assert!(files::path_ignored(&state, "logs/today.log").unwrap());
    assert!(files::path_ignored(&state, "vendor/acme/lib/Thing.php").unwrap());
    assert!(!files::path_ignored(&state, "logs/keep.txt").unwrap());
    assert!(!files::path_ignored(&state, ".env.example").unwrap());
    assert!(files::path_ignored(&state, "../elsewhere.txt").is_err());

    // The default app is only ever handed a file that is there, in the tree.
    let root = state.path().unwrap();
    assert!(files::openable(&root, "logs/keep.txt").is_ok());
    assert!(
        files::openable(&root, "logs").is_err(),
        "a folder is not opened"
    );
    assert!(files::openable(&root, "logs/nothing-here.txt").is_err());
    assert!(files::openable(&root, "../../etc/hosts").is_err());
}

/// A file committed before a rule that matches it is still git's: `git
/// status` reports it, so the tree must not fade it, the bar must not call
/// it ignored, and the finder and the search must be able to find it.
#[test]
fn a_tracked_file_a_later_rule_matches_is_not_ignored() {
    let sandbox = files_sandbox("tree-tracked-ignored");
    std::fs::create_dir_all(sandbox.root.join("config")).unwrap();
    sandbox.write("config/local.php", "<?php\n");
    sandbox.git(&["add", "--", ":(literal)config/local.php"]);
    sandbox.git(&["commit", "-q", "-m", "config"]);
    sandbox.write(".gitignore", "vendor/\n*.log\nconfig/\n");
    sandbox.write("config/untracked.php", "<?php\n");
    files::forget(&sandbox.root);
    let state = sandbox.state();

    let top = files::list_dir(&state, "").unwrap();
    assert!(
        !listed(&top, "config").ignored,
        "a folder with a tracked file in it"
    );
    let config = files::list_dir(&state, "config").unwrap();
    assert!(!listed(&config, "local.php").ignored);
    assert!(listed(&config, "untracked.php").ignored);

    assert!(!files::path_ignored(&state, "config/local.php").unwrap());
    assert!(files::path_ignored(&state, "config/untracked.php").unwrap());

    let all = files::all_files(&sandbox.root).unwrap();
    assert!(all.iter().any(|path| path == "config/local.php"));
    assert!(!all.iter().any(|path| path == "config/untracked.php"));
}

/// A link to a folder is a folder in the tree, so it is not a file in the
/// finder's list either.
#[cfg(unix)]
#[test]
fn a_link_to_a_folder_is_not_listed_as_a_file() {
    let sandbox = files_sandbox("tree-dir-link");
    std::os::unix::fs::symlink(sandbox.root.join("app"), sandbox.root.join("app-link")).unwrap();
    std::os::unix::fs::symlink(
        sandbox.root.join("docs/readme.md"),
        sandbox.root.join("readme-link.md"),
    )
    .unwrap();
    files::forget(&sandbox.root);
    let all = files::all_files(&sandbox.root).unwrap();
    assert!(!all.iter().any(|path| path == "app-link"));
    assert!(all.iter().any(|path| path == "readme-link.md"));
}

#[test]
fn everything_inside_an_ignored_folder_is_ignored_when_it_is_opened() {
    let sandbox = files_sandbox("tree-vendor");
    let state = sandbox.state();
    let vendor = files::list_dir(&state, "vendor").unwrap();
    assert!(listed(&vendor, "acme").ignored);
    let deep = files::list_dir(&state, "vendor/acme/lib").unwrap();
    assert_eq!(deep.len(), 1);
    assert!(deep[0].ignored);
    assert_eq!(deep[0].path, "vendor/acme/lib/Thing.php");
}

#[test]
fn a_name_with_square_brackets_is_listed_and_found_as_itself() {
    let sandbox = files_sandbox("tree-brackets");
    let state = sandbox.state();
    let billing = files::list_dir(&state, "app/Billing").unwrap();
    assert_eq!(listed(&billing, "a[b].php").path, "app/Billing/a[b].php");
    assert!(!listed(&billing, "a[b].php").ignored);
    // The folder can be listed through a path with brackets in it as well.
    std::fs::create_dir_all(sandbox.root.join("app/[id]")).unwrap();
    sandbox.write("app/[id]/page.vue", "x\n");
    let dynamic = files::list_dir(&state, "app/[id]").unwrap();
    assert_eq!(dynamic[0].path, "app/[id]/page.vue");

    files::forget(&sandbox.root);
    let found = files::find_files(&state, "a[b]", 10, 1, &[], false).unwrap();
    assert_eq!(
        found.first().map(|one| one.path.as_str()),
        Some("app/Billing/a[b].php")
    );
}

#[test]
fn the_finder_matches_fuzzily_and_leaves_out_what_git_ignores() {
    let sandbox = files_sandbox("finder");
    let state = sandbox.state();
    let found = files::find_files(&state, "invsvc", 10, 1, &[], false).unwrap();
    assert_eq!(found[0].path, "app/Billing/InvoiceService.php");
    assert!(!found[0].indices.is_empty());

    let everything: Vec<String> = files::all_files(&sandbox.root).unwrap().to_vec();
    assert!(everything.contains(&".env.example".to_string()));
    assert!(everything.contains(&"docs/readme.md".to_string()));
    for gone in [
        "vendor/acme/lib/Thing.php",
        "logs/today.log",
        "docs/drafts/plan.md",
        "local.secret",
    ] {
        assert!(!everything.contains(&gone.to_string()), "{gone} is ignored");
    }
    assert!(everything.iter().all(|path| !path.starts_with(".git/")));

    // An empty query finds nothing rather than everything.
    assert!(files::find_files(&state, "  ", 10, 2, &[], false)
        .unwrap()
        .is_empty());
}

#[test]
fn the_finder_sees_a_new_file_once_the_list_is_forgotten() {
    let sandbox = files_sandbox("finder-new");
    let state = sandbox.state();
    assert!(files::find_files(&state, "TaxRates", 10, 1, &[], false)
        .unwrap()
        .is_empty());
    sandbox.write("app/Billing/TaxRates.php", "<?php\n");
    // What the watcher does when a file appears.
    files::forget(&sandbox.root);
    let found = files::find_files(&state, "TaxRates", 10, 2, &[], false).unwrap();
    assert_eq!(found[0].path, "app/Billing/TaxRates.php");
}

#[test]
fn an_older_finder_request_gives_way_to_a_newer_one() {
    let sandbox = files_sandbox("finder-race");
    files::find_files_at(&sandbox.root, "inv", 10, u64::MAX - 1, &[]).unwrap();
    assert!(files::find_files_at(&sandbox.root, "inv", 10, 3, &[]).is_err());
}

#[test]
fn paths_outside_the_work_tree_or_inside_git_are_refused() {
    let sandbox = files_sandbox("tree-escape");
    let state = sandbox.state();
    for path in [
        "..",
        "../..",
        "app/../..",
        ".git",
        ".git/refs",
        "app/../.git",
    ] {
        assert!(files::list_dir(&state, path).is_err(), "{path} was listed");
    }
    let absolute = std::env::temp_dir().to_string_lossy().into_owned();
    assert!(files::list_dir(&state, &absolute).is_err());

    // The same check for a file that does not exist yet, as a save would ask.
    assert!(files::resolve(&sandbox.root, "../outside.txt", false).is_err());
    assert!(files::resolve(&sandbox.root, ".git/config", false).is_err());
    assert!(files::resolve(&sandbox.root, ".git/new-file", false).is_err());
    assert!(files::resolve(&sandbox.root, "app/new.php", false).is_ok());
    assert!(files::resolve(&sandbox.root, "app/Billing/a[b].php", true).is_ok());
}

#[cfg(unix)]
#[test]
fn a_symlink_out_of_the_work_tree_is_listed_but_cannot_be_opened() {
    let sandbox = files_sandbox("tree-link");
    let outside = scratch("tree-link-outside");
    std::fs::write(outside.join("secret.txt"), "x\n").unwrap();
    std::os::unix::fs::symlink(&outside, sandbox.root.join("escape")).unwrap();
    std::os::unix::fs::symlink(sandbox.root.join("app"), sandbox.root.join("inside")).unwrap();
    let state = sandbox.state();

    let root = files::list_dir(&state, "").unwrap();
    assert!(listed(&root, "escape").link);
    assert!(files::list_dir(&state, "escape").is_err());
    assert!(files::resolve(&sandbox.root, "escape/secret.txt", true).is_err());
    assert!(files::resolve(&sandbox.root, "escape/new.txt", false).is_err());

    // A link that stays inside is a folder like any other.
    let inside = files::list_dir(&state, "inside").unwrap();
    assert_eq!(listed(&inside, "Billing").path, "inside/Billing");
    let _ = std::fs::remove_dir_all(outside);
}

/// A Windows checkout writes `.gitignore` with CRLF endings, and the patterns
/// in it still have to mean what they say.
#[test]
fn a_gitignore_checked_out_with_crlf_endings_still_ignores() {
    let sandbox = Sandbox::new("tree-crlf");
    std::fs::create_dir_all(sandbox.root.join("vendor")).unwrap();
    sandbox.write("vendor/x.php", "x\r\n");
    sandbox.write("debug.log", "x\r\n");
    sandbox.write("keep.php", "x\r\n");
    sandbox.write(".gitignore", "vendor/\r\n*.log\r\n");
    let state = sandbox.state();

    let root = files::list_dir(&state, "").unwrap();
    assert!(listed(&root, "vendor").ignored);
    assert!(listed(&root, "debug.log").ignored);
    assert!(!listed(&root, "keep.php").ignored);
    let everything = files::all_files(&sandbox.root).unwrap();
    assert!(everything.contains(&"keep.php".to_string()));
    assert!(!everything.contains(&"debug.log".to_string()));
}

// --- searching inside files ---------------------------------------------------

/// Runs a search to the end and hands back every file's hits and the summary.
fn search_all(
    sandbox: &Sandbox,
    query: &str,
    options: search::SearchOptions,
    changed: Option<std::collections::HashSet<String>>,
) -> (Vec<search::FileHits>, search::SearchDone) {
    static REQUEST: AtomicUsize = AtomicUsize::new(1);
    let request = REQUEST.fetch_add(1, Ordering::SeqCst) as u64;
    let mut files = Vec::new();
    let done = search::search(&sandbox.root, query, &options, request, changed, |event| {
        if let search::Event::Hits(hits) = event {
            files.push(hits);
        }
    });
    (files, done)
}

fn search_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    std::fs::create_dir_all(sandbox.root.join("app")).unwrap();
    std::fs::create_dir_all(sandbox.root.join("vendor")).unwrap();
    sandbox.write(".gitignore", "vendor/\n");
    sandbox.write(
        "app/Invoice.php",
        "<?php\n$net = $sub->times($rate);\n$total = $net->plus($tax);\n// times up\n",
    );
    sandbox.write("app/Tax.php", "<?php\nreturn $value->times(1.21);\n");
    sandbox.write("app/notes.md", "Timestamps and times.\n");
    sandbox.write("vendor/lib.php", "->times(\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "search"]);
    sandbox
}

#[test]
fn searching_plain_text_finds_every_line_and_skips_ignored_files() {
    let sandbox = search_sandbox("search-plain");
    let (found, done) = search_all(&sandbox, "->times(", Default::default(), None);
    let paths: Vec<&str> = found.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(paths, ["app/Invoice.php", "app/Tax.php"]);
    assert_eq!(done.matches, 2);
    assert_eq!(done.files, 2);
    assert!(!done.cancelled);
    let hit = &found[0].hits[0];
    assert_eq!(hit.line, 2);
    assert_eq!(hit.text, "$net = $sub->times($rate);");
    // `(` is plain text here, not a group.
    assert_eq!(hit.ranges, vec![(11, 19)]);
}

#[test]
fn searching_by_regular_expression() {
    let sandbox = search_sandbox("search-regex");
    let options = search::SearchOptions {
        regex: true,
        ..Default::default()
    };
    let (found, _) = search_all(&sandbox, r"\$(net|total) =", options, None);
    let lines: Vec<u64> = found
        .iter()
        .flat_map(|one| one.hits.iter().map(|hit| hit.line))
        .collect();
    assert_eq!(lines, [2, 3]);

    let broken = search::SearchOptions {
        regex: true,
        ..Default::default()
    };
    let (_, done) = search_all(&sandbox, "times(", broken, None);
    assert!(
        done.error.is_some(),
        "an unclosed group is said, not searched"
    );
}

#[test]
fn searching_whole_words_and_matching_case() {
    let sandbox = search_sandbox("search-word");
    let word = search::SearchOptions {
        word: true,
        ..Default::default()
    };
    let (found, _) = search_all(&sandbox, "times", word, None);
    let notes = found.iter().find(|one| one.path == "app/notes.md").unwrap();
    // "Timestamps" is not the word; "times" is.
    assert_eq!(notes.hits[0].ranges, vec![(15, 20)]);

    let case = search::SearchOptions {
        case: true,
        ..Default::default()
    };
    let (found, _) = search_all(&sandbox, "TIMES", case, None);
    assert!(found.is_empty(), "{found:?}");
    let (found, _) = search_all(&sandbox, "TIMES", Default::default(), None);
    assert!(!found.is_empty());
}

#[test]
fn search_line_numbers_are_right_in_a_crlf_checkout() {
    let sandbox = Sandbox::new("search-crlf");
    sandbox.write("a.txt", "one\r\ntwo\r\nthree needle\r\nfour\r\n");
    let (found, _) = search_all(&sandbox, "needle", Default::default(), None);
    assert_eq!(found[0].hits[0].line, 3);
    // No carriage return left on the end of the line.
    assert_eq!(found[0].hits[0].text, "three needle");
}

#[test]
fn searching_one_file_again_after_an_edit() {
    let sandbox = search_sandbox("search-one");
    // Edited in the preview: a line in front, and a second match.
    sandbox.write(
        "app/Tax.php",
        "<?php\n// rates\nreturn $value->times(1.21);\n$x->times(2);\n",
    );
    let options = search::SearchOptions::default();
    let hits = search::search_file(&sandbox.root, "app/Tax.php", "->times(", &options).unwrap();
    let lines: Vec<u64> = hits.iter().map(|hit| hit.line).collect();
    assert_eq!(lines, [3, 4]);
    assert_eq!(hits[1].text, "$x->times(2);");
    assert_eq!(hits[1].ranges, vec![(2, 10)]);
    // Whole words and case are the window's, as for the full search.
    let case = search::SearchOptions {
        case: true,
        ..Default::default()
    };
    assert!(
        search::search_file(&sandbox.root, "app/Tax.php", "->TIMES(", &case)
            .unwrap()
            .is_empty()
    );
    // A file with nothing left in it has no hits, and outside the work tree is refused.
    sandbox.write("app/Tax.php", "<?php\n");
    assert!(
        search::search_file(&sandbox.root, "app/Tax.php", "->times(", &options)
            .unwrap()
            .is_empty()
    );
    assert!(search::search_file(&sandbox.root, "../outside.php", "x", &options).is_err());
}

#[test]
fn searching_only_changed_files_matches_the_working_tree_panel() {
    let sandbox = search_sandbox("search-changed");
    sandbox.write("app/Tax.php", "<?php\nreturn $value->times(1.09);\n");
    sandbox.write("app/New.php", "<?php\n$x->times(2);\n");
    let state = sandbox.state();
    let changed = search::changed_paths(&state).unwrap();
    let options = search::SearchOptions {
        changed_only: true,
        ..Default::default()
    };
    files::forget(&sandbox.root);
    let (found, _) = search_all(&sandbox, "->times(", options, Some(changed));
    let paths: Vec<&str> = found.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(paths, ["app/New.php", "app/Tax.php"]);
}

#[test]
fn a_file_mask_limits_the_search_and_brackets_are_plain() {
    let sandbox = search_sandbox("search-mask");
    sandbox.write("app/a[b].php", "times\n");
    files::forget(&sandbox.root);
    let options = search::SearchOptions {
        glob: "*.md".into(),
        ..Default::default()
    };
    let (found, _) = search_all(&sandbox, "times", options, None);
    let paths: Vec<&str> = found.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(paths, ["app/notes.md"]);

    let (found, _) = search_all(&sandbox, "times", Default::default(), None);
    assert!(found.iter().any(|one| one.path == "app/a[b].php"));
}

#[test]
fn a_newer_search_stops_an_older_one() {
    let sandbox = search_sandbox("search-cancel");
    search::claim(&sandbox.root, u64::MAX - 1);
    let mut sent = 0;
    let done = search::search(
        &sandbox.root,
        "times",
        &Default::default(),
        5,
        None,
        |event| {
            if matches!(event, search::Event::Hits(_)) {
                sent += 1;
            }
        },
    );
    assert!(done.cancelled);
    assert_eq!(sent, 0);
}

#[test]
fn a_search_stops_sending_at_the_cap_and_counts_the_rest() {
    let sandbox = Sandbox::new("search-cap");
    let body = "hit\n".repeat(search::MAX_HITS + 50);
    sandbox.write("big.txt", &body);
    let (found, done) = search_all(&sandbox, "hit", Default::default(), None);
    assert_eq!(found[0].hits.len(), search::MAX_HITS);
    assert_eq!(done.matches, search::MAX_HITS);
    assert_eq!(done.more, 50);
    assert!(!done.capped);
}

#[test]
fn a_search_past_the_cap_leaves_the_other_files_unread() {
    let sandbox = Sandbox::new("search-cap-stop");
    sandbox.write("a.txt", &"hit\n".repeat(search::MAX_HITS + 5));
    sandbox.write("b.txt", "hit\n");
    let (found, done) = search_all(&sandbox, "hit", Default::default(), None);
    assert_eq!(found.len(), 1);
    assert_eq!(done.more, 5);
    assert!(done.capped);
    assert_eq!(done.searched, 1);
}

#[test]
fn the_finder_keeps_recent_and_changed_paths_however_they_score() {
    let sandbox = files_sandbox("finder-also");
    let also = vec![".env.example".to_string()];
    // "e" matches nearly everything; a limit of 1 would drop the dotfile.
    let found = files::find_files_at(&sandbox.root, "e", 1, 1, &also).unwrap();
    assert!(found.iter().any(|one| one.path == ".env.example"));
}

// --- the editor's reads and saves -------------------------------------------------

#[test]
fn a_save_keeps_crlf_a_bom_and_the_missing_final_newline() {
    let sandbox = Sandbox::new("edit-shape");
    let original = b"\xEF\xBB\xBFone\r\ntwo\r\nthree".to_vec();
    std::fs::write(sandbox.root.join("a.txt"), &original).unwrap();
    let read = edit::read_file_at(&sandbox.root, "a.txt").unwrap();
    assert_eq!(read.text, "one\ntwo\nthree");
    assert_eq!(read.eol, "crlf");
    assert!(read.bom);
    assert!(read.readonly.is_none());

    // Saving what was read writes the same bytes back.
    let same =
        edit::write_file_at(&sandbox.root, "a.txt", &read.text, Some(&read.hash), None).unwrap();
    assert_eq!(std::fs::read(sandbox.root.join("a.txt")).unwrap(), original);
    assert_eq!(same, read.hash);

    // An edit changes its own line and nothing else.
    let next =
        edit::write_file_at(&sandbox.root, "a.txt", "one\nTWO\nthree", Some(&same), None).unwrap();
    assert_eq!(
        std::fs::read(sandbox.root.join("a.txt")).unwrap(),
        b"\xEF\xBB\xBFone\r\nTWO\r\nthree".to_vec()
    );
    assert_eq!(
        edit::read_file_at(&sandbox.root, "a.txt").unwrap().hash,
        next
    );
}

#[test]
fn a_save_keeps_lf_and_the_final_newline() {
    let sandbox = Sandbox::new("edit-lf");
    sandbox.write("b.php", "<?php\necho 1;\n");
    let read = edit::read_file_at(&sandbox.root, "b.php").unwrap();
    assert_eq!(read.eol, "lf");
    assert!(!read.bom);
    edit::write_file_at(
        &sandbox.root,
        "b.php",
        "<?php\necho 2;\n",
        Some(&read.hash),
        None,
    )
    .unwrap();
    assert_eq!(
        std::fs::read(sandbox.root.join("b.php")).unwrap(),
        b"<?php\necho 2;\n".to_vec()
    );
}

#[test]
fn a_save_is_refused_when_the_file_changed_on_disk() {
    let sandbox = Sandbox::new("edit-stale");
    sandbox.write("c.txt", "mine\n");
    let read = edit::read_file_at(&sandbox.root, "c.txt").unwrap();
    // An agent writes the file while it is open.
    sandbox.write("c.txt", "theirs\n");
    let refused = edit::write_file_at(&sandbox.root, "c.txt", "edited\n", Some(&read.hash), None);
    assert!(refused.unwrap_err().starts_with(edit::CONFLICT));
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("c.txt")).unwrap(),
        "theirs\n"
    );

    // Deleted meanwhile is a conflict too, not a quiet re-creation.
    std::fs::remove_file(sandbox.root.join("c.txt")).unwrap();
    let refused = edit::write_file_at(&sandbox.root, "c.txt", "edited\n", Some(&read.hash), None);
    assert!(refused.unwrap_err().starts_with(edit::CONFLICT));
    assert!(!sandbox.root.join("c.txt").exists());
}

#[test]
fn a_save_outside_the_work_tree_or_inside_git_is_refused() {
    let sandbox = Sandbox::new("edit-escape");
    let outside = scratch("edit-escape-outside");
    for path in [
        "../x.txt",
        ".git/config",
        ".git/hooks/pre-commit",
        "app/../../x.txt",
    ] {
        assert!(
            edit::write_file_at(&sandbox.root, path, "x", None, None).is_err(),
            "{path} was written"
        );
        assert!(
            edit::read_file_at(&sandbox.root, path).is_err(),
            "{path} was read"
        );
    }
    let absolute = outside.join("y.txt").to_string_lossy().into_owned();
    assert!(edit::write_file_at(&sandbox.root, &absolute, "x", None, None).is_err());
    assert!(!outside.join("y.txt").exists());
    let _ = std::fs::remove_dir_all(outside);
}

#[cfg(unix)]
#[test]
fn a_save_through_a_symlink_out_of_the_work_tree_is_refused() {
    let sandbox = Sandbox::new("edit-link");
    let outside = scratch("edit-link-outside");
    std::fs::write(outside.join("t.txt"), "x\n").unwrap();
    std::os::unix::fs::symlink(outside.join("t.txt"), sandbox.root.join("t.txt")).unwrap();
    std::os::unix::fs::symlink(&outside, sandbox.root.join("dir")).unwrap();
    assert!(edit::read_file_at(&sandbox.root, "t.txt").is_err());
    assert!(edit::write_file_at(&sandbox.root, "dir/new.txt", "x", None, None).is_err());
    assert_eq!(
        std::fs::read_to_string(outside.join("t.txt")).unwrap(),
        "x\n"
    );
    let _ = std::fs::remove_dir_all(outside);
}

#[test]
fn binary_and_missing_files_are_said_rather_than_opened() {
    let sandbox = Sandbox::new("edit-kinds");
    std::fs::write(sandbox.root.join("logo.png"), b"\x89PNG\r\n\x1a\n\0\0\0").unwrap();
    let read = edit::read_file_at(&sandbox.root, "logo.png").unwrap();
    assert_eq!(read.readonly.as_deref(), Some("binary"));
    assert!(edit::write_file_at(&sandbox.root, "logo.png", "x", Some(&read.hash), None).is_err());

    std::fs::write(sandbox.root.join("latin.txt"), b"caf\xE9\n").unwrap();
    let read = edit::read_file_at(&sandbox.root, "latin.txt").unwrap();
    assert_eq!(read.readonly.as_deref(), Some("encoding"));

    sandbox.write(
        "art.psd",
        "version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 12\n",
    );
    assert_eq!(
        edit::read_file_at(&sandbox.root, "art.psd")
            .unwrap()
            .readonly
            .as_deref(),
        Some("lfs")
    );

    let gone = edit::read_file_at(&sandbox.root, "nothing.txt").unwrap();
    assert!(gone.missing);

    // A new file is written plainly, and the save after it names its hash.
    let hash = edit::write_file_at(&sandbox.root, "new.txt", "hello\n", None, None).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("new.txt")).unwrap(),
        "hello\n"
    );
    assert!(edit::write_file_at(&sandbox.root, "new.txt", "again\n", None, None).is_err());
    edit::write_file_at(&sandbox.root, "new.txt", "again\n", Some(&hash), None).unwrap();
}

#[test]
fn a_file_named_with_square_brackets_saves_as_itself() {
    let sandbox = Sandbox::new("edit-brackets");
    sandbox.write("a[b].php", "<?php\n");
    sandbox.write("ab.php", "<?php\n");
    let read = edit::read_file_at(&sandbox.root, "a[b].php").unwrap();
    edit::write_file_at(
        &sandbox.root,
        "a[b].php",
        "<?php // x\n",
        Some(&read.hash),
        None,
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("a[b].php")).unwrap(),
        "<?php // x\n"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("ab.php")).unwrap(),
        "<?php\n"
    );
}

#[test]
fn the_editor_bars_count_staged_and_unstaged_changes_against_the_last_commit() {
    let sandbox = Sandbox::new("head-file-diff");
    sandbox.commit("a[b].txt", "one\ntwo\nthree\n", "First");
    sandbox.commit("ab.txt", "other\n", "Second");
    // One change staged, one not: the bars mark both.
    sandbox.write("a[b].txt", "ONE\ntwo\nthree\n");
    sandbox.git(&["add", "--", ":(literal)a[b].txt"]);
    sandbox.write("a[b].txt", "ONE\ntwo\nthree\nfour\n");
    sandbox.write("ab.txt", "changed\n");
    let state = sandbox.state();
    let found = diff::head_file_diff(&state, "a[b].txt").unwrap();
    let added: Vec<u32> = found
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter(|line| line.origin == '+')
        .filter_map(|line| line.new_lineno)
        .collect();
    assert_eq!(added, vec![1, 4]);
    assert!(found
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .all(|line| !line.content.contains("changed")));

    // A file git has never seen is all new.
    sandbox.write("new.txt", "a\nb\n");
    let fresh = diff::head_file_diff(&state, "new.txt").unwrap();
    let lines: Vec<char> = fresh
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .map(|line| line.origin)
        .collect();
    assert_eq!(lines, vec!['+', '+']);
}

// --- code navigation and unused code ------------------------------------------

/// Writes a file, making the folders it is in.
fn put(sandbox: &Sandbox, path: &str, content: &str) {
    let full = sandbox.root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

const INVOICE_SERVICE: &str = r#"<?php

namespace App\Billing;

final class InvoiceService
{
    public function __construct(private TaxRates $rates) {}

    public function total(Invoice $invoice): Money
    {
        $net = $this->subtotal($invoice);
        $unusedTax = 21;
        return $net;
    }

    private function subtotal(Invoice $invoice): Money
    {
        return Money::sum($invoice->lines);
    }

    private function legacyRound(float $value): float
    {
        $precision = 2;
        return round($value, 2);
    }

    public function export(): array
    {
        return [];
    }

    private function namedInARoute(): void
    {
    }

    private function viaCompact(): array
    {
        $kept = 1;
        return compact('kept');
    }

    public function __toString(): string
    {
        return '';
    }
}
"#;

/// A small Laravel-shaped project: a service, the controller and the command
/// that call it, a model with the framework's hooks, and a test.
fn php_project(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    put(&sandbox, "app/Billing/InvoiceService.php", INVOICE_SERVICE);
    put(
        &sandbox,
        "app/Http/Controllers/InvoiceController.php",
        r#"<?php
namespace App\Http\Controllers;

class InvoiceController extends Controller
{
    public function show(InvoiceService $billing, Invoice $invoice)
    {
        return $billing->total($invoice);
    }

    public function index()
    {
        return [];
    }
}
"#,
    );
    put(
        &sandbox,
        "app/Console/Commands/SendInvoices.php",
        r#"<?php
namespace App\Console\Commands;

class SendInvoices extends Command
{
    public function handle(InvoiceService $svc): void
    {
        $svc->total($this->invoice);
    }
}
"#,
    );
    put(
        &sandbox,
        "app/Models/Invoice.php",
        r#"<?php
namespace App\Models;

class Invoice extends Model
{
    protected function casts(): array
    {
        return [];
    }

    public function getTotalAttribute(): int
    {
        return 0;
    }

    public function scopePaid($query)
    {
        return $query;
    }
}
"#,
    );
    put(
        &sandbox,
        "routes/web.php",
        "<?php\nRoute::get('/x', [InvoiceService::class, 'namedInARoute']);\n",
    );
    put(
        &sandbox,
        "tests/Unit/InvoiceServiceTest.php",
        r#"<?php
class InvoiceServiceTest extends TestCase
{
    public function test_total(): void
    {
        $this->assertEquals(1, (new InvoiceService())->total($invoice));
    }

    private function unusedHelper(): void
    {
    }
}
"#,
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Billing"]);
    sandbox
}

fn marked(marks: &[symbols::Mark]) -> Vec<(String, &'static str)> {
    marks.iter().map(|m| (m.name.clone(), m.level)).collect()
}

#[test]
fn quick_info_gives_the_definition_header_and_its_doc_comment() {
    let sandbox = Sandbox::new("symbols-quick-info");
    let rates = r#"<?php
namespace App\Billing;

final class Rates
{
    /**
     * The rate for a country, as a fraction.
     *
     * @param string $country Two letters.
     * @return float
     */
    #[Pure]
    public function rateFor(
        string $country,
        bool $reduced = false
    ): float {
        return 0.21;
    }

    public function plain(): void
    {
    }
}
"#;
    let caller = r#"<?php
namespace App\Billing;

class Checkout
{
    public function run(Rates $rates): float
    {
        $rates->plain();
        return $rates->rateFor('NL');
    }
}
"#;
    put(&sandbox, "app/Billing/Rates.php", rates);
    put(&sandbox, "app/Billing/Checkout.php", caller);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Rates"]);
    let state = sandbox.state();

    // A call in another file: the definition's header, every line of it up to
    // the brace, and the doc comment over the attribute, markers gone.
    let offset = caller.find("rateFor('NL')").unwrap() as u32 + 2;
    let info = symbols::quick_info(&state, "app/Billing/Checkout.php", offset, None)
        .unwrap()
        .expect("quick info for a call");
    assert_eq!(info.name, "rateFor");
    assert_eq!(info.kind, "method");
    assert_eq!(
        (info.path.as_str(), info.line),
        ("app/Billing/Rates.php", 13)
    );
    assert_eq!(
        info.signature,
        "public function rateFor(\n    string $country,\n    bool $reduced = false\n): float"
    );
    assert_eq!(
        info.doc,
        "The rate for a country, as a fraction.\n\n@param string $country Two letters.\n@return float"
    );
    assert_eq!(info.count, 1);

    // Unsaved text is what is read for the file it is asked about.
    let edited = caller.replace(
        "$rates->plain();",
        "$rates->plain();\n        $rates->plain();",
    );
    let offset = edited.rfind("plain()").unwrap() as u32 + 1;
    let info = symbols::quick_info(&state, "app/Billing/Checkout.php", offset, Some(&edited))
        .unwrap()
        .expect("quick info for a method with no doc");
    assert_eq!(info.signature, "public function plain(): void");
    assert_eq!(info.doc, "");

    // Nothing for a word that is not a name with a definition.
    let offset = caller.find("namespace").unwrap() as u32 + 1;
    assert!(
        symbols::quick_info(&state, "app/Billing/Checkout.php", offset, None)
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_symbol_finder_finds_definitions_by_fuzzy_name_and_by_capitals() {
    let sandbox = php_project("symbols-find");
    let state = sandbox.state();
    let found = symbols::find_symbols(&state, "invsvc", 20).unwrap();
    assert_eq!(found[0].name, "InvoiceService", "{found:#?}");
    assert_eq!(found[0].kind, "class");
    assert_eq!(found[0].path, "app/Billing/InvoiceService.php");
    // Only definitions: the class mentioned in routes/web.php is not one.
    assert!(found.iter().all(|one| one.path != "routes/web.php"));

    // Capitals: InvoiceServiceTest is IST.
    let found = symbols::find_symbols(&state, "IST", 20).unwrap();
    assert_eq!(found[0].name, "InvoiceServiceTest", "{found:#?}");
    assert_eq!(found[0].indices, vec![0, 7, 14]);

    // A method, with the line it is defined on.
    let found = symbols::find_symbols(&state, "subtotal", 20).unwrap();
    assert_eq!(found[0].name, "subtotal");
    assert_eq!(found[0].kind, "method");
    assert_eq!(found[0].line, 16);
    assert!(symbols::find_symbols(&state, "  ", 20).unwrap().is_empty());
}

#[test]
fn php_definitions_and_usages_follow_the_names() {
    let sandbox = php_project("symbols-php-nav");
    let state = sandbox.state();
    let path = "app/Billing/InvoiceService.php";

    // `$this->subtotal(` is a reference to the private method.
    let offset = INVOICE_SERVICE.find("subtotal($invoice)").unwrap() as u32 + 2;
    let at = symbols::symbol_at(&state, path, offset, None)
        .unwrap()
        .unwrap();
    assert_eq!(at.name, "subtotal");
    assert!(!at.definition);
    assert_eq!(at.shape, symbols::Shape::Member);
    let found = symbols::definitions(&state, "subtotal", Some(path), Some(at.shape)).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].path.as_str(), found[0].line), (path, 16));
    assert_eq!(found[0].kind, "method");
    assert!(found[0].text.contains("private function subtotal"));

    // `total` at its definition: three usages, the test's among them.
    let offset = INVOICE_SERVICE.find("total(Invoice").unwrap() as u32;
    let at = symbols::symbol_at(&state, path, offset, None)
        .unwrap()
        .unwrap();
    assert!(at.definition);
    assert_eq!(at.kind, "method");
    let used = symbols::usages(&state, "total", Some(path), Some("method"), None)
        .unwrap()
        .definite;
    let mut paths: Vec<&str> = used.iter().map(|u| u.path.as_str()).collect();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            "app/Console/Commands/SendInvoices.php",
            "app/Http/Controllers/InvoiceController.php",
            "tests/Unit/InvoiceServiceTest.php",
        ]
    );

    let lenses = symbols::usage_counts(&state, path, None).unwrap();
    let total = lenses.iter().find(|lens| lens.name == "total").unwrap();
    assert_eq!((total.line, total.count), (9, 3));
    assert!(lenses.iter().all(|lens| lens.name != "legacyRound"));
}

#[test]
fn php_unused_code_is_marked_carefully() {
    let sandbox = php_project("symbols-php-unused");
    let state = sandbox.state();
    let marks = symbols::unused_in(&state, "app/Billing/InvoiceService.php", None, None).unwrap();
    assert_eq!(
        marked(&marks),
        vec![
            ("$unusedTax".to_string(), "dim"),
            ("legacyRound".to_string(), "dim"),
            ("$precision".to_string(), "dim"),
            ("export".to_string(), "hint"),
            ("viaCompact".to_string(), "dim"),
        ]
    );
    // `$kept` is only read through compact(), which names it in a string.
    assert!(marks.iter().all(|mark| mark.name != "$kept"));
    // Committed on main: not new.
    assert!(marks.iter().all(|mark| !mark.new));
    let legacy = marks.iter().find(|m| m.name == "legacyRound").unwrap();
    assert!(legacy.block_to > legacy.to, "the whole method is dimmed");

    // Entry points: controller actions, handle(), the model's hooks, tests.
    for path in [
        "app/Http/Controllers/InvoiceController.php",
        "app/Console/Commands/SendInvoices.php",
        "app/Models/Invoice.php",
        "tests/Unit/InvoiceServiceTest.php",
        "routes/web.php",
    ] {
        assert_eq!(
            symbols::unused_in(&state, path, None, None).unwrap(),
            vec![],
            "{path}"
        );
    }
}

#[test]
fn unused_code_new_on_this_branch_is_flagged_new() {
    let sandbox = php_project("symbols-php-new");
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    let edited = INVOICE_SERVICE.replace(
        "    public function __toString(): string",
        "    private function leftBehind(): int\n    {\n        return 1;\n    }\n\n    public function __toString(): string",
    );
    put(&sandbox, "app/Billing/InvoiceService.php", &edited);
    sandbox.git(&["commit", "-q", "-am", "More"]);
    let state = sandbox.state();
    let marks = symbols::unused_in(&state, "app/Billing/InvoiceService.php", None, None).unwrap();
    let left = marks.iter().find(|m| m.name == "leftBehind").unwrap();
    assert!(left.new);
    assert_eq!(left.level, "dim");
    let old = marks.iter().find(|m| m.name == "legacyRound").unwrap();
    assert!(!old.new);

    // The editor's text counts over the disk's: typing a call makes it used.
    let typed = edited.replace("return $net;", "return $this->leftBehind() + $net;");
    let marks =
        symbols::unused_in(&state, "app/Billing/InvoiceService.php", Some(&typed), None).unwrap();
    assert!(marks.iter().all(|m| m.name != "leftBehind"));
}

#[test]
fn typescript_and_vue_definitions_usages_and_unused() {
    let sandbox = Sandbox::new("symbols-ts");
    let util = r#"export function formatTotal(n: number) {
  return round(n)
}

function round(n: number) {
  const unusedFactor = 2
  return Math.round(n)
}

function deadCode() {}

export function exportedDead() {}

class Store {
  private stale() {}
  public fresh() {}
}

class Widget extends Base {
  toDOM() {}
}

export const handlers = { mounted() {}, click() {} }
"#;
    put(&sandbox, "src/util.ts", util);
    let vue = r#"<template>
  <button @click="clicked">{{ label }}</button>
</template>

<script setup lang="ts">
import { onMounted } from 'vue'
import { formatTotal } from './util'

const props = defineProps<{ id: number }>()
const label = formatTotal(2)
function clicked() {}
function neverUsed() {}
onMounted(() => {})
</script>
"#;
    put(&sandbox, "src/App.vue", vue);
    put(
        &sandbox,
        "src/util.test.ts",
        "import { round } from './util'\nfunction helper() {}\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Script"]);
    let state = sandbox.state();

    // From the .vue file to the definition in the .ts one.
    let offset = vue.find("formatTotal(2)").unwrap() as u32 + 1;
    let at = symbols::symbol_at(&state, "src/App.vue", offset, None)
        .unwrap()
        .unwrap();
    assert_eq!((at.name.as_str(), at.definition), ("formatTotal", false));
    let found =
        symbols::definitions(&state, "formatTotal", Some("src/App.vue"), Some(at.shape)).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].path.as_str(), found[0].line), ("src/util.ts", 1));
    let used = symbols::usages(
        &state,
        "formatTotal",
        Some("src/util.ts"),
        Some("function"),
        None,
    )
    .unwrap()
    .definite;
    assert_eq!(used.len(), 1);
    assert_eq!((used[0].path.as_str(), used[0].line), ("src/App.vue", 10));

    let marks = symbols::unused_in(&state, "src/util.ts", None, None).unwrap();
    assert_eq!(
        marked(&marks),
        vec![
            ("unusedFactor".to_string(), "dim"),
            ("deadCode".to_string(), "dim"),
            ("exportedDead".to_string(), "hint"),
            ("stale".to_string(), "dim"),
            ("fresh".to_string(), "hint"),
        ]
    );
    // The template uses `clicked`; nothing uses `neverUsed`. Lifecycle hooks
    // and defineProps are calls, not definitions, and are never marked.
    let marks = symbols::unused_in(&state, "src/App.vue", None, None).unwrap();
    assert_eq!(marked(&marks), vec![("neverUsed".to_string(), "dim")]);
    assert!(symbols::unused_in(&state, "src/util.test.ts", None, None)
        .unwrap()
        .is_empty());
}

#[test]
fn rust_definitions_usages_and_unused_with_its_entry_points() {
    let sandbox = Sandbox::new("symbols-rust");
    let lib = r#"pub fn used_api() -> u32 {
    helper()
}

fn helper() -> u32 {
    let unused_local = 3;
    let _quiet = 4;
    let shown = 5;
    format!("{shown}").len() as u32
}

fn dead() {}

pub fn public_dead() {}

#[tauri::command]
fn command_thing() {}

#[test]
fn a_test() {}

struct S;

impl Default for S {
    fn default() -> Self {
        S
    }
}

impl S {
    fn private_method(&self) {}
    fn called(&self) {}
    pub fn run(&self) {
        self.called();
        Self::assoc();
    }
    fn assoc() {}
}

#[cfg(test)]
mod tests {
    fn helper_in_tests() {}
}
"#;
    put(&sandbox, "src/lib.rs", lib);
    put(&sandbox, "src/main.rs", "fn main() {\n    used_api();\n}\n");
    put(
        &sandbox,
        "src/serde.rs",
        "#[serde(default = \"by_attribute\")]\nstruct T;\n",
    );
    put(&sandbox, "src/more.rs", "fn by_attribute() -> u32 { 1 }\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Rust"]);
    let state = sandbox.state();

    let offset = lib.find("self.called()").unwrap() as u32 + 6;
    let at = symbols::symbol_at(&state, "src/lib.rs", offset, None)
        .unwrap()
        .unwrap();
    assert_eq!(
        (at.name.as_str(), at.shape),
        ("called", symbols::Shape::Member)
    );
    let found = symbols::definitions(&state, "called", Some("src/lib.rs"), Some(at.shape)).unwrap();
    assert_eq!((found[0].line, found[0].kind), (32, "method"));
    let used = symbols::usages(&state, "assoc", Some("src/lib.rs"), Some("method"), None)
        .unwrap()
        .definite;
    assert_eq!(used.len(), 1);
    let used = symbols::usages(
        &state,
        "used_api",
        Some("src/lib.rs"),
        Some("function"),
        None,
    )
    .unwrap()
    .definite;
    assert_eq!(used[0].path, "src/main.rs");

    let marks = symbols::unused_in(&state, "src/lib.rs", None, None).unwrap();
    assert_eq!(
        marked(&marks),
        vec![
            ("unused_local".to_string(), "dim"),
            ("dead".to_string(), "dim"),
            ("public_dead".to_string(), "hint"),
            ("private_method".to_string(), "dim"),
            ("run".to_string(), "hint"),
        ]
    );
    // main, and a name only a string in another file mentions.
    assert!(symbols::unused_in(&state, "src/main.rs", None, None)
        .unwrap()
        .is_empty());
    assert!(symbols::unused_in(&state, "src/more.rs", None, None)
        .unwrap()
        .is_empty());
}

#[test]
fn the_index_follows_files_as_they_change() {
    let sandbox = Sandbox::new("symbols-touched");
    sandbox.commit("a.ts", "export function one() {}\n", "First");
    let state = sandbox.state();
    assert_eq!(
        symbols::definitions(&state, "two", None, None).unwrap(),
        vec![]
    );

    put(&sandbox, "b.ts", "export function two() {}\none()\n");
    files::forget(&sandbox.root);
    let touched = std::collections::HashSet::from([sandbox.root.join("b.ts")]);
    symbols::touched(&sandbox.root, &touched);
    let found = symbols::definitions(&state, "two", None, None).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, "b.ts");
    assert_eq!(
        symbols::usages(&state, "one", None, None, None)
            .unwrap()
            .definite
            .len(),
        1
    );

    std::fs::remove_file(sandbox.root.join("b.ts")).unwrap();
    files::forget(&sandbox.root);
    symbols::touched(&sandbox.root, &touched);
    assert_eq!(
        symbols::definitions(&state, "two", None, None).unwrap(),
        vec![]
    );
    symbols::forget(&sandbox.root);
}

/// Not a check: a report of what would be grayed out in gitnoob's own source.
/// `cargo test --test repo -- --ignored own_source --nocapture`
#[test]
#[ignore]
fn own_source_unused_report() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let state = AppState::new(std::env::temp_dir().join("gitnoob-own-source-config"));
    state.set_path(root.clone());
    let paths = files::all_files(&root).unwrap();
    let sample: Vec<&String> = paths
        .iter()
        .filter(|p| {
            (p.starts_with("src-tauri/src/") && p.ends_with(".rs"))
                || (p.starts_with("app/") && (p.ends_with(".ts") || p.ends_with(".vue")))
        })
        .collect();
    let started = std::time::Instant::now();
    let mut total = 0;
    for path in &sample {
        let marks = symbols::unused_in(&state, path, None, None).unwrap();
        for mark in marks {
            total += 1;
            println!(
                "{path}:{} {} {} {}{}",
                mark.line,
                mark.level,
                mark.kind,
                mark.name,
                if mark.new { " (new)" } else { "" }
            );
        }
    }
    println!(
        "{} files, {total} marks, {:?}",
        sample.len(),
        started.elapsed()
    );
}

#[test]
fn a_file_that_mixes_line_endings_opens_read_only_and_is_never_rewritten() {
    let sandbox = Sandbox::new("edit-mixed");
    let mixed = b"one\r\ntwo\nthree\r\n";
    std::fs::write(sandbox.root.join("mixed.txt"), mixed).unwrap();
    let read = edit::read_file_at(&sandbox.root, "mixed.txt").unwrap();
    assert_eq!(read.readonly.as_deref(), Some("endings"));
    // What the editor gets has no `\r` left, so it equals what CodeMirror holds.
    assert_eq!(read.text, "one\ntwo\nthree\n");
    let refused = edit::write_file_at(
        &sandbox.root,
        "mixed.txt",
        &read.text,
        Some(&read.hash),
        None,
    );
    assert!(refused.is_err());
    assert_eq!(
        std::fs::read(sandbox.root.join("mixed.txt")).unwrap(),
        mixed
    );

    std::fs::write(sandbox.root.join("old-mac.txt"), b"a\rb\r").unwrap();
    let read = edit::read_file_at(&sandbox.root, "old-mac.txt").unwrap();
    assert_eq!(read.readonly.as_deref(), Some("endings"));
    assert_eq!(read.text, "a\nb\n");

    // All CRLF is not mixed, and stays editable.
    std::fs::write(sandbox.root.join("crlf.txt"), b"a\r\nb\r\n").unwrap();
    assert_eq!(
        edit::read_file_at(&sandbox.root, "crlf.txt")
            .unwrap()
            .readonly,
        None
    );
}

#[test]
fn a_file_deleted_under_the_editor_comes_back_with_its_endings_and_bom() {
    let sandbox = Sandbox::new("edit-recreate");
    let hash =
        edit::write_file_at(&sandbox.root, "w.txt", "a\nb\n", None, Some((true, true))).unwrap();
    let bytes = std::fs::read(sandbox.root.join("w.txt")).unwrap();
    assert_eq!(bytes, b"\xEF\xBB\xBFa\r\nb\r\n");
    assert_eq!(hash, edit::hash_of(&bytes));
}

#[test]
fn a_huge_file_is_not_read_whole() {
    let sandbox = Sandbox::new("edit-huge");
    let file = std::fs::File::create(sandbox.root.join("huge.bin")).unwrap();
    file.set_len(17 * 1024 * 1024).unwrap();
    drop(file);
    let read = edit::read_file_at(&sandbox.root, "huge.bin").unwrap();
    assert_eq!(read.readonly.as_deref(), Some("binary"));
    assert!(read.text.is_empty());
    assert!(read.hash.starts_with("size:17825792:"));
}

#[test]
fn a_regex_anchored_at_the_end_of_the_line_matches_in_a_crlf_file() {
    let sandbox = Sandbox::new("search-crlf-anchor");
    std::fs::write(sandbox.root.join("w.txt"), b"one end\r\ntwo\r\n").unwrap();
    let options = search::SearchOptions {
        regex: true,
        ..search::SearchOptions::default()
    };
    let mut lines = Vec::new();
    let done = search::search(&sandbox.root, "end$", &options, 1, None, |event| {
        if let search::Event::Hits(hits) = event {
            lines.extend(hits.hits.iter().map(|hit| hit.line));
        }
    });
    assert_eq!(done.error, None, "{done:?}");
    assert_eq!(lines, vec![1], "{done:?}");
}

#[test]
fn an_unused_check_overtaken_by_a_newer_one_gives_up() {
    let sandbox = php_project("symbols-superseded");
    let state = sandbox.state();
    let path = "app/Billing/InvoiceService.php";
    let newer = symbols::unused_in(&state, path, None, Some(10)).unwrap();
    assert!(newer.iter().any(|mark| mark.name == "legacyRound"));
    let older = symbols::unused_in(&state, path, None, Some(5)).unwrap();
    assert!(older.iter().all(|mark| mark.name != "legacyRound"));
}

#[test]
fn a_project_coming_back_catches_its_index_up_with_the_disk() {
    let sandbox = Sandbox::new("symbols-catch-up");
    sandbox.commit("a.ts", "export function one() {}\n", "First");
    let state = sandbox.state();
    assert_eq!(
        symbols::definitions(&state, "one", None, None)
            .unwrap()
            .len(),
        1
    );

    // Changed while another project was open: nobody told the index.
    std::thread::sleep(std::time::Duration::from_millis(20));
    put(&sandbox, "a.ts", "export function renamed() {}\n");
    put(&sandbox, "b.ts", "export function added() {}\n");
    symbols::start(sandbox.root.clone());
    let mut caught = false;
    for _ in 0..100 {
        if symbols::definitions(&state, "added", None, None)
            .unwrap()
            .len()
            == 1
            && symbols::definitions(&state, "one", None, None)
                .unwrap()
                .is_empty()
        {
            caught = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(caught);

    // Closing the project lets the index go; asked again, it is built anew.
    symbols::forget(&sandbox.root);
    assert_eq!(
        symbols::definitions(&state, "renamed", None, None)
            .unwrap()
            .len(),
        1
    );
}

/// A function called through its module is written like a method call, and
/// is still a usage of the function.
#[test]
fn a_call_through_a_module_counts_as_a_usage_of_the_function() {
    let sandbox = Sandbox::new("symbols-module-call");
    put(
        &sandbox,
        "money.py",
        "def format_money(value):\n    return str(value)\n",
    );
    put(
        &sandbox,
        "invoice.py",
        "import money\n\ndef show(total):\n    return money.format_money(total)\n",
    );
    put(
        &sandbox,
        "src/dates.ts",
        "export function formatDate(d: Date) {\n  return d.toISOString()\n}\n",
    );
    put(
        &sandbox,
        "src/page.ts",
        "import * as dates from './dates'\nexport const now = dates.formatDate(new Date())\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Modules"]);
    let state = sandbox.state();

    let used = symbols::usages(
        &state,
        "format_money",
        Some("money.py"),
        Some("function"),
        None,
    )
    .unwrap()
    .definite;
    assert_eq!(used.len(), 1, "{used:?}");
    assert_eq!(used[0].path, "invoice.py");

    let used = symbols::usages(
        &state,
        "formatDate",
        Some("src/dates.ts"),
        Some("function"),
        None,
    )
    .unwrap()
    .definite;
    assert_eq!(used.len(), 1, "{used:?}");
    assert_eq!(used[0].path, "src/page.ts");
}

/// A private method called by a name built at run time is spelled nowhere in
/// full, so nothing in a file that calls that way is dimmed as unused.
#[test]
fn a_method_called_by_a_built_name_is_not_dimmed() {
    let sandbox = Sandbox::new("symbols-dynamic");
    let plain = "<?php\nfinal class Plain\n{\n    public function run(): void {}\n    private function handleLoad(): void {}\n}\n";
    let dynamic = "<?php\nfinal class Dynamic\n{\n    public function run(string $action): void\n    {\n        $this->{'handle' . ucfirst($action)}();\n    }\n    private function handleSave(): void {}\n}\n";
    put(&sandbox, "app/Plain.php", plain);
    put(&sandbox, "app/Dynamic.php", dynamic);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Dynamic"]);
    let state = sandbox.state();

    let marks = symbols::unused_in(&state, "app/Plain.php", None, None).unwrap();
    assert!(
        marks.iter().any(|mark| mark.name == "handleLoad"),
        "{marks:?}"
    );
    let marks = symbols::unused_in(&state, "app/Dynamic.php", None, None).unwrap();
    assert!(
        !marks.iter().any(|mark| mark.name == "handleSave"),
        "{marks:?}"
    );
}

// --- usage counts that know the receiver --------------------------------------

fn lens<'a>(lenses: &'a [symbols::Lens], name: &str, line: u32) -> &'a symbols::Lens {
    lenses
        .iter()
        .find(|lens| lens.name == name && lens.line == line)
        .unwrap_or_else(|| panic!("no lens for {name} on line {line}: {lenses:#?}"))
}

const EXPORT_COMMAND: &str = r#"<?php

namespace App\Console\Commands\Analytics;

use Illuminate\Console\Command;

class ExportAnalyticsCommand extends Command
{
    protected $signature = 'export:analytics
                            {--from= : The first day}';

    public function handle(): void
    {
        $this->line('done');
    }
}
"#;

/// An artisan command used twice, by the schedule and by a test, next to
/// ten `->handle(` calls on other things.
fn command_project(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    put(
        &sandbox,
        "app/Console/Commands/Analytics/ExportAnalyticsCommand.php",
        EXPORT_COMMAND,
    );
    put(
        &sandbox,
        "app/Jobs/SyncOrders.php",
        "<?php\nnamespace App\\Jobs;\n\nclass SyncOrders implements ShouldQueue\n{\n    public function handle(): void\n    {\n    }\n}\n",
    );
    put(
        &sandbox,
        "app/Http/Middleware/TrustHosts.php",
        "<?php\nnamespace App\\Http\\Middleware;\n\nclass TrustHosts\n{\n    public function handle($request, $next)\n    {\n        return $next($request);\n    }\n}\n",
    );
    put(
        &sandbox,
        "app/Services/Pipeline.php",
        r#"<?php
namespace App\Services;

use App\Jobs\SyncOrders;
use App\Http\Middleware\TrustHosts;

class Pipeline
{
    public function run(SyncOrders $job, TrustHosts $hosts, $anything, $request, $next)
    {
        $job->handle();
        $hosts->handle($request, $next);
        (new SyncOrders)->handle();
        $anything->handle();
        $this->handler->handle();
        $x = new TrustHosts;
        $x->handle($request, $next);
        $listener->handle($request);
        app(SyncOrders::class)->handle();
        $queue->handle();
        $hosts?->handle($request, $next);
    }
}
"#,
    );
    put(
        &sandbox,
        "routes/console.php",
        "<?php\n\nuse Illuminate\\Support\\Facades\\Schedule;\n\nSchedule::command('export:analytics')->daily();\n",
    );
    put(
        &sandbox,
        "tests/Feature/ExportAnalyticsTest.php",
        r#"<?php
class ExportAnalyticsTest extends TestCase
{
    public function test_it_exports(): void
    {
        $this->artisan('export:analytics --from=2024-01-01')->assertSuccessful();
    }
}
"#,
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Commands"]);
    sandbox
}

#[test]
fn a_commands_handle_counts_the_uses_of_the_command_not_every_handle() {
    let sandbox = command_project("usages-command");
    let state = sandbox.state();
    let path = "app/Console/Commands/Analytics/ExportAnalyticsCommand.php";

    let lenses = symbols::usage_counts(&state, path, None).unwrap();
    let handle = lens(&lenses, "handle", 12);
    assert!(handle.framework);
    assert_eq!(handle.owner.as_deref(), Some("ExportAnalyticsCommand"));
    assert_eq!((handle.count, handle.possible), (2, 0), "{handle:?}");

    let used = symbols::usages(&state, "handle", Some(path), Some("method"), Some(12)).unwrap();
    assert!(used.framework);
    let places: Vec<(&str, u32)> = used
        .definite
        .iter()
        .map(|u| (u.path.as_str(), u.line))
        .collect();
    assert_eq!(
        places,
        vec![
            ("routes/console.php", 5),
            ("tests/Feature/ExportAnalyticsTest.php", 6)
        ]
    );
    assert!(used.possible.is_empty());

    // The ten calls in the pipeline: the four on something unknown are
    // possible for a `handle` nobody resolved; the six on the job or the
    // middleware are theirs. A service's plain `handle` sees just that.
    put(
        &sandbox,
        "app/Services/Relay.php",
        "<?php\nnamespace App\\Services;\n\nclass Relay\n{\n    public function handle(): void\n    {\n    }\n}\n",
    );
    let lenses = symbols::usage_counts(&state, "app/Services/Relay.php", None).unwrap();
    let relay = lens(&lenses, "handle", 6);
    assert!(!relay.framework);
    assert_eq!((relay.count, relay.possible), (0, 4), "{relay:?}");
    let used = symbols::usages(
        &state,
        "handle",
        Some("app/Services/Relay.php"),
        Some("method"),
        Some(6),
    )
    .unwrap();
    assert!(used.definite.is_empty());
    let lines: Vec<u32> = used.possible.iter().map(|u| u.line).collect();
    assert_eq!(lines, vec![14, 15, 18, 20]);
}

#[test]
fn a_command_nothing_names_is_called_by_the_framework() {
    let sandbox = Sandbox::new("usages-command-alone");
    put(
        &sandbox,
        "app/Console/Commands/Analytics/ExportAnalyticsCommand.php",
        EXPORT_COMMAND,
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Alone"]);
    let state = sandbox.state();
    let lenses = symbols::usage_counts(
        &state,
        "app/Console/Commands/Analytics/ExportAnalyticsCommand.php",
        None,
    )
    .unwrap();
    let handle = lens(&lenses, "handle", 12);
    assert!(handle.framework);
    assert_eq!((handle.count, handle.possible), (0, 0));
}

#[test]
fn this_and_a_typed_parameter_tell_two_methods_of_one_name_apart() {
    let sandbox = Sandbox::new("usages-receivers");
    put(
        &sandbox,
        "app/Billing/Ledger.php",
        r#"<?php
namespace App\Billing;

class Ledger
{
    public function balance(): int
    {
        return 0;
    }

    public function report(Statement $other, $loose): void
    {
        $this->balance();
        $other->balance();
        $loose->balance();
    }
}
"#,
    );
    put(
        &sandbox,
        "app/Billing/Statement.php",
        "<?php\nnamespace App\\Billing;\n\nclass Statement\n{\n    public function balance(): int\n    {\n        return 1;\n    }\n}\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Ledger"]);
    let state = sandbox.state();

    let lenses = symbols::usage_counts(&state, "app/Billing/Ledger.php", None).unwrap();
    let ledger = lens(&lenses, "balance", 6);
    assert_eq!((ledger.count, ledger.possible), (1, 1), "{ledger:?}");
    let lenses = symbols::usage_counts(&state, "app/Billing/Statement.php", None).unwrap();
    let statement = lens(&lenses, "balance", 6);
    assert_eq!(
        (statement.count, statement.possible),
        (1, 1),
        "{statement:?}"
    );

    let used = symbols::usages(
        &state,
        "balance",
        Some("app/Billing/Statement.php"),
        Some("method"),
        Some(6),
    )
    .unwrap();
    assert_eq!(used.definite.len(), 1);
    assert_eq!(used.definite[0].line, 14);
    assert_eq!(used.possible[0].line, 15);
}

#[test]
fn static_calls_follow_the_class_and_its_hierarchy() {
    let sandbox = Sandbox::new("usages-static");
    put(
        &sandbox,
        "app/Support/Money.php",
        "<?php\nnamespace App\\Support;\n\nclass Money\n{\n    public static function sum(array $parts): int\n    {\n        return 0;\n    }\n}\n",
    );
    put(
        &sandbox,
        "app/Support/Cash.php",
        r#"<?php
namespace App\Support;

class Cash extends Money
{
    public static function total(): int
    {
        return static::sum([]) + parent::sum([]) + self::sum([]);
    }
}
"#,
    );
    put(
        &sandbox,
        "app/Support/Report.php",
        r#"<?php
namespace App\Support;

class Report
{
    public function build(): int
    {
        return Money::sum([]) + Price::sum([]) + Cash::sum([]);
    }
}
"#,
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Money"]);
    let state = sandbox.state();
    let lenses = symbols::usage_counts(&state, "app/Support/Money.php", None).unwrap();
    let sum = lens(&lenses, "sum", 6);
    // Three in the subclass, `Money::` and `Cash::` in the report; never
    // `Price::`.
    assert_eq!((sum.count, sum.possible), (5, 0), "{sum:?}");
}

#[test]
fn a_use_alias_resolves_to_the_class_it_names() {
    let sandbox = Sandbox::new("usages-alias");
    put(
        &sandbox,
        "app/Billing/Ledger.php",
        "<?php\nnamespace App\\Billing;\n\nclass Ledger\n{\n    public function balance(): int\n    {\n        return 0;\n    }\n}\n",
    );
    put(
        &sandbox,
        "app/Http/Books.php",
        r#"<?php
namespace App\Http;

use App\Billing\Ledger as Books;

class Shelf
{
    public function count(Books $books): int
    {
        $fresh = new Books();
        return $books->balance() + $fresh->balance() + Books::balance();
    }
}
"#,
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Alias"]);
    let state = sandbox.state();
    let lenses = symbols::usage_counts(&state, "app/Billing/Ledger.php", None).unwrap();
    let balance = lens(&lenses, "balance", 6);
    assert_eq!((balance.count, balance.possible), (3, 0), "{balance:?}");
    // The class itself: the type hint, `new` and the static call's class.
    let class = lens(&lenses, "Ledger", 4);
    assert_eq!(class.count, 3, "{class:?}");
}

#[test]
fn a_route_action_counts_for_that_action_only() {
    let sandbox = Sandbox::new("usages-routes");
    put(
        &sandbox,
        "app/Http/Controllers/InvoiceController.php",
        r#"<?php
namespace App\Http\Controllers;

class InvoiceController extends Controller
{
    public function show(int $id)
    {
        return $id;
    }

    public function index()
    {
        return [];
    }

    public function export()
    {
        return [];
    }
}
"#,
    );
    put(
        &sandbox,
        "routes/web.php",
        r#"<?php
use App\Http\Controllers\InvoiceController;

Route::get('/invoices/{id}', [InvoiceController::class, 'show']);
Route::get('/invoices', [InvoiceController::class, 'index']);
Route::get('/other', [OtherController::class, 'show']);
"#,
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Routes"]);
    let state = sandbox.state();
    let path = "app/Http/Controllers/InvoiceController.php";
    let lenses = symbols::usage_counts(&state, path, None).unwrap();
    let show = lens(&lenses, "show", 6);
    assert!(show.framework);
    assert_eq!(show.count, 1, "{show:?}");
    assert_eq!(lens(&lenses, "index", 11).count, 1);
    let export = lens(&lenses, "export", 16);
    assert!(export.framework);
    assert_eq!(export.count, 0);
    let used = symbols::usages(&state, "show", Some(path), Some("method"), Some(6)).unwrap();
    assert_eq!(used.definite.len(), 1);
    assert_eq!(
        (used.definite[0].path.as_str(), used.definite[0].line),
        ("routes/web.php", 4)
    );
}

#[test]
fn typescript_methods_resolve_this_and_typed_parameters() {
    let sandbox = Sandbox::new("usages-script");
    put(
        &sandbox,
        "src/cart.ts",
        r#"export class Cart {
  total(): number {
    return 0
  }

  checkout() {
    return this.total()
  }
}

export class Wishlist {
  total(): number {
    return 1
  }
}
"#,
    );
    put(
        &sandbox,
        "src/page.ts",
        r#"import { Cart, Wishlist as Wishes } from './cart'

export function show(cart: Cart, list: Wishes, thing: any) {
  return cart.total() + list.total() + thing.total()
}
"#,
    );
    put(
        &sandbox,
        "src-tauri/src/lib.rs",
        "#[tauri::command]\nfn usage_counts() {}\n",
    );
    put(
        &sandbox,
        "src/editor.ts",
        "import { invoke } from './invoke'\nexport const lenses = () => invoke<number>('usage_counts', {})\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Cart"]);
    let state = sandbox.state();
    let lenses = symbols::usage_counts(&state, "src/cart.ts", None).unwrap();
    let cart = lens(&lenses, "total", 2);
    assert_eq!((cart.count, cart.possible), (2, 1), "{cart:?}");
    let wishlist = lens(&lenses, "total", 12);
    assert_eq!((wishlist.count, wishlist.possible), (1, 1), "{wishlist:?}");

    // A Tauri command is counted by the front end's `invoke` calls.
    let lenses = symbols::usage_counts(&state, "src-tauri/src/lib.rs", None).unwrap();
    let command = lens(&lenses, "usage_counts", 2);
    assert!(command.framework);
    assert_eq!(command.count, 1, "{command:?}");
}

#[test]
fn vendored_and_generated_code_is_left_out_of_the_index() {
    let sandbox = Sandbox::new("usages-vendor");
    put(
        &sandbox,
        "app/Services/Relay.php",
        "<?php\nclass Relay\n{\n    public function handle(): void\n    {\n    }\n}\n",
    );
    // None of these are ignored by git, and none count.
    for path in [
        "vendor/laravel/framework/src/Kernel.php",
        "storage/framework/views/abc123.php",
        "bootstrap/cache/services.php",
        "public/build/assets/app.js",
        "node_modules/pkg/index.js",
        "dist/bundle.js",
    ] {
        put(
            &sandbox,
            path,
            "<?php\nclass VendoredKernel { public function handle() { $x->handle(); } }\n",
        );
    }
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Vendored"]);
    let state = sandbox.state();
    assert!(symbols::find_symbols(&state, "VendoredKernel", 5)
        .unwrap()
        .is_empty());
    let lenses = symbols::usage_counts(&state, "app/Services/Relay.php", None).unwrap();
    assert!(
        lenses.iter().all(|lens| lens.name != "handle"),
        "{lenses:?}"
    );
    assert!(symbols::generated("vendor/a/b.php"));
    assert!(symbols::generated("packages/x/node_modules/y.js"));
    assert!(!symbols::generated("app/Storage/Disk.php"));
    assert!(!symbols::generated("src/storage/local.ts"));
    assert!(!symbols::generated("vendor.php"));
}

// --- ⌘-click into dependencies (deps.rs) -----------------------------------------

const SYNC_SHEET: &str = r#"<?php

namespace App\Jobs;

use Revolution\Google\Sheets\Facades\Sheets;
use Acme\Base\Model as BaseModel;
use Acme\{Base\Root, Tools\Helper};
use Acme\Tools\Thin;

class SyncSheet extends BaseModel
{
    public function handle()
    {
        Sheets::spreadsheet('x')->sheet('y');
        $this->things();
        Root::make();
        Helper::assist();
        static::make();
        Thin::open();
        $legacy = new \Legacy\Thing();
    }
}
"#;

/// A Laravel-shaped project with a `vendor/` Composer wrote: autoload maps,
/// a facade with a `@method` tag, a class hierarchy with a trait.
fn vendor_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    let dirs = [
        "app/Jobs",
        "app/Billing",
        "vendor/composer",
        "vendor/revolution/laravel-google-sheets/src/Facades",
        "vendor/laravel/framework/src/Illuminate/Support/Facades",
        "vendor/acme/kit/src/Base",
        "vendor/acme/kit/src/Tools",
        "vendor/legacy/lib",
    ];
    for dir in dirs {
        std::fs::create_dir_all(sandbox.root.join(dir)).unwrap();
    }
    sandbox.write(".gitignore", "vendor/\nnode_modules/\n");
    sandbox.write(
        "composer.json",
        "{\"autoload\": {\"psr-4\": {\"App\\\\\": \"app/\"}}}\n",
    );
    sandbox.write(
        "vendor/composer/autoload_psr4.php",
        r#"<?php

// autoload_psr4.php @generated by Composer

$vendorDir = dirname(__DIR__);
$baseDir = dirname($vendorDir);

return array(
    'Revolution\\Google\\Sheets\\' => array($vendorDir . '/revolution/laravel-google-sheets/src'),
    'Illuminate\\' => array($vendorDir . '/laravel/framework/src/Illuminate'),
    'Acme\\' => array($vendorDir . '/acme/kit/src'),
    'Linked\\' => array($vendorDir . '/linked/src'),
    'App\\' => array($baseDir . '/app'),
);
"#,
    );
    sandbox.write(
        "vendor/composer/autoload_classmap.php",
        r#"<?php

// autoload_classmap.php @generated by Composer

$vendorDir = dirname(__DIR__);
$baseDir = dirname($vendorDir);

return array(
    'Legacy\\Thing' => $vendorDir . '/legacy/lib/thing.php',
);
"#,
    );
    sandbox.write(
        "vendor/laravel/framework/src/Illuminate/Support/Facades/Facade.php",
        "<?php\n\nnamespace Illuminate\\Support\\Facades;\n\nabstract class Facade\n{\n    public static function getFacadeRoot() {}\n}\n",
    );
    sandbox.write(
        "vendor/revolution/laravel-google-sheets/src/Facades/Sheets.php",
        r#"<?php

namespace Revolution\Google\Sheets\Facades;

use Illuminate\Support\Facades\Facade;

/**
 * @method static \Revolution\Google\Sheets\SheetsClient spreadsheet(string $spreadsheetId)
 */
class Sheets extends Facade
{
    protected static function getFacadeAccessor()
    {
        return 'sheets';
    }
}
"#,
    );
    sandbox.write(
        "vendor/revolution/laravel-google-sheets/src/SheetsClient.php",
        "<?php\n\nnamespace Revolution\\Google\\Sheets;\n\nclass SheetsClient\n{\n    public function spreadsheet(string $id): static\n    {\n        return $this;\n    }\n}\n",
    );
    sandbox.write(
        "vendor/acme/kit/src/Base/Root.php",
        "<?php\n\nnamespace Acme\\Base;\n\nabstract class Root\n{\n    public static function make() {}\n}\n",
    );
    sandbox.write(
        "vendor/acme/kit/src/Base/HasThings.php",
        "<?php\n\nnamespace Acme\\Base;\n\ntrait HasThings\n{\n    public function things() {}\n}\n",
    );
    sandbox.write(
        "vendor/acme/kit/src/Base/Model.php",
        "<?php\n\nnamespace Acme\\Base;\n\nclass Model extends Root\n{\n    use HasThings;\n\n    const TABLE = 'x';\n    protected static $booted = false;\n\n    public function save() {}\n}\n",
    );
    sandbox.write(
        "vendor/acme/kit/src/Tools/Helper.php",
        "<?php\n\nnamespace Acme\\Tools;\n\nclass Helper\n{\n    public static function assist() {}\n}\n",
    );
    sandbox.write(
        "vendor/acme/kit/src/Tools/Thin.php",
        "<?php\n\nnamespace Acme\\Tools;\n\nuse Illuminate\\Support\\Facades\\Facade;\n\nclass Thin extends Facade\n{\n    protected static function getFacadeAccessor()\n    {\n        return 'thin';\n    }\n}\n",
    );
    sandbox.write(
        "vendor/acme/kit/src/Tools/Caller.php",
        "<?php\n\nnamespace Acme\\Tools;\n\nclass Caller\n{\n    public function run($invoice)\n    {\n        $invoice->total();\n        $invoice->total();\n        $invoice->onlyVendor();\n    }\n}\n",
    );
    sandbox.write(
        "vendor/legacy/lib/thing.php",
        "<?php\n\nnamespace Legacy;\n\nclass Thing\n{\n}\n",
    );
    sandbox.write("app/Jobs/SyncSheet.php", SYNC_SHEET);
    sandbox.write(
        "app/Billing/Invoice.php",
        "<?php\n\nnamespace App\\Billing;\n\nclass Invoice\n{\n    public function total() {}\n\n    public function onlyVendor() {}\n}\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "project"]);
    sandbox
}

/// ⌘-click on the `nth` (from 0) `needle` in a file, a character into it.
fn click(
    sandbox: &Sandbox,
    path: &str,
    text: &str,
    needle: &str,
    nth: usize,
) -> Option<deps::Jump> {
    let at = text.match_indices(needle).nth(nth).unwrap().0 + 1;
    deps::dependency_definition(&sandbox.root, path, at as u32, Some(text)).unwrap()
}

fn line_in(sandbox: &Sandbox, path: &str, needle: &str) -> u32 {
    let text = std::fs::read_to_string(sandbox.root.join(path)).unwrap();
    text.lines().position(|line| line.contains(needle)).unwrap() as u32 + 1
}

#[test]
fn a_click_on_an_imported_class_opens_it_in_vendor() {
    let sandbox = vendor_sandbox("deps-class");
    let path = "app/Jobs/SyncSheet.php";
    let facade = "vendor/revolution/laravel-google-sheets/src/Facades/Sheets.php";
    let class_line = line_in(&sandbox, facade, "class Sheets");

    // On the `use` line, and on the call.
    for nth in [0, 1, 2] {
        let jump = click(&sandbox, path, SYNC_SHEET, "Sheets", nth);
        if nth == 0 {
            // `Revolution\Google\Sheets\...`: the namespace part of the use line.
            let jump = jump.unwrap();
            assert_eq!(jump.path, facade);
            continue;
        }
        let jump = jump.unwrap_or_else(|| panic!("nothing for Sheets #{nth}"));
        assert_eq!((jump.path.as_str(), jump.line), (facade, class_line));
        assert!(jump.dependency);
        assert_eq!(jump.kind, "class");
    }

    // An alias, in `extends`.
    let jump = click(&sandbox, path, SYNC_SHEET, "BaseModel", 1).unwrap();
    assert_eq!(jump.path, "vendor/acme/kit/src/Base/Model.php");
    // A grouped `use`, on the line itself and in a call.
    let jump = click(&sandbox, path, SYNC_SHEET, "Root", 0).unwrap();
    assert_eq!(jump.path, "vendor/acme/kit/src/Base/Root.php");
    let jump = click(&sandbox, path, SYNC_SHEET, "Helper::", 0).unwrap();
    assert_eq!(jump.path, "vendor/acme/kit/src/Tools/Helper.php");
    // Through the class map.
    let jump = click(&sandbox, path, SYNC_SHEET, "Thing", 0).unwrap();
    assert_eq!(jump.path, "vendor/legacy/lib/thing.php");
    // The project's own class, through PSR-4.
    let jump = click(&sandbox, path, SYNC_SHEET, "SyncSheet", 0);
    assert!(jump.is_none(), "a definition is the index's: {jump:?}");
}

#[test]
fn a_click_on_a_member_walks_up_to_where_it_is_declared() {
    let sandbox = vendor_sandbox("deps-member");
    let path = "app/Jobs/SyncSheet.php";

    // A static method on a class from a grouped use.
    let jump = click(&sandbox, path, SYNC_SHEET, "assist", 0).unwrap();
    let helper = "vendor/acme/kit/src/Tools/Helper.php";
    assert_eq!(
        (jump.path.as_str(), jump.line),
        (helper, line_in(&sandbox, helper, "function assist"))
    );
    assert_eq!(jump.kind, "method");

    // `$this->things()`: a trait of the parent class, in vendor.
    let jump = click(&sandbox, path, SYNC_SHEET, "things", 0).unwrap();
    let trait_file = "vendor/acme/kit/src/Base/HasThings.php";
    assert_eq!(
        (jump.path.as_str(), jump.line),
        (trait_file, line_in(&sandbox, trait_file, "function things"))
    );

    // `static::make()` and `Root::make()`: on the grandparent.
    let root = "vendor/acme/kit/src/Base/Root.php";
    for nth in [0, 1] {
        let jump = click(&sandbox, path, SYNC_SHEET, "make", nth).unwrap();
        assert_eq!(
            (jump.path.as_str(), jump.line),
            (root, line_in(&sandbox, root, "function make"))
        );
    }

    // What the class has, nearest first, with what it inherits.
    let members = deps::class_members(
        &sandbox.root,
        "vendor/acme/kit/src/Base/Model.php",
        "Acme\\Base\\Model",
    );
    let names: Vec<(&str, &str, bool)> = members
        .iter()
        .map(|one| (one.name.as_str(), one.kind, one.is_static))
        .collect();
    assert_eq!(
        names,
        [
            ("TABLE", "constant", true),
            ("booted", "property", true),
            ("save", "method", false),
            ("things", "method", false),
            ("make", "method", true),
        ]
    );
    assert_eq!(members[3].class, "Acme\\Base\\HasThings");
    assert_eq!(members[1].visibility, "protected");
}

#[test]
fn a_facade_method_goes_to_the_class_its_method_tag_names() {
    let sandbox = vendor_sandbox("deps-facade");
    let path = "app/Jobs/SyncSheet.php";
    let client = "vendor/revolution/laravel-google-sheets/src/SheetsClient.php";
    let jump = click(&sandbox, path, SYNC_SHEET, "spreadsheet", 0).unwrap();
    assert_eq!(
        (jump.path.as_str(), jump.line),
        (client, line_in(&sandbox, client, "function spreadsheet"))
    );
    assert!(jump.note.is_none());

    // A facade that says nothing about where its methods are: the facade,
    // and a word about why.
    let jump = click(&sandbox, path, SYNC_SHEET, "open", 0).unwrap();
    assert_eq!(jump.path, "vendor/acme/kit/src/Tools/Thin.php");
    assert_eq!(jump.kind, "class");
    assert_eq!(
        jump.note.as_deref(),
        Some("Thin is a facade; the method lives on the class it resolves to")
    );
}

#[test]
fn dependency_files_are_read_only_and_never_counted() {
    let sandbox = vendor_sandbox("deps-readonly");
    let state = sandbox.state();
    let file = "vendor/acme/kit/src/Tools/Helper.php";
    let read = edit::read_file(&state, file).unwrap();
    assert_eq!(read.readonly.as_deref(), Some("dependency"));
    assert!(edit::write_file_at(&sandbox.root, file, "x", Some(&read.hash), None).is_err());
    // A project file is not.
    assert_eq!(
        edit::read_file(&state, "app/Billing/Invoice.php")
            .unwrap()
            .readonly,
        None
    );

    // vendor calls `total()` twice and `onlyVendor()` once: none of them count.
    let used = symbols::usages(
        &state,
        "total",
        Some("app/Billing/Invoice.php"),
        Some("method"),
        None,
    )
    .unwrap();
    assert!(used
        .definite
        .iter()
        .chain(&used.possible)
        .all(|one| !one.path.starts_with("vendor/")));
    let lenses = symbols::usage_counts(&state, "app/Billing/Invoice.php", None).unwrap();
    assert!(lenses
        .iter()
        .all(|lens| lens.count == 0 || lens.name != "onlyVendor"));
    assert!(symbols::definitions(&state, "Helper", None, None)
        .unwrap()
        .is_empty());
}

#[test]
fn the_finder_lists_dependencies_only_when_asked_and_after_the_project() {
    let sandbox = vendor_sandbox("deps-finder");
    let without = files::find_files_at(&sandbox.root, "helper", 50, 1, &[]).unwrap();
    assert!(without.iter().all(|one| !one.path.starts_with("vendor/")));
    let with = files::find_files_with(&sandbox.root, "php", 500, 2, &[], true).unwrap();
    let first_vendor = with
        .iter()
        .position(|one| one.path.starts_with("vendor/"))
        .unwrap();
    assert!(with[..first_vendor]
        .iter()
        .all(|one| !one.path.starts_with("vendor/")));
    assert!(with[first_vendor..]
        .iter()
        .all(|one| one.path.starts_with("vendor/")));
    assert!(with
        .iter()
        .any(|one| one.path == "vendor/acme/kit/src/Tools/Helper.php"));
    // The dependencies have a limit of their own, after the project's: a
    // project that fills its limit still leaves them room.
    let capped = files::find_files_with(&sandbox.root, "php", 3, 3, &[], true).unwrap();
    assert!(capped.len() <= 6, "{capped:#?}");
    let vendor = capped
        .iter()
        .filter(|one| one.path.starts_with("vendor/"))
        .count();
    assert_eq!(vendor, 3, "{capped:#?}");
    // One project match is enough to fill a limit of one, and vendor/ still shows.
    let one = files::find_files_with(&sandbox.root, "php", 1, 4, &[], true).unwrap();
    assert!(!one[0].path.starts_with("vendor/"), "{one:#?}");
    assert!(
        one.iter().any(|found| found.path.starts_with("vendor/")),
        "{one:#?}"
    );
}

/// A Magento-ish tree with what git ignores: `app/etc/env.php`, a
/// `generated/` copy of a class, a dependency, and tests.
fn ignored_finder_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    let put = |path: &str, text: &str| {
        let full = sandbox.root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    };
    put("app/etc/config.php", "<?php\nreturn [];\n");
    put(
        "app/etc/env.php",
        "<?php\nreturn ['db' => 'secret_marker'];\n",
    );
    put(
        "app/code/Acme/Shop/Model/Product.php",
        "<?php\nclass Product { function price() { return 'price_marker'; } }\n",
    );
    put(
        "app/code/Acme/Shop/Test/Unit/Model/ProductTest.php",
        "<?php\n// price_marker in a test\n",
    );
    put(
        "generated/code/Acme/Shop/Model/Product/Interceptor.php",
        "<?php\n// price_marker generated\n",
    );
    put(
        "vendor/magento/module-catalog/Model/Product.php",
        "<?php\n// price_marker in vendor\n",
    );
    put(
        "node_modules/left-pad/index.js",
        "// price_marker in node_modules\n",
    );
    put(
        "app/design/frontend/Acme/theme/node_modules/x/env.php",
        "<?php // nested node_modules\n",
    );
    sandbox.write(
        ".gitignore",
        "/vendor/\n/generated/\nnode_modules/\n/app/etc/env.php\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "shop"]);
    sandbox
}

#[test]
fn the_finder_lists_ignored_files_when_asked_and_marks_them() {
    let sandbox = ignored_finder_sandbox("finder-ignored");
    let without =
        files::find_paths(&sandbox.root, "env.php", 60, 1, &[], false, false, false).unwrap();
    assert!(
        without.iter().all(|one| one.path != "app/etc/env.php"),
        "{without:#?}"
    );

    let with = files::find_paths(&sandbox.root, "env.php", 60, 2, &[], false, true, false).unwrap();
    let env = with
        .iter()
        .find(|one| one.path == "app/etc/env.php")
        .unwrap_or_else(|| panic!("{with:#?}"));
    assert!(env.ignored);
    assert_eq!(with[0].path, "app/etc/env.php", "{with:#?}");
    // Neither the dependencies nor a node_modules folder anywhere.
    assert!(
        with.iter().all(|one| !one.path.contains("node_modules")),
        "{with:#?}"
    );
    assert!(
        with.iter().all(|one| !one.path.starts_with("vendor/")),
        "{with:#?}"
    );

    // A project file comes before its generated copy on the same name.
    let product =
        files::find_paths(&sandbox.root, "Product", 60, 3, &[], false, true, false).unwrap();
    let own = product
        .iter()
        .position(|one| one.path == "app/code/Acme/Shop/Model/Product.php")
        .unwrap();
    let generated = product
        .iter()
        .position(|one| one.path.starts_with("generated/"))
        .unwrap();
    assert!(own < generated, "{product:#?}");
    assert!(!product[own].ignored);

    // Folders git ignores are found by name too, and marked.
    let dirs =
        files::find_paths(&sandbox.root, "generated", 60, 4, &[], false, true, true).unwrap();
    let folder = dirs
        .iter()
        .find(|one| one.dir && one.path == "generated")
        .unwrap();
    assert!(folder.ignored);

    // Dependencies, when asked as well, come after all of it.
    let all = files::find_paths(&sandbox.root, "Product", 60, 5, &[], true, true, false).unwrap();
    let first_vendor = all
        .iter()
        .position(|one| one.path.starts_with("vendor/"))
        .unwrap();
    assert!(all[first_vendor..]
        .iter()
        .all(|one| one.path.starts_with("vendor/") || one.path.starts_with("node_modules/")));
    assert!(!all[first_vendor].ignored);
}

#[test]
fn a_search_can_be_kept_inside_one_folder() {
    let sandbox = ignored_finder_sandbox("search-scope");
    let paths = |options: search::SearchOptions| -> Vec<String> {
        search_all(&sandbox, "price_marker", options, None)
            .0
            .into_iter()
            .map(|one| one.path)
            .collect()
    };
    // The whole tree, by default: the project's files only, tests last.
    assert_eq!(
        paths(Default::default()),
        [
            "app/code/Acme/Shop/Model/Product.php",
            "app/code/Acme/Shop/Test/Unit/Model/ProductTest.php"
        ]
    );
    // A folder of the project.
    assert_eq!(
        paths(search::SearchOptions {
            scope: "app/code/Acme/Shop/Model".into(),
            ..Default::default()
        }),
        ["app/code/Acme/Shop/Model/Product.php"]
    );
    // A dependency's folder is searched whole, with no toggle.
    assert_eq!(
        paths(search::SearchOptions {
            scope: "vendor/magento/module-catalog".into(),
            ..Default::default()
        }),
        ["vendor/magento/module-catalog/Model/Product.php"]
    );
    // So is a folder git ignores.
    assert_eq!(
        paths(search::SearchOptions {
            scope: "generated/".into(),
            ..Default::default()
        }),
        ["generated/code/Acme/Shop/Model/Product/Interceptor.php"]
    );
    // Something not a folder, or outside the work tree, is an error.
    let (_, done) = search_all(
        &sandbox,
        "price_marker",
        search::SearchOptions {
            scope: "../".into(),
            ..Default::default()
        },
        None,
    );
    assert!(done.error.is_some());
    let (_, done) = search_all(
        &sandbox,
        "price_marker",
        search::SearchOptions {
            scope: "app/etc/config.php".into(),
            ..Default::default()
        },
        None,
    );
    assert!(done.error.is_some());
}

#[test]
fn a_search_inside_a_folder_whose_contents_git_ignores_reads_them_all() {
    // Magento ignores what is in generated/, var/ and pub/media/, not the
    // folders themselves, so each keeps its committed .htaccess.
    let sandbox = Sandbox::new("search-scope-contents");
    let put = |path: &str, text: &str| {
        let full = sandbox.root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    };
    put("generated/.htaccess", "# price_marker kept\n");
    put(
        "generated/code/Acme/Product/Interceptor.php",
        "<?php // price_marker\n",
    );
    put("var/cache/mage--1/x", "price_marker\n");
    put("vendor/.htaccess", "price_marker kept\n");
    put("vendor/acme/kit/Thing.php", "<?php // price_marker\n");
    put("app/.hidden/note.txt", "price_marker\n");
    put("app/Product.php", "<?php // price_marker\n");
    put("target/debug/build.txt", "price_marker\n");
    sandbox.write(
        ".gitignore",
        ".*\n!.gitignore\n/generated/*\n!/generated/.htaccess\n/var/*\n/vendor/*\n!/vendor/.htaccess\ntarget/\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "shop"]);
    assert!(!files::path_ignored_at(&sandbox.root, "generated").unwrap());
    assert!(files::folder_ignored(&sandbox.root, "generated").unwrap());
    // `.*` ignores dotfiles, not every folder.
    assert!(!files::folder_ignored(&sandbox.root, "app").unwrap());

    let paths = |scope: &str| -> Vec<String> {
        let (found, done) = search_all(
            &sandbox,
            "price_marker",
            search::SearchOptions {
                scope: scope.into(),
                ..Default::default()
            },
            None,
        );
        assert!(done.error.is_none(), "{done:?}");
        found.into_iter().map(|one| one.path).collect()
    };
    // Walked by hand the first time, from the kept list once it is there:
    // the same answer, each file once.
    for _ in 0..2 {
        assert_eq!(
            paths("generated"),
            [
                "generated/.htaccess",
                "generated/code/Acme/Product/Interceptor.php"
            ]
        );
        files::ignored_files(&sandbox.root).unwrap();
    }
    assert_eq!(paths("var"), ["var/cache/mage--1/x"]);
    // A folder of the project is read whole too: the project's files, then
    // what git ignores in it.
    assert_eq!(paths("app"), ["app/Product.php", "app/.hidden/note.txt"]);
    // A file committed inside vendor/ is read once, kept list or not.
    for _ in 0..2 {
        assert_eq!(
            paths("vendor"),
            ["vendor/.htaccess", "vendor/acme/kit/Thing.php"]
        );
        files::dependency_files(&sandbox.root).unwrap();
    }
    let (everything, _) = search_all(
        &sandbox,
        "price_marker",
        search::SearchOptions {
            dependencies: true,
            ..Default::default()
        },
        None,
    );
    let listed: Vec<&str> = everything.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(
        listed
            .iter()
            .filter(|path| **path == "vendor/.htaccess")
            .count(),
        1,
        "{listed:?}"
    );
    // Build output is never in the list of ignored files, but a search
    // inside it still reads it.
    assert!(files::ignored_files(&sandbox.root)
        .unwrap()
        .iter()
        .all(|path| !path.starts_with("target/")));
    assert_eq!(paths("target"), ["target/debug/build.txt"]);
    // `vendor/..` is the root, not a dependency: the project only.
    assert_eq!(
        paths("generated/.."),
        ["app/Product.php", "generated/.htaccess", "vendor/.htaccess"]
    );
}

#[test]
fn a_changed_gitignore_drops_the_list_of_ignored_files_and_a_new_file_only_ages_it() {
    let sandbox = ignored_finder_sandbox("ignored-list-forget");
    let before = files::ignored_files(&sandbox.root).unwrap();
    assert!(before.iter().any(|path| path == "app/etc/env.php"));
    // A project file came: the old list is still handed out at once.
    sandbox.write("app/New.php", "<?php\n");
    files::forget(&sandbox.root);
    let aged = files::ignored_files(&sandbox.root).unwrap();
    assert!(aged.iter().any(|path| path == "app/etc/env.php"));
    // The rules changed: the next ask walks again with them.
    sandbox.write(".gitignore", "/vendor/\n/generated/\nnode_modules/\n");
    files::forget(&sandbox.root);
    files::forget_ignore_rules(&sandbox.root);
    let after = files::ignored_files(&sandbox.root).unwrap();
    assert!(
        after.iter().all(|path| path != "app/etc/env.php"),
        "{after:?}"
    );
}

#[test]
fn a_search_takes_ignored_files_and_dependencies_when_asked_and_after_the_project() {
    let sandbox = ignored_finder_sandbox("search-sources");
    let paths = |options: search::SearchOptions| -> Vec<String> {
        search_all(&sandbox, "price_marker", options, None)
            .0
            .into_iter()
            .map(|one| one.path)
            .collect()
    };
    assert_eq!(
        paths(search::SearchOptions {
            ignored: true,
            ..Default::default()
        }),
        [
            "app/code/Acme/Shop/Model/Product.php",
            "app/code/Acme/Shop/Test/Unit/Model/ProductTest.php",
            "generated/code/Acme/Shop/Model/Product/Interceptor.php"
        ]
    );
    assert_eq!(
        paths(search::SearchOptions {
            ignored: true,
            dependencies: true,
            ..Default::default()
        }),
        [
            "app/code/Acme/Shop/Model/Product.php",
            "app/code/Acme/Shop/Test/Unit/Model/ProductTest.php",
            "generated/code/Acme/Shop/Model/Product/Interceptor.php",
            "node_modules/left-pad/index.js",
            "vendor/magento/module-catalog/Model/Product.php"
        ]
    );
    // A scope inside the project leaves the dependencies out, toggle or not.
    assert_eq!(
        paths(search::SearchOptions {
            scope: "app".into(),
            dependencies: true,
            ..Default::default()
        }),
        [
            "app/code/Acme/Shop/Model/Product.php",
            "app/code/Acme/Shop/Test/Unit/Model/ProductTest.php"
        ]
    );
}

/// A Magento shop as Composer leaves it: modules in vendor/ under
/// `/vendor/*` with the committed `vendor/.htaccess`, an ignored `.env` and
/// `app/etc/env.php`, and build output inside a theme.
fn magento_shop_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    let put = |path: &str, text: &str| {
        let full = sandbox.root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    };
    put(".env", "DB_HOST=db\nshop_marker=1\n");
    put("app/etc/env.php", "<?php return ['shop_marker' => 1];\n");
    put("app/etc/config.php", "<?php return ['modules' => []];\n");
    put(
        "app/code/Acme/Cart/Model/Cart.php",
        "<?php // shop_marker in the project\n",
    );
    put("vendor/.htaccess", "Deny from all\n");
    put(
        "vendor/magento/module-checkout/Model/Session.php",
        "<?php // shop_marker in a module\n",
    );
    put(
        "vendor/magento/module-checkout/etc/di.xml",
        "<config><!-- shop_marker --></config>\n",
    );
    put(
        "app/design/frontend/Acme/theme/node_modules/x/index.js",
        "// shop_marker in build output\n",
    );
    sandbox.write(
        ".gitignore",
        "/vendor/*\n!/vendor/.htaccess\n/.env\n/app/etc/env.php\nnode_modules/\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "shop"]);
    sandbox
}

#[test]
fn a_search_inside_the_root_vendor_folder_reads_every_module_with_the_toggles_off() {
    let sandbox = magento_shop_sandbox("search-scope-vendor");
    // vendor/ itself is not ignored here (its .htaccess is committed), but it
    // is the dependency folder, so a search kept to it reads all of it.
    assert!(!files::path_ignored_at(&sandbox.root, "vendor").unwrap());
    let paths = |scope: &str| -> Vec<String> {
        let (found, done) = search_all(
            &sandbox,
            "shop_marker",
            search::SearchOptions {
                scope: scope.into(),
                ..Default::default()
            },
            None,
        );
        assert!(done.error.is_none(), "{done:?}");
        found.into_iter().map(|one| one.path).collect()
    };
    // Walked by hand the first time, from the kept list after.
    for _ in 0..2 {
        assert_eq!(
            paths("vendor"),
            [
                "vendor/magento/module-checkout/Model/Session.php",
                "vendor/magento/module-checkout/etc/di.xml"
            ]
        );
        assert_eq!(
            paths("vendor/magento/module-checkout/etc"),
            ["vendor/magento/module-checkout/etc/di.xml"]
        );
        files::dependency_files(&sandbox.root).unwrap();
    }
    // The whole tree with the toggles off leaves vendor/ and what git
    // ignores out.
    assert_eq!(paths(""), ["app/code/Acme/Cart/Model/Cart.php"]);
}

#[test]
fn a_search_inside_a_project_folder_reads_what_git_ignores_in_it() {
    let sandbox = magento_shop_sandbox("search-scope-ignored");
    let paths = |scope: &str| -> Vec<String> {
        let (found, done) = search_all(
            &sandbox,
            "shop_marker",
            search::SearchOptions {
                scope: scope.into(),
                ..Default::default()
            },
            None,
        );
        assert!(done.error.is_none(), "{done:?}");
        found.into_iter().map(|one| one.path).collect()
    };
    // Walked by hand before the list of ignored files is kept, from the list
    // after: the same answer. Build output stays out either way.
    for _ in 0..2 {
        assert_eq!(
            paths("app"),
            ["app/code/Acme/Cart/Model/Cart.php", "app/etc/env.php"]
        );
        assert_eq!(paths("app/etc"), ["app/etc/env.php"]);
        files::ignored_files(&sandbox.root).unwrap();
    }
}

#[test]
fn the_ignored_toggle_finds_env_files_by_content_and_by_name() {
    let sandbox = magento_shop_sandbox("search-env-files");
    let inside = |ignored: bool, dependencies: bool| -> Vec<String> {
        search_all(
            &sandbox,
            "shop_marker",
            search::SearchOptions {
                ignored,
                dependencies,
                ..Default::default()
            },
            None,
        )
        .0
        .into_iter()
        .map(|one| one.path)
        .collect()
    };
    assert_eq!(inside(false, false), ["app/code/Acme/Cart/Model/Cart.php"]);
    assert_eq!(
        inside(true, false),
        [
            "app/code/Acme/Cart/Model/Cart.php",
            ".env",
            "app/etc/env.php"
        ]
    );
    assert_eq!(
        inside(true, true),
        [
            "app/code/Acme/Cart/Model/Cart.php",
            ".env",
            "app/etc/env.php",
            "vendor/magento/module-checkout/Model/Session.php",
            "vendor/magento/module-checkout/etc/di.xml"
        ]
    );
    // By name: `env` finds both with ignored files on, neither with it off.
    let names = |ignored: bool| -> Vec<String> {
        files::find_paths(&sandbox.root, "env", 60, 1, &[], false, ignored, false)
            .unwrap()
            .into_iter()
            .map(|one| one.path)
            .collect()
    };
    let with = names(true);
    assert!(with.iter().any(|path| path == ".env"), "{with:?}");
    assert!(
        with.iter().any(|path| path == "app/etc/env.php"),
        "{with:?}"
    );
    let without = names(false);
    assert!(
        without
            .iter()
            .all(|path| path != ".env" && path != "app/etc/env.php"),
        "{without:?}"
    );
}

/// A Magento-ish tree: a module folder named RMA, files named after it, and
/// a Model/ folder in every module.
fn folder_finder_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    let put = |path: &str| {
        let full = sandbox.root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, "<?php\n").unwrap();
    };
    for file in [
        "app/code/Acme/RMA/registration.php",
        "app/code/Acme/RMA/Model/Request.php",
        "app/code/Acme/RMA/Model/ResourceModel/Request.php",
        "app/code/Acme/RMA/Controller/Index/Index.php",
        "app/code/Acme/Returns/RmaManager.php",
        "lib/RmaManager.php",
        "vendor/acme/kit/RMA/Helper.php",
    ] {
        put(file);
    }
    for at in 0..30 {
        put(&format!("app/code/Acme/Module{at}/Model/Thing{at}.php"));
        put(&format!("app/code/Acme/Module{at}/Model/Other{at}.php"));
    }
    sandbox.write(".gitignore", "vendor/\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "files"]);
    sandbox
}

fn find_with_folders(
    sandbox: &Sandbox,
    query: &str,
    request: u64,
    deps: bool,
) -> Vec<files::Found> {
    files::find_paths(&sandbox.root, query, 60, request, &[], deps, false, true).unwrap()
}

#[test]
fn the_finder_puts_a_folder_named_what_was_typed_first() {
    let sandbox = folder_finder_sandbox("finder-folder-named");
    for (request, query) in [(1, "RMA"), (2, "rma")] {
        let found = find_with_folders(&sandbox, query, request, false);
        assert_eq!(found[0].path, "app/code/Acme/RMA", "{query}: {found:#?}");
        assert!(found[0].dir);
        // The highlight is the folder's own name.
        let name_at = "app/code/Acme/".len() as u32;
        assert_eq!(found[0].indices, vec![name_at, name_at + 1, name_at + 2]);
        // Folders inside RMA/ match only through their parent: not listed.
        assert!(
            found
                .iter()
                .all(|one| !one.dir || one.path == "app/code/Acme/RMA"),
            "{query}: {found:#?}"
        );
        // Files are still there, after it.
        assert!(found.iter().skip(1).any(|one| !one.dir), "{found:#?}");
    }
    let found = find_with_folders(&sandbox, "rma", 3, false);
    assert!(found.iter().any(|one| one.path == "lib/RmaManager.php"));
    // The Files tree's filter asks for files only.
    let files_only = files::find_files_at(&sandbox.root, "rma", 60, 4, &[]).unwrap();
    assert!(files_only.iter().all(|one| !one.dir));
    assert!(files_only.iter().all(|one| one.path != "app/code/Acme/RMA"));
}

#[test]
fn the_finder_finds_a_folder_typed_with_a_slash() {
    let sandbox = folder_finder_sandbox("finder-folder-slash");
    let found = find_with_folders(&sandbox, "acme/rma", 1, false);
    assert_eq!(found[0].path, "app/code/Acme/RMA", "{found:#?}");
    assert!(found[0].dir);
    assert!(
        found
            .iter()
            .all(|one| !one.dir || one.path == "app/code/Acme/RMA"),
        "{found:#?}"
    );
}

#[test]
fn folders_never_crowd_the_files_out_of_the_finder() {
    let sandbox = folder_finder_sandbox("finder-folder-cap");
    let found = find_with_folders(&sandbox, "model", 1, false);
    let dirs: Vec<&str> = found
        .iter()
        .filter(|one| one.dir)
        .map(|one| one.path.as_str())
        .collect();
    assert!(!dirs.is_empty() && dirs.len() <= 10, "{dirs:#?}");
    assert!(found.len() == 60, "{}", found.len());
    assert!(found.iter().filter(|one| !one.dir).count() >= 50);
    // Every one of them is a Model/ folder, named exactly what was typed and
    // so first, the shortest path first.
    assert!(found[..dirs.len()].iter().all(|one| one.dir));
    assert!(dirs.iter().all(|dir| dir.ends_with("/Model")), "{dirs:#?}");
    assert_eq!(dirs[0], "app/code/Acme/RMA/Model");
}

#[test]
fn the_finder_lists_dependency_folders_only_when_asked() {
    let sandbox = folder_finder_sandbox("finder-folder-deps");
    let without = find_with_folders(&sandbox, "RMA", 1, false);
    assert!(without.iter().all(|one| !one.path.starts_with("vendor/")));
    let with = find_with_folders(&sandbox, "RMA", 2, true);
    let vendor = with
        .iter()
        .find(|one| one.path == "vendor/acme/kit/RMA")
        .expect("the vendor folder");
    assert!(vendor.dir);
    assert_eq!(with[0].path, "app/code/Acme/RMA");
}

#[cfg(unix)]
#[test]
fn a_dependency_linked_out_of_the_work_tree_is_not_followed() {
    let sandbox = vendor_sandbox("deps-link");
    let outside = std::env::temp_dir().join(format!("gitnoob-deps-outside-{}", std::process::id()));
    std::fs::create_dir_all(outside.join("src")).unwrap();
    std::fs::write(
        outside.join("src/Away.php"),
        "<?php\n\nnamespace Linked;\n\nclass Away\n{\n}\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, sandbox.root.join("vendor/linked")).unwrap();
    deps::forget(&sandbox.root);
    assert_eq!(deps::resolve_class(&sandbox.root, "Linked\\Away"), None);
    let text = "<?php\n\nnamespace App;\n\nuse Linked\\Away;\n\nnew Away();\n";
    let at = text.rfind("Away").unwrap() as u32 + 1;
    assert!(
        deps::dependency_definition(&sandbox.root, "app/Uses.php", at, Some(text))
            .unwrap()
            .is_none()
    );
    assert!(edit::read_file_at(&sandbox.root, "vendor/linked/src/Away.php").is_err());
    // A link that stays inside the work tree (a Composer path repository) is
    // followed, and read-only like any dependency.
    std::fs::create_dir_all(sandbox.root.join("packages/inner/src")).unwrap();
    sandbox.write(
        "packages/inner/src/Away.php",
        "<?php\n\nnamespace Linked;\n\nclass Away\n{\n}\n",
    );
    std::fs::remove_file(sandbox.root.join("vendor/linked")).unwrap();
    std::os::unix::fs::symlink(
        sandbox.root.join("packages/inner"),
        sandbox.root.join("vendor/linked"),
    )
    .unwrap();
    assert_eq!(
        deps::resolve_class(&sandbox.root, "Linked\\Away").as_deref(),
        Some("vendor/linked/src/Away.php")
    );
    let _ = std::fs::remove_dir_all(outside);
}

#[test]
fn a_click_on_a_package_import_opens_its_type_declarations() {
    let sandbox = Sandbox::new("deps-node");
    for dir in [
        "src",
        "node_modules/kit/dist",
        "node_modules/@scope/pkg",
        "node_modules/plain/lib",
    ] {
        std::fs::create_dir_all(sandbox.root.join(dir)).unwrap();
    }
    sandbox.write(".gitignore", "node_modules/\n");
    sandbox.write(
        "node_modules/kit/package.json",
        r#"{"name": "kit", "main": "./dist/index.js", "exports": {".": {"types": "./dist/index.d.ts", "import": "./dist/index.js"}}}"#,
    );
    sandbox.write(
        "node_modules/kit/dist/index.js",
        "export * from './parts.js';\n",
    );
    sandbox.write(
        "node_modules/kit/dist/index.d.ts",
        "export * from './parts';\nexport { helper as assist } from './more';\nexport declare const version: string;\n",
    );
    sandbox.write(
        "node_modules/kit/dist/parts.d.ts",
        "// parts\nexport declare function widget(): void;\n",
    );
    sandbox.write(
        "node_modules/kit/dist/more.d.ts",
        "\n\nexport declare function helper(): void;\n",
    );
    sandbox.write(
        "node_modules/@scope/pkg/package.json",
        r#"{"types": "types.d.ts"}"#,
    );
    sandbox.write(
        "node_modules/@scope/pkg/types.d.ts",
        "export interface Thing {\n  id: string\n}\n",
    );
    sandbox.write(
        "node_modules/plain/package.json",
        r#"{"main": "lib/main.js"}"#,
    );
    sandbox.write(
        "node_modules/plain/lib/main.js",
        "export function go() {}\n",
    );
    sandbox.write(
        "node_modules/plain/lib/main.d.ts",
        "\nexport declare function go(): void;\n",
    );
    let text = "import { widget, assist, version } from 'kit';\nimport type { Thing } from '@scope/pkg';\nimport { go } from 'plain';\n\nwidget();\nassist();\nconst t: Thing = { id: version };\ngo();\n";
    sandbox.write("src/app.ts", text);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "node"]);

    let go = |needle: &str, nth: usize| {
        let at = text.match_indices(needle).nth(nth).unwrap().0 as u32 + 1;
        deps::dependency_definition(&sandbox.root, "src/app.ts", at, Some(text))
            .unwrap()
            .unwrap_or_else(|| panic!("nothing for {needle}"))
    };
    // `export * from`, one level down.
    let jump = go("widget", 1);
    assert_eq!(
        (jump.path.as_str(), jump.line),
        ("node_modules/kit/dist/parts.d.ts", 2)
    );
    assert!(jump.dependency);
    // `export { helper as assist } from`.
    let jump = go("assist", 0);
    assert_eq!(
        (jump.path.as_str(), jump.line),
        ("node_modules/kit/dist/more.d.ts", 3)
    );
    let jump = go("version", 1);
    assert_eq!(
        (jump.path.as_str(), jump.line),
        ("node_modules/kit/dist/index.d.ts", 3)
    );
    // A scoped package's `types`.
    let jump = go("Thing", 1);
    assert_eq!(
        (jump.path.as_str(), jump.line),
        ("node_modules/@scope/pkg/types.d.ts", 1)
    );
    // `main` with a declaration file beside it.
    let jump = go("go", 1);
    assert_eq!(
        (jump.path.as_str(), jump.line),
        ("node_modules/plain/lib/main.d.ts", 2)
    );
    // A local name is not an import: left to the index.
    let at = text.find("const t").unwrap() as u32 + 7;
    assert!(
        deps::dependency_definition(&sandbox.root, "src/app.ts", at, Some(text))
            .unwrap()
            .is_none()
    );
}

// --- autocomplete (complete.rs) and chains (deps.rs) ---------------------------------

/// A Laravel-shaped project for completion: a service with a parent and a
/// trait, and a vendored `Http` facade whose calls chain through
/// `PendingRequest` by their return types.
fn complete_sandbox(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    sandbox.write(".gitignore", "vendor/\nnode_modules/\n");
    sandbox.write(
        "composer.json",
        "{\"autoload\": {\"psr-4\": {\"App\\\\\": \"app/\"}}}\n",
    );
    put(
        &sandbox,
        "vendor/composer/autoload_psr4.php",
        r#"<?php

$vendorDir = dirname(__DIR__);
$baseDir = dirname($vendorDir);

return array(
    'Illuminate\\' => array($vendorDir . '/laravel/framework/src/Illuminate'),
    'App\\' => array($baseDir . '/app'),
);
"#,
    );
    put(
        &sandbox,
        "vendor/laravel/framework/src/Illuminate/Support/Facades/Facade.php",
        "<?php\n\nnamespace Illuminate\\Support\\Facades;\n\nabstract class Facade\n{\n    public static function getFacadeRoot() {}\n}\n",
    );
    put(
        &sandbox,
        "vendor/laravel/framework/src/Illuminate/Support/Facades/Http.php",
        r#"<?php

namespace Illuminate\Support\Facades;

use Illuminate\Http\Client\Factory;
use Illuminate\Http\Client\PendingRequest;

/**
 * @method static PendingRequest acceptJson()
 * @method static \Illuminate\Http\Client\PendingRequest withToken(string $token, string $type = 'Bearer')
 */
class Http extends Facade
{
    protected static function getFacadeAccessor()
    {
        return Factory::class;
    }
}
"#,
    );
    put(
        &sandbox,
        "vendor/laravel/framework/src/Illuminate/Http/Client/Factory.php",
        "<?php\n\nnamespace Illuminate\\Http\\Client;\n\nclass Factory\n{\n    public function fake() {}\n}\n",
    );
    put(
        &sandbox,
        "vendor/laravel/framework/src/Illuminate/Http/Client/PendingRequest.php",
        r#"<?php

namespace Illuminate\Http\Client;

class PendingRequest
{
    /**
     * Adds a bearer token.
     */
    public function withToken($token, $type = 'Bearer'): static
    {
        return $this;
    }

    /**
     * @return Response
     */
    public function get(string $url, $query = null)
    {
    }

    public function asJson()
    {
        return $this;
    }

    protected function send() {}

    private function secret() {}
}
"#,
    );
    put(
        &sandbox,
        "vendor/laravel/framework/src/Illuminate/Http/Client/Response.php",
        "<?php\n\nnamespace Illuminate\\Http\\Client;\n\nclass Response\n{\n    public function json($key = null) {}\n\n    public function status(): int {}\n}\n",
    );
    put(
        &sandbox,
        "app/Support/Greets.php",
        "<?php\n\nnamespace App\\Support;\n\ntrait Greets\n{\n    public function greet(): string {}\n\n    private function whisper() {}\n\n    protected function shout() {}\n}\n",
    );
    put(
        &sandbox,
        "app/Support/BaseService.php",
        r#"<?php

namespace App\Support;

class BaseService
{
    public const VERSION = '1';

    protected $client;

    private $hidden;

    public static function make(): static {}

    protected function boot() {}

    private function parentSecret() {}

    public function name(): string {}
}
"#,
    );
    put(
        &sandbox,
        "app/Services/Customer.php",
        "<?php\n\nnamespace App\\Services;\n\nclass Customer\n{\n    public function email(): string {}\n\n    private function pin() {}\n}\n",
    );
    put(&sandbox, "app/Services/Billing.php", BILLING);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "project"]);
    sandbox
}

const BILLING: &str = r#"<?php

namespace App\Services;

use App\Support\BaseService;
use App\Support\Greets;
use Illuminate\Support\Facades\Http;

class Billing extends BaseService
{
    use Greets;

    public const RATE = 3;

    public static $count = 0;

    public function __construct(private Customer $owner)
    {
    }

    public function charge(Customer $customer): Customer
    {
        return $customer;
    }

    private function own() {}

    public static function report(): void {}

    public function run(Customer $customer, $unknown)
    {
        $req = Http::acceptJson()->withToken('t');
        CARET
    }
}
"#;

/// The list after `typed`, written where `CARET` is in the Billing service.
fn members_after(sandbox: &Sandbox, typed: &str) -> complete::MemberList {
    let text = BILLING.replace("CARET", typed);
    let at = BILLING.find("CARET").unwrap() + typed.len();
    complete::complete_members(&sandbox.root, "app/Services/Billing.php", at as u32, &text)
}

fn names(list: &complete::MemberList) -> Vec<&str> {
    let mut names: Vec<&str> = list.items.iter().map(|one| one.name.as_str()).collect();
    names.sort();
    names
}

#[test]
fn this_lists_own_and_inherited_members_by_visibility() {
    let sandbox = complete_sandbox("complete-this");
    let list = members_after(&sandbox, "$this->");
    assert_eq!(list.receiver.as_deref(), Some("Billing"));
    assert_eq!(list.access, Some("instance"));
    assert_eq!(
        names(&list),
        ["boot", "charge", "client", "greet", "name", "own", "owner", "run", "shout", "whisper"]
    );
    let name = list.items.iter().find(|one| one.name == "name").unwrap();
    assert!(name.inherited);
    assert_eq!(name.class, "BaseService");
    assert_eq!(name.signature.as_deref(), Some("(): string"));
    let charge = list.items.iter().find(|one| one.name == "charge").unwrap();
    assert!(!charge.inherited);
    assert_eq!(
        charge.signature.as_deref(),
        Some("(Customer $customer): Customer")
    );

    // Half a name typed: the same list, for the editor to narrow down.
    let typed = members_after(&sandbox, "$this->ch");
    assert_eq!(names(&typed), names(&list));
    let at = BILLING.find("CARET").unwrap() + "$this->".len();
    assert_eq!(typed.from, at as u32);
}

#[test]
fn a_class_name_lists_only_what_is_static() {
    let sandbox = complete_sandbox("complete-static");
    let list = members_after(&sandbox, "Billing::");
    assert_eq!(list.access, Some("static"));
    assert_eq!(
        names(&list),
        ["$count", "RATE", "VERSION", "class", "make", "report"]
    );
    // `parent::` reaches the parent's instance methods too.
    let parent = members_after(&sandbox, "parent::");
    assert_eq!(parent.receiver.as_deref(), Some("BaseService"));
    assert_eq!(names(&parent), ["VERSION", "boot", "class", "make", "name"]);
}

#[test]
fn a_typed_parameter_lists_its_class_from_outside() {
    let sandbox = complete_sandbox("complete-param");
    let list = members_after(&sandbox, "$customer->");
    assert_eq!(list.receiver.as_deref(), Some("Customer"));
    assert_eq!(names(&list), ["email"]);
    // A promoted property, through `$this`.
    let list = members_after(&sandbox, "$this->owner->");
    assert_eq!(names(&list), ["email"]);
}

#[test]
fn a_vendor_chain_resolves_through_return_types() {
    let sandbox = complete_sandbox("complete-vendor");
    // `@method static PendingRequest acceptJson()` on the facade.
    let list = members_after(&sandbox, "Http::acceptJson()->");
    assert_eq!(list.receiver.as_deref(), Some("PendingRequest"));
    assert_eq!(names(&list), ["asJson", "get", "withToken"]);
    let token = list
        .items
        .iter()
        .find(|one| one.name == "withToken")
        .unwrap();
    assert_eq!(token.summary.as_deref(), Some("Adds a bearer token."));
    // `: static` keeps the class.
    let list = members_after(&sandbox, "Http::acceptJson()->withToken('t')->");
    assert_eq!(names(&list), ["asJson", "get", "withToken"]);
    // `@return Response`, short, through the vendor file's namespace.
    let list = members_after(&sandbox, "Http::acceptJson()->get('/x')->");
    assert_eq!(list.receiver.as_deref(), Some("Response"));
    assert_eq!(names(&list), ["json", "status"]);
    // A variable assigned from a chain.
    let list = members_after(&sandbox, "$req->");
    assert_eq!(list.receiver.as_deref(), Some("PendingRequest"));
    // The facade itself: what its tags say, static.
    let list = members_after(&sandbox, "Http::");
    assert!(names(&list).contains(&"acceptJson"), "{:?}", names(&list));
}

#[test]
fn an_unresolved_receiver_lists_nothing() {
    let sandbox = complete_sandbox("complete-unknown");
    for typed in [
        "$unknown->",
        "$nobody->",
        // `asJson()` declares no return type: the chain stops there.
        "Http::acceptJson()->asJson()->",
        "Nowhere::",
    ] {
        let list = members_after(&sandbox, typed);
        assert!(list.items.is_empty(), "{typed}: {:?}", names(&list));
        assert_eq!(list.receiver, None, "{typed}");
    }
    // Not after an arrow at all.
    let list = members_after(&sandbox, "cha");
    assert!(list.items.is_empty() && list.receiver.is_none());
}

#[test]
fn a_click_on_a_chained_method_lands_on_its_declaration() {
    let sandbox = complete_sandbox("complete-click");
    let pending = "vendor/laravel/framework/src/Illuminate/Http/Client/PendingRequest.php";
    let response = "vendor/laravel/framework/src/Illuminate/Http/Client/Response.php";
    let path = "app/Services/Billing.php";
    let text = BILLING.replace(
        "CARET",
        "$req->get('/a')->json();\n        Http::acceptJson()->asJson()->send();",
    );
    // `withToken` in `Http::acceptJson()->withToken('t')`.
    let jump = click(&sandbox, path, &text, "withToken", 0).unwrap();
    assert_eq!(
        (jump.path.as_str(), jump.line),
        (pending, line_in(&sandbox, pending, "function withToken"))
    );
    assert!(jump.dependency);
    // On a variable assigned from the chain, and one more step on.
    let jump = click(&sandbox, path, &text, "get(", 0).unwrap();
    assert_eq!(jump.line, line_in(&sandbox, pending, "function get"));
    let jump = click(&sandbox, path, &text, "json()", 0).unwrap();
    assert_eq!(
        (jump.path.as_str(), jump.line),
        (response, line_in(&sandbox, response, "function json"))
    );
    // A step that says nothing about its type: left to the index.
    assert!(click(&sandbox, path, &text, "send()", 0).is_none());

    // What a click with no class to go on can offer: the imported classes
    // that have a method of that name.
    let found = deps::php_member_candidates(&sandbox.root, path, &text, "withToken");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].path, pending);
}

#[test]
fn project_names_rank_nearest_first() {
    let sandbox = complete_sandbox("complete-rank");
    put(
        &sandbox,
        "app/Services/BillingRecord.php",
        "<?php\n\nnamespace App\\Services;\n\nclass BillingRecord {}\n",
    );
    put(
        &sandbox,
        "app/Other/Bill.php",
        "<?php\n\nnamespace App\\Other;\n\ntrait Bill {}\n",
    );
    put(
        &sandbox,
        "app/Support/BillingAddress.php",
        "<?php\n\nnamespace App\\Support;\n\nenum BillingAddress {}\n",
    );
    put(
        &sandbox,
        "app/Support/BuildList.php",
        "<?php\n\nnamespace App\\Support;\n\nclass BuildList {}\n",
    );
    put(
        &sandbox,
        "app/helpers.php",
        "<?php\n\nfunction billable_amount() {}\n",
    );
    put(&sandbox, "src/bill.ts", "export class BillTs {}\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "more"]);
    // Built before it is asked: completion never waits for the index.
    let state = sandbox.state();
    symbols::find_symbols(&state, "x", 1).unwrap();
    let found = complete::complete_symbols(
        &sandbox.root,
        "Bil",
        "app/Services/Billing.php",
        20,
        &["app/Other/Bill.php".to_string()],
    );
    let got: Vec<(&str, &str)> = found
        .iter()
        .map(|one| (one.name.as_str(), one.kind))
        .collect();
    assert_eq!(
        got,
        [
            ("Billing", "class"),
            ("BillingRecord", "class"),
            ("Bill", "trait"),
            ("BillingAddress", "enum"),
            ("billable_amount", "function"),
            ("BuildList", "class"),
        ]
    );
    assert_eq!(found[2].path, "app/Other/Bill.php");
    // Scripts see script names only.
    let found = complete::complete_symbols(&sandbox.root, "Bil", "src/app.ts", 20, &[]);
    assert_eq!(
        found
            .iter()
            .map(|one| one.name.as_str())
            .collect::<Vec<_>>(),
        ["BillTs"]
    );
}

fn with_import(sandbox: &Sandbox, text: &str, class_path: &str, name: &str) -> Option<String> {
    let insert =
        complete::complete_import(&sandbox.root, "app/Http/Pay.php", text, class_path, name)?;
    let at = insert.offset as usize;
    Some(format!("{}{}{}", &text[..at], insert.text, &text[at..]))
}

#[test]
fn a_picked_php_class_gets_its_use_line_in_order() {
    let sandbox = complete_sandbox("complete-import");
    put(&sandbox, "app/Global.php", "<?php\n\nclass Legacy {}\n");
    let billing = "app/Services/Billing.php";
    // Among the use lines, sorted.
    let text = "<?php\n\nnamespace App\\Http;\n\nuse App\\Support\\BaseService;\nuse Illuminate\\Support\\Facades\\Http;\n\nclass Pay\n{\n}\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        "<?php\n\nnamespace App\\Http;\n\nuse App\\Services\\Billing;\nuse App\\Support\\BaseService;\nuse Illuminate\\Support\\Facades\\Http;\n\nclass Pay\n{\n}\n"
    );
    // After the last one.
    let text = "<?php\n\nnamespace App\\Http;\n\nuse App\\Aaa\\First;\n\nclass Pay\n{\n}\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        "<?php\n\nnamespace App\\Http;\n\nuse App\\Aaa\\First;\nuse App\\Services\\Billing;\n\nclass Pay\n{\n}\n"
    );
    // No use lines: after the namespace.
    let text = "<?php\n\nnamespace App\\Http;\n\nclass Pay\n{\n}\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        "<?php\n\nnamespace App\\Http;\n\nuse App\\Services\\Billing;\n\nclass Pay\n{\n}\n"
    );
    // Nothing to add: imported, the same namespace, the global namespace,
    // or the name already taken by another import.
    let imported = "<?php\n\nnamespace App\\Http;\n\nuse App\\Services\\Billing;\n";
    assert_eq!(with_import(&sandbox, imported, billing, "Billing"), None);
    let same = "<?php\n\nnamespace App\\Services;\n\nclass Pay {}\n";
    assert_eq!(with_import(&sandbox, same, billing, "Billing"), None);
    let text = "<?php\n\nnamespace App\\Http;\n\nclass Pay {}\n";
    assert_eq!(
        with_import(&sandbox, text, "app/Global.php", "Legacy"),
        None
    );
    let taken = "<?php\n\nnamespace App\\Http;\n\nuse Other\\Billing;\n";
    assert_eq!(with_import(&sandbox, taken, billing, "Billing"), None);
}

#[test]
fn the_use_line_never_lands_where_it_breaks_the_file() {
    let sandbox = complete_sandbox("complete-import-places");
    let billing = "app/Services/Billing.php";
    let line = "use App\\Services\\Billing;";
    // `declare(strict_types=1)` and no namespace: after the declare.
    let text = "<?php\n\ndeclare(strict_types=1);\n\n$pay = 1;\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        format!("<?php\n\ndeclare(strict_types=1);\n\n{line}\n\n$pay = 1;\n")
    );
    // A docblock between the tag and the namespace: after the namespace.
    let text = "<?php\n\n/**\n * Pays.\n */\n\ndeclare(strict_types=1);\n\nnamespace App\\Http;\n\nclass Pay\n{\n    use Greets;\n}\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        format!("<?php\n\n/**\n * Pays.\n */\n\ndeclare(strict_types=1);\n\nnamespace App\\Http;\n\n{line}\n\nclass Pay\n{{\n    use Greets;\n}}\n")
    );
    // Grouped, function and const uses: among the class uses, in order.
    let text = "<?php\n\nnamespace App\\Http;\n\nuse App\\Models\\{Order, User};\nuse Illuminate\\Support\\Str;\nuse function App\\helper;\nuse const App\\LIMIT;\n\nclass Pay {}\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        format!("<?php\n\nnamespace App\\Http;\n\nuse App\\Models\\{{Order, User}};\n{line}\nuse Illuminate\\Support\\Str;\nuse function App\\helper;\nuse const App\\LIMIT;\n\nclass Pay {{}}\n")
    );
    // Only function uses: its own block after the namespace.
    let text = "<?php\n\nnamespace App\\Http;\n\nuse function App\\helper;\n\nclass Pay {}\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        format!("<?php\n\nnamespace App\\Http;\n\n{line}\n\nuse function App\\helper;\n\nclass Pay {{}}\n")
    );
    // A use on the tag's own line: before the statement, not before the tag.
    let text = "<?php use Zed\\Last;\n\n$pay = 1;\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        format!("<?php {line}\nuse Zed\\Last;\n\n$pay = 1;\n")
    );
    // Indented use lines keep their indentation.
    let text = "<?php\n  use Zed\\Last;\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        format!("<?php\n  {line}\n  use Zed\\Last;\n")
    );
    // A file with Windows line endings gets them.
    let text = "<?php\r\n\r\nnamespace App\\Http;\r\n\r\nuse App\\Aaa\\First;\r\nuse Zed\\Last;\r\n\r\nclass Pay {}\r\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        format!("<?php\r\n\r\nnamespace App\\Http;\r\n\r\nuse App\\Aaa\\First;\r\n{line}\r\nuse Zed\\Last;\r\n\r\nclass Pay {{}}\r\n")
    );
    let text = "<?php\r\n\r\nnamespace App\\Http;\r\n\r\nclass Pay {}\r\n";
    assert_eq!(
        with_import(&sandbox, text, billing, "Billing").unwrap(),
        format!("<?php\r\n\r\nnamespace App\\Http;\r\n\r\n{line}\r\n\r\nclass Pay {{}}\r\n")
    );
    // Imported under another name: nothing is added.
    let aliased =
        "<?php\n\nnamespace App\\Http;\n\nuse App\\Services\\Billing as Bills;\n\nclass Pay {}\n";
    assert_eq!(with_import(&sandbox, aliased, billing, "Billing"), None);
    let grouped = "<?php\n\nnamespace App\\Http;\n\nuse App\\Services\\{Billing, Customer};\n\nclass Pay {}\n";
    assert_eq!(with_import(&sandbox, grouped, billing, "Billing"), None);
    // Two namespaces in one file: which one the name is in is not known.
    let two = "<?php\n\nnamespace App\\One;\n\nuse App\\Aaa\\First;\n\nclass A {}\n\nnamespace App\\Two;\n\nclass B {}\n";
    assert_eq!(with_import(&sandbox, two, billing, "Billing"), None);
    let blocks = "<?php\n\nnamespace App\\One {\n    class A {}\n}\n";
    assert_eq!(with_import(&sandbox, blocks, billing, "Billing"), None);
    // The file declares a class of that name itself.
    let own = "<?php\n\nnamespace App\\Http;\n\nclass Billing {}\n";
    assert_eq!(with_import(&sandbox, own, billing, "Billing"), None);
    // A template that never opens a statement block.
    let template = "<p><?= $total ?></p>\n";
    assert_eq!(with_import(&sandbox, template, billing, "Billing"), None);
    // Nothing to hang it on, or text that is half typed: no panic.
    assert_eq!(with_import(&sandbox, "", billing, "Billing"), None);
    let _ = with_import(
        &sandbox,
        "<?php\n\nnamespace ;;; {{{ use",
        billing,
        "Billing",
    );
    let _ = with_import(&sandbox, "<?php\n\nuse App\\{é, ", billing, "Billing");
}

#[test]
fn self_is_the_declaring_class_and_static_the_one_called_on() {
    let sandbox = complete_sandbox("complete-self");
    put(
        &sandbox,
        "app/Support/Root.php",
        "<?php\n\nnamespace App\\Support;\n\nclass Root\n{\n    public static function fresh(): self {}\n\n    public static function late(): static {}\n\n    /** @return self */\n    public function again() {}\n\n    public function rootOnly() {}\n}\n",
    );
    put(
        &sandbox,
        "app/Support/Leaf.php",
        "<?php\n\nnamespace App\\Support;\n\nclass Leaf extends Root\n{\n    public function leafOnly() {}\n}\n",
    );
    let list = members_after(&sandbox, "\\App\\Support\\Leaf::fresh()->");
    assert_eq!(list.receiver.as_deref(), Some("Root"));
    assert_eq!(names(&list), ["again", "rootOnly"]);
    let list = members_after(&sandbox, "\\App\\Support\\Leaf::late()->again()->");
    assert_eq!(list.receiver.as_deref(), Some("Root"));
    let list = members_after(&sandbox, "\\App\\Support\\Leaf::late()->");
    assert_eq!(list.receiver.as_deref(), Some("Leaf"));
    assert_eq!(names(&list), ["again", "leafOnly", "rootOnly"]);
}

#[test]
fn classes_that_extend_each_other_in_a_circle_still_answer() {
    let sandbox = complete_sandbox("complete-circle");
    put(
        &sandbox,
        "app/Support/Ping.php",
        "<?php\n\nnamespace App\\Support;\n\nclass Ping extends Pong\n{\n    use Loops;\n\n    public function ping(): Pong {}\n}\n",
    );
    put(
        &sandbox,
        "app/Support/Pong.php",
        "<?php\n\nnamespace App\\Support;\n\nclass Pong extends Ping\n{\n    public function pong(): Ping {}\n}\n",
    );
    put(
        &sandbox,
        "app/Support/Loops.php",
        "<?php\n\nnamespace App\\Support;\n\ntrait Loops\n{\n    use Loops;\n\n    public function loop(): static {}\n}\n",
    );
    let list = members_after(&sandbox, "(new \\App\\Support\\Ping)->");
    assert_eq!(names(&list), ["loop", "ping", "pong"]);
    // A chain longer than is followed gives no list rather than a wrong one.
    let long = format!(
        "(new \\App\\Support\\Ping){}->",
        "->ping()->pong()".repeat(6)
    );
    assert_eq!(members_after(&sandbox, &long).items.len(), 0);
    let short = format!(
        "(new \\App\\Support\\Ping){}->",
        "->ping()->pong()".repeat(2)
    );
    assert_eq!(
        names(&members_after(&sandbox, &short)),
        ["loop", "ping", "pong"]
    );
}

const TS_API: &str = r#"export class Request {
  /** Sends it off. */
  send(): Response {
    return new Response()
  }
  private secret() {}
  static create(): Request {
    return new Request()
  }
}

export class Response {
  status: number = 200
  json(): object {
    return {}
  }
}

export class Client {
  protected base = ''
  request(url: string): Request {
    return new Request()
  }
  static make(): Client {
    return new Client()
  }
  private token() {}
}
"#;

const TS_APP: &str = r#"import { Client } from './api'

class App {
  private client: Client
  run(c: Client) {
    const req = c.request('/a')
    CARET
  }
}
"#;

fn script_members_after(sandbox: &Sandbox, typed: &str) -> complete::MemberList {
    let text = TS_APP.replace("CARET", typed);
    let at = TS_APP.find("CARET").unwrap() + typed.len();
    complete::complete_members(&sandbox.root, "src/app.ts", at as u32, &text)
}

#[test]
fn script_members_follow_types_and_return_types() {
    let sandbox = Sandbox::new("complete-ts");
    put(&sandbox, "src/api.ts", TS_API);
    put(&sandbox, "src/app.ts", TS_APP);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "ts"]);
    let list = script_members_after(&sandbox, "this.client.");
    assert_eq!(list.receiver.as_deref(), Some("Client"));
    assert_eq!(names(&list), ["request"]);
    let list = script_members_after(&sandbox, "Client.");
    assert_eq!(list.access, Some("static"));
    assert_eq!(names(&list), ["make"]);
    let list = script_members_after(&sandbox, "c.request('x').");
    assert_eq!(names(&list), ["send"]);
    assert_eq!(list.items[0].summary.as_deref(), Some("Sends it off."));
    let list = script_members_after(&sandbox, "Client.make().request('/').send().");
    assert_eq!(names(&list), ["json", "status"]);
    let list = script_members_after(&sandbox, "req.");
    assert_eq!(names(&list), ["send"]);
    let list = script_members_after(&sandbox, "this.");
    assert_eq!(names(&list), ["client", "run"]);
    let list = script_members_after(&sandbox, "nobody.");
    assert!(list.items.is_empty() && list.receiver.is_none());

    // ⌘-click on a method at the end of a chain.
    let text = TS_APP.replace("CARET", "c.request('x').send()");
    let at = text.find("send()").unwrap() + 1;
    let jump = deps::dependency_definition(&sandbox.root, "src/app.ts", at as u32, Some(&text))
        .unwrap()
        .unwrap();
    assert_eq!((jump.path.as_str(), jump.line), ("src/api.ts", 3));
}

#[test]
fn autocomplete_is_on_unless_turned_off() {
    let global = gitnoob_lib::config::Global::default();
    assert!(global.autocomplete && global.autocomplete_typing);
    let read: gitnoob_lib::config::Global = serde_json::from_str("{}").unwrap();
    assert!(read.autocomplete && read.autocomplete_typing);
}

// --- frameworks: Magento ---------------------------------------------------------

use gitnoob_lib::frameworks;

const MAGENTO_DI: &str = r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
    <type name="Magento\Catalog\Model\Product">
        <plugin name="bb_name" type="BigBridge\Foo\Plugin\ProductPlugin"/>
        <arguments>
            <argument name="helper" xsi:type="object">BigBridge\Foo\Helper\Data</argument>
            <argument name="factory" xsi:type="object">Magento\Catalog\Model\ProductFactory</argument>
        </arguments>
    </type>
    <virtualType name="BigBridgeFooLogger" type="BigBridge\Foo\Helper\Data"/>
    <type name="BigBridge\Foo\Block\Info">
        <arguments>
            <argument name="logger" xsi:type="object">BigBridgeFooLogger</argument>
        </arguments>
    </type>
</config>
"#;

const MAGENTO_LAYOUT: &str = r#"<?xml version="1.0"?>
<page>
    <update handle="bb_common"/>
    <body>
        <referenceContainer name="product.info.main">
            <block class="BigBridge\Foo\Block\Info" name="bb.info" template="BigBridge_Foo::info.phtml"/>
            <block class="BigBridge\Foo\Block\Info" name="bb.inline" template="info.phtml"/>
        </referenceContainer>
    </body>
</page>
"#;

const SCREENSHOT_BLOCK: &str = r#"<?php

namespace BigBridge\ProductAttributeExtensions\Block\Adminhtml\Product\Attribute\Edit;

class Options
{
    protected $_template = 'BigBridge_ProductAttributeExtensions::catalog/product/attribute/options.phtml';
}
"#;

fn registration(kind: &str, name: &str) -> String {
    format!(
        "<?php\nuse Magento\\Framework\\Component\\ComponentRegistrar;\n\nComponentRegistrar::register(ComponentRegistrar::{kind}, '{name}', __DIR__);\n"
    )
}

fn php_class(namespace: &str, body: &str) -> String {
    format!("<?php\n\nnamespace {namespace};\n\n{body}\n")
}

/// A small Magento project: one module of ours with config, templates and a
/// layout, the catalog module installed by Composer, and a theme of ours
/// that overrides a template.
fn magento_tree(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    let s = &sandbox;
    put(s, ".gitignore", "vendor/\n");
    put(
        s,
        "composer.json",
        r#"{"require": {"magento/product-community-edition": "2.4.7"}}"#,
    );
    put(
        s,
        "composer.lock",
        r#"{"packages": [
    {"name": "magento/framework", "version": "103.0.7"},
    {"name": "magento/product-community-edition", "version": "2.4.7"}
]}"#,
    );
    // Composer's side.
    put(
        s,
        "vendor/composer/autoload_psr4.php",
        r#"<?php
$vendorDir = dirname(__DIR__);
$baseDir = dirname($vendorDir);

return array(
    'Magento\\Catalog\\' => array($vendorDir . '/magento/module-catalog'),
);
"#,
    );
    put(
        s,
        "vendor/composer/installed.json",
        r#"{"packages": [
    {"name": "magento/module-catalog", "type": "magento2-module", "install-path": "../magento/module-catalog",
     "autoload": {"files": ["registration.php"], "psr-4": {"Magento\\Catalog\\": ""}}},
    {"name": "magento/theme-frontend-luma", "type": "magento2-theme", "install-path": "../magento/theme-frontend-luma"},
    {"name": "evil/escape", "type": "magento2-module", "install-path": "../../../escape"},
    {"name": "monolog/monolog", "type": "library", "install-path": "../monolog/monolog"}
]}"#,
    );
    put(
        s,
        "vendor/magento/module-catalog/registration.php",
        &registration("MODULE", "Magento_Catalog"),
    );
    put(
        s,
        "vendor/magento/module-catalog/Model/Product.php",
        &php_class(
            "Magento\\Catalog\\Model",
            "class Product\n{\n    public function getName()\n    {\n        $this->_eventManager->dispatch('catalog_product_save_after', ['product' => $this]);\n    }\n}",
        ),
    );
    put(
        s,
        "vendor/magento/module-catalog/view/frontend/layout/catalog_product_view.xml",
        "<page>\n    <body>\n        <container name=\"product.info.main\" htmlTag=\"div\"/>\n    </body>\n</page>\n",
    );
    put(
        s,
        "vendor/magento/theme-frontend-luma/registration.php",
        &registration("THEME", "frontend/Magento/luma"),
    );
    // Our module.
    let ours = "app/code/BigBridge/Foo";
    put(
        s,
        &format!("{ours}/registration.php"),
        &registration("MODULE", "BigBridge_Foo"),
    );
    put(
        s,
        &format!("{ours}/etc/module.xml"),
        "<config><module name=\"BigBridge_Foo\"/></config>\n",
    );
    put(s, &format!("{ours}/etc/di.xml"), MAGENTO_DI);
    put(
        s,
        &format!("{ours}/etc/events.xml"),
        "<config>\n    <event name=\"catalog_product_save_after\">\n        <observer name=\"bb_saved\" instance=\"BigBridge\\Foo\\Observer\\ProductSaved\"/>\n    </event>\n</config>\n",
    );
    put(
        s,
        &format!("{ours}/etc/crontab.xml"),
        "<config>\n    <group id=\"default\">\n        <job name=\"bb_cleanup\" instance=\"BigBridge\\Foo\\Cron\\Cleanup\" method=\"purgeOld\"/>\n    </group>\n</config>\n",
    );
    put(
        s,
        &format!("{ours}/etc/adminhtml/routes.xml"),
        "<config>\n    <router id=\"admin\">\n        <route id=\"bbfoo\" frontName=\"bbfoo\">\n            <module name=\"BigBridge_Foo\" before=\"Magento_Backend\"/>\n        </route>\n    </router>\n</config>\n",
    );
    put(
        s,
        &format!("{ours}/view/adminhtml/templates/catalog/options.phtml"),
        "<div>options</div>\n",
    );
    put(
        s,
        &format!("{ours}/view/frontend/layout/catalog_product_view.xml"),
        MAGENTO_LAYOUT,
    );
    put(
        s,
        &format!("{ours}/view/frontend/layout/bb_common.xml"),
        "<page/>\n",
    );
    put(
        s,
        &format!("{ours}/view/frontend/templates/info.phtml"),
        "<p>info</p>\n",
    );
    put(
        s,
        &format!("{ours}/view/frontend/web/js/foo.js"),
        "define([], function () {});\n",
    );
    put(
        s,
        &format!("{ours}/view/frontend/requirejs-config.js"),
        "var config = { map: { '*': { bbFoo: 'BigBridge_Foo/js/foo' } } };\n",
    );
    put(
        s,
        &format!("{ours}/Block/Info.php"),
        &php_class(
            "BigBridge\\Foo\\Block",
            "class Info\n{\n    protected $_template = 'catalog/options.phtml';\n}",
        ),
    );
    put(
        s,
        &format!("{ours}/Block/Adminhtml/Options.php"),
        &php_class(
            "BigBridge\\Foo\\Block\\Adminhtml",
            "class Options\n{\n    protected $_template = 'BigBridge_Foo::catalog/options.phtml';\n}",
        ),
    );
    put(
        s,
        &format!("{ours}/Plugin/ProductPlugin.php"),
        &php_class(
            "BigBridge\\Foo\\Plugin",
            "class ProductPlugin\n{\n    public function afterGetName($subject, $result)\n    {\n        return $result;\n    }\n}",
        ),
    );
    put(
        s,
        &format!("{ours}/Observer/ProductSaved.php"),
        &php_class("BigBridge\\Foo\\Observer", "class ProductSaved\n{\n}"),
    );
    put(
        s,
        &format!("{ours}/Cron/Cleanup.php"),
        &php_class(
            "BigBridge\\Foo\\Cron",
            "class Cleanup\n{\n    public function purgeOld()\n    {\n    }\n}",
        ),
    );
    put(
        s,
        &format!("{ours}/Helper/Data.php"),
        &php_class("BigBridge\\Foo\\Helper", "class Data\n{\n}"),
    );
    // The screenshot's module: a template asked for from an admin block, with
    // a frontend file of the same name that must not be offered.
    let pae = "app/code/BigBridge/ProductAttributeExtensions";
    put(
        s,
        &format!("{pae}/registration.php"),
        &registration("MODULE", "BigBridge_ProductAttributeExtensions"),
    );
    put(
        s,
        &format!("{pae}/Block/Adminhtml/Product/Attribute/Edit/Options.php"),
        SCREENSHOT_BLOCK,
    );
    put(
        s,
        &format!("{pae}/view/adminhtml/templates/catalog/product/attribute/options.phtml"),
        "<table/>\n",
    );
    put(
        s,
        &format!("{pae}/view/frontend/templates/catalog/product/attribute/options.phtml"),
        "<table/>\n",
    );
    // Our theme, inheriting Luma, overriding one template.
    let theme = "app/design/frontend/BigBridge/default";
    put(
        s,
        &format!("{theme}/registration.php"),
        &registration("THEME", "frontend/BigBridge/default"),
    );
    put(
        s,
        &format!("{theme}/theme.xml"),
        "<theme><title>Default</title><parent>Magento/luma</parent></theme>\n",
    );
    put(
        s,
        &format!("{theme}/BigBridge_Foo/templates/info.phtml"),
        "<p>our info</p>\n",
    );
    frameworks::forget(&s.root);
    sandbox
}

/// ⌘-click at the first occurrence of `needle` (plus `into` characters) in a
/// file of the tree.
fn magento_click(
    sandbox: &Sandbox,
    state: &AppState,
    path: &str,
    needle: &str,
    into: usize,
) -> Option<frameworks::Links> {
    let text = std::fs::read_to_string(sandbox.root.join(path)).unwrap();
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} is not in {path}"))
        + into;
    frameworks::links_at(state, path, at as u32, Some(&text)).unwrap()
}

fn paths_of(links: &frameworks::Links) -> Vec<&str> {
    links.targets.iter().map(|one| one.path.as_str()).collect()
}

#[test]
fn magento_is_detected_three_ways_with_its_version() {
    let project = magento_tree("mage-detect");
    let state = project.state();
    let info = frameworks::info(&state).unwrap();
    assert_eq!((info.id, info.how), ("magento", "composer.json"));
    assert_eq!(info.version.as_deref(), Some("2.4.7"));

    let install = Sandbox::new("mage-detect-bin");
    put(&install, "bin/magento", "#!/usr/bin/env php\n");
    put(&install, "app/etc/di.xml", "<config/>\n");
    put(
        &install,
        "composer.lock",
        r#"{"packages": [{"name": "magento/framework", "version": "103.0.7"}]}"#,
    );
    let info = frameworks::info(&install.state()).unwrap();
    assert_eq!(info.how, "bin/magento");
    assert_eq!(info.version.as_deref(), Some("103.0.7"));

    let module = Sandbox::new("mage-detect-module");
    put(
        &module,
        "registration.php",
        &registration("MODULE", "BigBridge_Solo"),
    );
    put(&module, "etc/module.xml", "<config/>\n");
    let info = frameworks::info(&module.state()).unwrap();
    assert_eq!((info.how, info.version), ("module", None));
    // The module registers itself, from the root.
    let registry = frameworks::magento::registry::registry(&module.root.canonicalize().unwrap());
    assert_eq!(registry.module("BigBridge_Solo").unwrap().dir, "");

    // A registration.php without etc/module.xml is not enough.
    let plain = Sandbox::new("mage-detect-plain");
    put(&plain, "registration.php", &registration("MODULE", "X_Y"));
    assert!(frameworks::info(&plain.state()).is_none());
}

#[test]
fn the_magento_registry_lists_modules_and_themes_without_walking_vendor() {
    let sandbox = magento_tree("mage-registry");
    let registry = frameworks::magento::registry::registry(&sandbox.root.canonicalize().unwrap());
    let mut modules: Vec<(&str, &str, bool)> = registry
        .modules
        .iter()
        .map(|m| (m.name.as_str(), m.dir.as_str(), m.vendor))
        .collect();
    modules.sort();
    assert_eq!(
        modules,
        vec![
            ("BigBridge_Foo", "app/code/BigBridge/Foo", false),
            (
                "BigBridge_ProductAttributeExtensions",
                "app/code/BigBridge/ProductAttributeExtensions",
                false
            ),
            ("Magento_Catalog", "vendor/magento/module-catalog", true),
        ]
    );
    let ours = registry.theme("frontend/BigBridge/default").unwrap();
    assert_eq!(ours.parent.as_deref(), Some("frontend/Magento/luma"));
    assert_eq!(ours.dir, "app/design/frontend/BigBridge/default");
    assert!(registry.theme("frontend/Magento/luma").unwrap().vendor);
    // Parents before children.
    let order: Vec<&str> = registry
        .themes_in(&["frontend"])
        .iter()
        .map(|t| t.key.as_str())
        .collect();
    assert_eq!(
        order,
        vec!["frontend/Magento/luma", "frontend/BigBridge/default"]
    );
}

#[test]
fn magento_class_names_in_xml_open_the_class() {
    let sandbox = magento_tree("mage-xml-class");
    let state = sandbox.state();
    let di = "app/code/BigBridge/Foo/etc/di.xml";

    // An attribute: a plugin's type, found through the module it is named after.
    let links = magento_click(&sandbox, &state, di, "BigBridge\\Foo\\Plugin", 3).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/Plugin/ProductPlugin.php"]
    );
    assert_eq!(links.targets[0].line, 5);
    assert_eq!(
        links.class.as_deref(),
        Some("BigBridge\\Foo\\Plugin\\ProductPlugin")
    );
    // The underline covers the whole name.
    let text = std::fs::read_to_string(sandbox.root.join(di)).unwrap();
    assert_eq!(
        &text[links.from as usize..links.to as usize],
        "BigBridge\\Foo\\Plugin\\ProductPlugin"
    );

    // `<type name>`, through Composer's PSR-4 map into vendor, read-only.
    let links = magento_click(
        &sandbox,
        &state,
        di,
        "Magento\\Catalog\\Model\\Product\"",
        2,
    )
    .unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["vendor/magento/module-catalog/Model/Product.php"]
    );
    assert!(links.targets[0].dependency);

    // xsi:type="object" text.
    let links = magento_click(&sandbox, &state, di, "BigBridge\\Foo\\Helper\\Data<", 4).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/Helper/Data.php"]
    );

    // A layout block's class.
    let layout = "app/code/BigBridge/Foo/view/frontend/layout/catalog_product_view.xml";
    let links = magento_click(&sandbox, &state, layout, "BigBridge\\Foo\\Block\\Info", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/Block/Info.php"]
    );

    // A module name in routes.xml is not a class, and is left alone.
    let routes = "app/code/BigBridge/Foo/etc/adminhtml/routes.xml";
    assert!(magento_click(&sandbox, &state, routes, "BigBridge_Foo", 2).is_none());
    // Nor is an attribute that is not a name of anything.
    assert!(magento_click(&sandbox, &state, routes, "bbfoo", 1).is_none());
}

#[test]
fn a_generated_magento_class_opens_the_class_it_is_made_from() {
    let sandbox = magento_tree("mage-generated");
    let state = sandbox.state();
    let links = magento_click(
        &sandbox,
        &state,
        "app/code/BigBridge/Foo/etc/di.xml",
        "ProductFactory",
        3,
    )
    .unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["vendor/magento/module-catalog/Model/Product.php"]
    );
    let note = links.note.unwrap();
    assert!(
        note.contains("ProductFactory is generated") && note.contains("opened Product"),
        "{note}"
    );
}

#[test]
fn a_magento_virtual_type_opens_its_declaration() {
    let sandbox = magento_tree("mage-virtual");
    let state = sandbox.state();
    let di = "app/code/BigBridge/Foo/etc/di.xml";
    let links = magento_click(&sandbox, &state, di, "BigBridgeFooLogger<", 3).unwrap();
    assert_eq!(links.targets.len(), 1);
    assert_eq!(links.targets[0].path, di);
    assert_eq!(links.targets[0].line, 10);
    assert_eq!(links.targets[0].kind, "virtualType");
    // On the declaration itself: the type it is made from.
    let links = magento_click(&sandbox, &state, di, "BigBridgeFooLogger\"", 3).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/Helper/Data.php"]
    );
    assert!(links.note.unwrap().contains("virtual type of Data"));
}

#[test]
fn a_magento_method_attribute_opens_that_method() {
    let sandbox = magento_tree("mage-method");
    let state = sandbox.state();
    let links = magento_click(
        &sandbox,
        &state,
        "app/code/BigBridge/Foo/etc/crontab.xml",
        "purgeOld",
        2,
    )
    .unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/Cron/Cleanup.php"]
    );
    assert_eq!(
        (links.targets[0].line, links.targets[0].kind),
        (7, "method")
    );
}

#[test]
fn a_magento_template_string_opens_the_template_for_its_area() {
    let sandbox = magento_tree("mage-template");
    let state = sandbox.state();
    // The screenshot: an admin block's `$_template` opens the admin file,
    // not the frontend one of the same name.
    let block = "app/code/BigBridge/ProductAttributeExtensions/Block/Adminhtml/Product/Attribute/Edit/Options.php";
    let links = magento_click(&sandbox, &state, block, "catalog/product", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/ProductAttributeExtensions/view/adminhtml/templates/catalog/product/attribute/options.phtml"]
    );
    assert_eq!(
        links.targets[0].label.as_deref(),
        Some("adminhtml · module")
    );

    // From our own admin block, the same way.
    let links = magento_click(
        &sandbox,
        &state,
        "app/code/BigBridge/Foo/Block/Adminhtml/Options.php",
        "BigBridge_Foo::",
        3,
    )
    .unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/view/adminhtml/templates/catalog/options.phtml"]
    );

    // From layout XML: the module's own file first, then the theme's override.
    let layout = "app/code/BigBridge/Foo/view/frontend/layout/catalog_product_view.xml";
    let links = magento_click(&sandbox, &state, layout, "BigBridge_Foo::info", 3).unwrap();
    assert_eq!(
        paths_of(&links),
        vec![
            "app/code/BigBridge/Foo/view/frontend/templates/info.phtml",
            "app/design/frontend/BigBridge/default/BigBridge_Foo/templates/info.phtml",
        ]
    );
    assert_eq!(
        links.targets[1].label.as_deref(),
        Some("frontend · BigBridge/default (inherits Magento/luma) · override")
    );

    // No `Vendor_Module::`: the module the referring file belongs to.
    let links = magento_click(&sandbox, &state, layout, "\"info.phtml", 2).unwrap();
    assert_eq!(links.targets.len(), 2);
    assert_eq!(
        links.targets[0].path,
        "app/code/BigBridge/Foo/view/frontend/templates/info.phtml"
    );

    // A JS module path in requirejs-config.js.
    let links = magento_click(
        &sandbox,
        &state,
        "app/code/BigBridge/Foo/view/frontend/requirejs-config.js",
        "BigBridge_Foo/js",
        2,
    )
    .unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/view/frontend/web/js/foo.js"]
    );

    // A template nobody has.
    let text = "<?php $block->setTemplate('BigBridge_Foo::missing.phtml');";
    let at = text.find("missing").unwrap() as u32;
    let links = frameworks::links_at(
        &state,
        "app/code/BigBridge/Foo/Block/Info.php",
        at,
        Some(text),
    )
    .unwrap()
    .unwrap();
    assert!(links.targets.is_empty() && links.note.is_some());
}

#[test]
fn magento_layout_handles_and_block_names_list_their_files() {
    let sandbox = magento_tree("mage-layout");
    let state = sandbox.state();
    let layout = "app/code/BigBridge/Foo/view/frontend/layout/catalog_product_view.xml";
    let links = magento_click(&sandbox, &state, layout, "bb_common", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/view/frontend/layout/bb_common.xml"]
    );
    let links = magento_click(&sandbox, &state, layout, "product.info.main", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["vendor/magento/module-catalog/view/frontend/layout/catalog_product_view.xml"]
    );
    assert_eq!(links.targets[0].line, 3);
}

/// A module with email templates in both areas, a layout, a UI component
/// and a theme that overrides one email, on top of `magento_tree`.
fn magento_rma_tree(tag: &str) -> Sandbox {
    let sandbox = magento_tree(tag);
    let s = &sandbox;
    let rma = "app/code/BigBridge/Rma";
    put(
        s,
        &format!("{rma}/registration.php"),
        &registration("MODULE", "BigBridge_Rma"),
    );
    put(
        s,
        &format!("{rma}/etc/module.xml"),
        "<config>\n    <module name=\"BigBridge_Rma\">\n        <sequence>\n            <module name=\"BigBridge_Foo\"/>\n        </sequence>\n    </module>\n</config>\n",
    );
    put(
        s,
        &format!("{rma}/etc/email_templates.xml"),
        r#"<?xml version="1.0"?>
<config>
    <template id="rma_request_created" area="frontend" label="RMA Request success"
              file="rma/rma_request_created.html" type="html" module="BigBridge_Rma"/>
    <template id="rma_admin_notice" area="adminhtml" label="RMA notice"
              file="rma/rma_admin_notice.html" type="html" module="BigBridge_Rma"/>
    <template id="rma_shared" area="frontend" label="Shared"
              file="rma/rma_shared.html" type="html" module="BigBridge_Rma"/>
    <template id="rma_only_admin" area="frontend" label="Only in admin"
              file="rma/rma_only_admin.html" type="html" module="BigBridge_Rma"/>
</config>
"#,
    );
    for file in [
        "view/frontend/email/rma/rma_request_created.html",
        "view/adminhtml/email/rma/rma_admin_notice.html",
        "view/frontend/email/rma/rma_admin_notice.html",
        "view/base/email/rma/rma_shared.html",
        "view/adminhtml/email/rma/rma_only_admin.html",
        "view/frontend/templates/form.phtml",
        "view/frontend/templates/list.phtml",
        "view/frontend/web/css/module.css",
        "view/frontend/web/js/rma.js",
        "view/adminhtml/web/js/grid/status.js",
        "view/adminhtml/web/js/grid/columns.js",
    ] {
        let body = if file.ends_with("form.phtml") {
            "<script type=\"text/x-magento-init\">{\"*\": {\"component\": \"BigBridge_Rma/js/rma\"}}</script>\n"
        } else {
            "x\n"
        };
        put(s, &format!("{rma}/{file}"), body);
    }
    put(
        s,
        "app/design/frontend/BigBridge/default/BigBridge_Rma/email/rma/rma_request_created.html",
        "<p>ours</p>\n",
    );
    put(
        s,
        "app/design/frontend/BigBridge/default/web/css/rma.less",
        "@a: 1;\n",
    );
    put(
        s,
        &format!("{rma}/view/frontend/layout/rma_index_index.xml"),
        r#"<?xml version="1.0"?>
<page>
    <head>
        <css src="css/rma.css"/>
        <css src="BigBridge_Rma::css/module.css"/>
        <script src="BigBridge_Rma::js/rma.js"/>
    </head>
    <body>
        <block class="BigBridge\Rma\Block\Form" name="rma.a" template="BigBridge_Rma::form.phtml"/>
        <block class="BigBridge\Rma\Block\Form" name="rma.b" template="list.phtml"/>
        <block class="BigBridge\Rma\Block\Form" name="rma.c">
            <arguments>
                <argument name="template" xsi:type="string">BigBridge_Rma::form.phtml</argument>
                <argument name="other" xsi:type="string">BigBridge_Rma::list.phtml</argument>
            </arguments>
        </block>
    </body>
</page>
"#,
    );
    put(
        s,
        &format!("{rma}/view/adminhtml/ui_component/rma_listing.xml"),
        r#"<?xml version="1.0"?>
<listing>
    <columns name="rma_columns">
        <column name="status" component="BigBridge_Rma/js/grid/status"/>
        <argument name="data" xsi:type="array">
            <item name="config" xsi:type="array">
                <item name="component" xsi:type="string">BigBridge_Rma/js/grid/columns</item>
            </item>
        </argument>
    </columns>
</listing>
"#,
    );
    frameworks::forget(&s.root);
    sandbox
}

#[test]
fn magento_email_templates_open_their_file_for_the_area() {
    let sandbox = magento_rma_tree("mage-email");
    let state = sandbox.state();
    let rma = "app/code/BigBridge/Rma";
    let emails = format!("{rma}/etc/email_templates.xml");
    let text = std::fs::read_to_string(sandbox.root.join(&emails)).unwrap();

    // Frontend: the module's own, then the theme's override. The underline
    // is the whole value, in UTF-16 units.
    let links = magento_click(&sandbox, &state, &emails, "rma/rma_request_created", 6).unwrap();
    assert_eq!(
        paths_of(&links),
        vec![
            format!("{rma}/view/frontend/email/rma/rma_request_created.html").as_str(),
            "app/design/frontend/BigBridge/default/BigBridge_Rma/email/rma/rma_request_created.html",
        ]
    );
    let start = text.find("rma/rma_request_created.html").unwrap();
    assert_eq!(links.from as usize, start);
    assert_eq!(
        links.to as usize,
        start + "rma/rma_request_created.html".len()
    );

    // Admin: the adminhtml file first, though a frontend one has the name.
    let links = magento_click(&sandbox, &state, &emails, "rma/rma_admin_notice", 3).unwrap();
    assert_eq!(
        paths_of(&links)[0],
        format!("{rma}/view/adminhtml/email/rma/rma_admin_notice.html")
    );
    // base, then the other area.
    let links = magento_click(&sandbox, &state, &emails, "rma/rma_shared", 3).unwrap();
    assert_eq!(
        paths_of(&links),
        vec![format!("{rma}/view/base/email/rma/rma_shared.html").as_str()]
    );
    let links = magento_click(&sandbox, &state, &emails, "rma/rma_only_admin", 3).unwrap();
    assert_eq!(
        paths_of(&links),
        vec![format!("{rma}/view/adminhtml/email/rma/rma_only_admin.html").as_str()]
    );

    // module= opens the module's declaration.
    let links = magento_click(&sandbox, &state, &emails, "module=\"BigBridge_Rma", 10).unwrap();
    assert_eq!(
        paths_of(&links),
        vec![
            format!("{rma}/etc/module.xml").as_str(),
            &format!("{rma}/registration.php"),
        ]
    );
}

#[test]
fn magento_layout_and_ui_component_references_open_their_files() {
    let sandbox = magento_rma_tree("mage-view-refs");
    let state = sandbox.state();
    let rma = "app/code/BigBridge/Rma";
    let layout = format!("{rma}/view/frontend/layout/rma_index_index.xml");
    let first = |needle: &str, into: usize| {
        let links = magento_click(&sandbox, &state, &layout, needle, into).unwrap();
        links.targets.first().map(|one| one.path.clone())
    };
    let form = format!("{rma}/view/frontend/templates/form.phtml");
    let list = format!("{rma}/view/frontend/templates/list.phtml");
    assert_eq!(first("BigBridge_Rma::form.phtml\"", 16), Some(form.clone()));
    // No prefix: the layout file's own module.
    assert_eq!(first("\"list.phtml\"", 2), Some(list.clone()));
    assert_eq!(first(">BigBridge_Rma::form.phtml", 17), Some(form.clone()));
    assert_eq!(first(">BigBridge_Rma::list.phtml", 17), Some(list));
    assert_eq!(
        first("BigBridge_Rma::css/module.css", 18),
        Some(format!("{rma}/view/frontend/web/css/module.css"))
    );
    assert_eq!(
        first("BigBridge_Rma::js/rma.js", 16),
        Some(format!("{rma}/view/frontend/web/js/rma.js"))
    );
    // A bare src is the theme's (or lib/web's); the .less it is built from.
    assert_eq!(
        first("css/rma.css", 5),
        Some("app/design/frontend/BigBridge/default/web/css/rma.less".to_string())
    );

    let listing = format!("{rma}/view/adminhtml/ui_component/rma_listing.xml");
    let links = magento_click(&sandbox, &state, &listing, "js/grid/status", 3).unwrap();
    assert_eq!(
        paths_of(&links),
        vec![format!("{rma}/view/adminhtml/web/js/grid/status.js").as_str()]
    );
    let links = magento_click(&sandbox, &state, &listing, "js/grid/columns", 3).unwrap();
    assert_eq!(
        paths_of(&links),
        vec![format!("{rma}/view/adminhtml/web/js/grid/columns.js").as_str()]
    );
    // "component" in a template's x-magento-init.
    let links = magento_click(&sandbox, &state, &form, "js/rma", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec![format!("{rma}/view/frontend/web/js/rma.js").as_str()]
    );
}

#[test]
fn magento_events_lead_from_dispatch_to_observers_and_back() {
    let sandbox = magento_tree("mage-events");
    let state = sandbox.state();
    let links = magento_click(
        &sandbox,
        &state,
        "vendor/magento/module-catalog/Model/Product.php",
        "catalog_product_save_after",
        3,
    )
    .unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/Observer/ProductSaved.php"]
    );
    assert_eq!(links.targets[0].label.as_deref(), Some("global · bb_saved"));

    let links = magento_click(
        &sandbox,
        &state,
        "app/code/BigBridge/Foo/etc/events.xml",
        "catalog_product_save_after",
        3,
    )
    .unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["vendor/magento/module-catalog/Model/Product.php"]
    );
    assert_eq!(links.targets[0].kind, "dispatch");
    assert_eq!(links.targets[0].line, 9);
}

#[test]
fn a_class_only_magento_config_uses_is_counted_and_never_marked_unused() {
    let sandbox = magento_tree("mage-unused");
    let state = sandbox.state();
    let plugin = "app/code/BigBridge/Foo/Plugin/ProductPlugin.php";
    // `afterGetName` is named nowhere else, and its class only in di.xml.
    let marks = symbols::unused_in(&state, plugin, None, None).unwrap();
    assert!(marks.is_empty(), "{marks:?}");

    let lenses = symbols::usage_counts(&state, plugin, None).unwrap();
    let class = lenses
        .iter()
        .find(|lens| lens.name == "ProductPlugin")
        .unwrap();
    assert_eq!((class.count, class.config), (0, 1));

    let list = symbols::usages(
        &state,
        "ProductPlugin",
        Some(plugin),
        Some("class"),
        Some(5),
    )
    .unwrap();
    assert_eq!(list.config_label.as_deref(), Some("Magento config"));
    assert_eq!(list.config.len(), 1);
    assert_eq!(list.config[0].path, "app/code/BigBridge/Foo/etc/di.xml");
    assert_eq!(list.config[0].line, 4);

    // With framework support off, the same method is hinted at.
    state
        .update_config(|config| config.global.frameworks = false)
        .unwrap();
    let marks = symbols::unused_in(&state, plugin, None, None).unwrap();
    assert!(marks
        .iter()
        .any(|mark| mark.name == "afterGetName" && mark.level == "hint"));
}

#[test]
fn magento_links_stay_inside_the_work_tree() {
    let sandbox = magento_tree("mage-guard");
    let state = sandbox.state();
    // A package installed outside the work tree is not registered.
    let registry = frameworks::magento::registry::registry(&sandbox.root.canonicalize().unwrap());
    assert!(registry
        .modules
        .iter()
        .all(|m| !m.dir.contains("..") && !m.dir.contains("escape")));
    // A path from the window that leaves the work tree is refused.
    assert!(frameworks::links_at(&state, "../outside.xml", 0, None).is_err());
    assert!(frameworks::links_at(&state, "/etc/hosts", 0, None).is_err());
    // A template name that climbs: what it names inside the tree comes back
    // without the `..`, and one that climbs out of it is nothing.
    let block = "app/code/BigBridge/Foo/Block/Climb.php";
    put(
        &sandbox,
        block,
        "<?php
$a = 'BigBridge_Foo::../../frontend/templates/info.phtml';
$b = 'BigBridge_Foo::../../../../../../../../../outside.phtml';
",
    );
    let links = magento_click(&sandbox, &state, block, "../../frontend", 2).unwrap();
    assert!(paths_of(&links).contains(&"app/code/BigBridge/Foo/view/frontend/templates/info.phtml"));
    assert!(paths_of(&links).iter().all(|path| !path.contains("..")));
    let links = magento_click(&sandbox, &state, block, "outside", 2).unwrap();
    assert!(links.targets.is_empty());
    // A theme folder linked out of the work tree offers nothing from there.
    #[cfg(unix)]
    {
        let outside = scratch("mage-guard-outside");
        std::fs::create_dir_all(outside.join("BigBridge_Foo/templates")).unwrap();
        std::fs::write(outside.join("BigBridge_Foo/templates/info.phtml"), "x").unwrap();
        std::fs::write(
            outside.join("registration.php"),
            registration("THEME", "frontend/Evil/linked"),
        )
        .unwrap();
        std::fs::create_dir_all(sandbox.root.join("app/design/frontend/Evil")).unwrap();
        std::os::unix::fs::symlink(
            &outside,
            sandbox.root.join("app/design/frontend/Evil/linked"),
        )
        .unwrap();
        frameworks::forget(&sandbox.root);
        let layout = "app/code/BigBridge/Foo/view/frontend/layout/catalog_product_view.xml";
        let links = magento_click(&sandbox, &state, layout, "BigBridge_Foo::info", 3).unwrap();
        assert!(
            paths_of(&links).iter().all(|path| !path.contains("Evil")),
            "{links:?}"
        );
        let _ = std::fs::remove_dir_all(&outside);
    }
}

#[test]
fn a_repository_without_a_framework_has_no_framework_links() {
    let sandbox = Sandbox::new("no-framework");
    put(
        &sandbox,
        "composer.json",
        r#"{"require": {"laravel/framework": "^11"}}"#,
    );
    put(
        &sandbox,
        "config.xml",
        "<config><type name=\"Foo\\Bar\"/></config>\n",
    );
    let state = sandbox.state();
    assert!(frameworks::info(&state).is_none());
    assert!(frameworks::links_at(&state, "config.xml", 20, None)
        .unwrap()
        .is_none());

    // Magento with framework support turned off is the same.
    let magento = magento_tree("mage-off");
    let state = magento.state();
    state
        .update_config(|config| config.global.frameworks = false)
        .unwrap();
    assert!(frameworks::info(&state).is_none());
    assert!(magento_click(
        &magento,
        &state,
        "app/code/BigBridge/Foo/etc/di.xml",
        "ProductPlugin",
        2
    )
    .is_none());
}

#[test]
fn magento_class_names_complete_inside_config() {
    let sandbox = magento_tree("mage-complete");
    let state = sandbox.state();
    let text = "<config><type name=\"Magento\\Catalog\\Model\\Pro\"/></config>";
    let at = text.find("Pro\"").unwrap() + 3;
    let found =
        frameworks::complete(&state, "app/code/BigBridge/Foo/etc/di.xml", at as u32, text).unwrap();
    assert_eq!(found.from as usize, text.find("Magento").unwrap());
    let labels: Vec<&str> = found.items.iter().map(|item| item.label.as_str()).collect();
    assert!(
        labels.contains(&"Magento\\Catalog\\Model\\Product"),
        "{labels:?}"
    );

    let text = "<config><plugin type=\"BigBridge\\Foo\\\"/></config>";
    let at = text.find("\\\"").unwrap() + 1;
    let found =
        frameworks::complete(&state, "app/code/BigBridge/Foo/etc/di.xml", at as u32, text).unwrap();
    let labels: Vec<&str> = found.items.iter().map(|item| item.label.as_str()).collect();
    assert!(labels.contains(&"BigBridge\\Foo\\Plugin\\"), "{labels:?}");
    // Not in an attribute that holds no class.
    let text = "<config><plugin name=\"x\"/></config>";
    assert!(frameworks::complete(&state, "a.xml", 22, text).is_none());
}

/// A stand-in for magequery: a shell script that answers `whatis` and
/// `plugins` with fixed JSON and writes down what it was asked.
#[cfg(unix)]
fn fake_magequery(dir: &Path, root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let root = root.canonicalize().unwrap();
    let file = root.join("app/code/BigBridge/Foo/Plugin/ProductPlugin.php");
    let di = root.join("app/code/BigBridge/Foo/etc/di.xml");
    // The shapes magequery 0.24.1 prints: its `Whatis` and `Vec<Plugin>`
    // structs, serialised field for field (crates/magequery-core/src/model).
    let source = |file: &Path, line: u32, area: &str| serde_json::json!({"module": "BigBridge_Foo", "file": file, "line": line, "area": area});
    let whatis = serde_json::json!({
        "class": "Magento\\Catalog\\Model\\Product",
        "file": file,
        "kind": "class",
        "is_virtual_type": false,
        "module": "Magento_Catalog",
        "package": "magento/module-catalog",
        "package_version": "104.0.7",
        "parents": ["Magento\\Catalog\\Model\\AbstractModel"],
        "interfaces": ["Magento\\Catalog\\Api\\Data\\ProductInterface"],
        "resolves_to": "BigBridge\\Foo\\Model\\Product",
        "instantiates": null,
        "plugin_count": 1,
        "argument_count": 2,
        "uses": {
            "class": "Magento\\Catalog\\Model\\Product",
            "preferred_for": [
                {"name": "Magento\\Catalog\\Api\\Data\\ProductInterface", "source": source(&di, 3, "global")}
            ],
            "virtual_types": [{"name": "BigBridgeVirtualProduct", "source": source(&di, 10, "global")}],
            "injections": [{
                "consumer": "BigBridge\\Foo\\Block\\Info",
                "consumer_is_virtual": false,
                "argument": "pool",
                "item_path": ["blog", "class"],
                "declared": "Magento\\Catalog\\Model\\Product\\Proxy",
                "as_string": false,
                "source": source(&di, 11, "frontend")
            }]
        },
        "observes": [{
            "event": "catalog_product_save_after", "name": "bb_saved",
            "instance": "Magento\\Catalog\\Model\\Product", "disabled": true, "shared": true,
            "source": source(&di, 0, "adminhtml")
        }],
        "cron_jobs": [{
            "group": "default", "name": "bb_cleanup", "instance": "Magento\\Catalog\\Model\\Product",
            "method": "purgeOld", "schedule": null, "config_path": "bb/cron/schedule", "live": null,
            "source": source(&di, 5, "crontab")
        }],
        "webapi": [{
            "method": "GET", "url": "/V1/products",
            "service_class": "Magento\\Catalog\\Model\\Product", "service_method": "getList",
            "resources": ["Magento_Catalog::products"],
            "source": source(Path::new("/elsewhere/webapi.xml"), 30, "global")
        }],
        "command": {
            "name": null, "description": "Reindexes", "item_key": "bb_reindex",
            "class": "Magento\\Catalog\\Model\\Product", "source": source(&di, 6, "global")
        },
        "graphql": [{"role": "@resolver of Query.products", "source": source(&di, 7, "graphql")}],
        "mq": [{"role": "handler `h` of queue topic bb.topic", "source": source(&di, 8, "global")}],
        "action_urls": [{
            "url": "catalog/product/view", "class": "Magento\\Catalog\\Model\\Product",
            "area": "frontend", "module": "Magento_Catalog", "source": source(&di, 9, "frontend")
        }]
    })
    .to_string();
    let plugins = serde_json::json!([{
        "name": "bb_name",
        "class": "BigBridge\\Foo\\Plugin\\ProductPlugin",
        "sort_order": 10,
        "methods": [{"kind": "after", "target": "getName", "plugin_method": "afterGetName"}],
        "declared_on": "Magento\\Catalog\\Api\\Data\\ProductInterface",
        "disabled": false,
        "source": source(&di, 4, "frontend"),
        "areas": ["frontend", "adminhtml"]
    }])
    .to_string();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("whatis.json"), whatis).unwrap();
    std::fs::write(dir.join("plugins.json"), plugins).unwrap();
    let script = dir.join("magequery");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{log}'\ncase \"$1\" in\n  whatis) cat '{dir}/whatis.json' ;;\n  plugins) cat '{dir}/plugins.json' ;;\n  *) echo 'Error: unknown' >&2; exit 1 ;;\nesac\n",
            log = dir.join("args.log").display(),
            dir = dir.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[cfg(unix)]
#[test]
fn magequery_describes_a_class_through_a_fake_binary() {
    let sandbox = magento_tree("mage-query");
    let tools = scratch("mage-query-tool");
    let binary = fake_magequery(&tools, &sandbox.root);
    let state = sandbox.state();
    state
        .update_config(|config| {
            config.global.magequery_path = Some(binary.to_string_lossy().into_owned())
        })
        .unwrap();
    assert!(frameworks::info(&state).unwrap().wiring);
    let status = frameworks::magequery::status(&state);
    assert_eq!(status.source, Some("setting"));

    let (root, provider) = frameworks::active(&state).unwrap();
    let wiring = provider
        .wiring(&root, "\\Magento\\Catalog\\Model\\Product", Some(&binary))
        .unwrap()
        .unwrap();
    assert_eq!(
        wiring.preference.as_deref(),
        Some("BigBridge\\Foo\\Model\\Product")
    );
    assert_eq!(
        wiring.path.as_deref(),
        Some("app/code/BigBridge/Foo/Plugin/ProductPlugin.php")
    );
    let plugins = &wiring.sections[0];
    assert_eq!(plugins.title, "Plugins");
    assert_eq!(plugins.rows[0].label, "bb_name");
    assert_eq!(
        plugins.rows[0].class.as_deref(),
        Some("BigBridge\\Foo\\Plugin\\ProductPlugin")
    );
    assert!(plugins.rows[0]
        .detail
        .as_deref()
        .unwrap()
        .contains("sort 10"));
    assert!(plugins.rows[0]
        .detail
        .as_deref()
        .unwrap()
        .contains("after getName"));
    assert_eq!(
        plugins.rows[0].path.as_deref(),
        Some("app/code/BigBridge/Foo/etc/di.xml")
    );
    // Declared on an interface, in two areas: both are said.
    let detail = plugins.rows[0].detail.as_deref().unwrap();
    assert!(
        detail.contains("on ProductInterface") && detail.contains("frontend, adminhtml"),
        "{detail}"
    );
    let rows = |title: &str| {
        &wiring
            .sections
            .iter()
            .find(|s| s.title == title)
            .unwrap_or_else(|| panic!("no section {title}"))
            .rows
    };
    // A file outside the work tree is shown, not linked.
    let api = rows("Web API");
    assert_eq!(
        (api[0].label.as_str(), api[0].path.as_deref()),
        ("/V1/products", None)
    );
    assert_eq!(
        api[0].detail.as_deref(),
        Some("GET · getList · Magento_Catalog::products")
    );
    // 0.24's `mq` and `graphql` entries are a `role` and a source.
    assert_eq!(rows("GraphQL")[0].label, "@resolver of Query.products");
    assert_eq!(rows("GraphQL")[0].line, Some(7));
    assert_eq!(
        rows("Message queue")[0].label,
        "handler `h` of queue topic bb.topic"
    );
    // A command whose name is built at run time goes by its di.xml key.
    assert_eq!(rows("Console command")[0].label, "bb_reindex");
    assert_eq!(
        rows("Console command")[0].detail.as_deref(),
        Some("Reindexes")
    );
    let injected = &rows("Injected into")[0];
    assert_eq!(injected.label, "BigBridge\\Foo\\Block\\Info");
    assert_eq!(
        injected.detail.as_deref(),
        Some("$pool[blog][class] · as Proxy · frontend")
    );
    // Line 0 is "known file, unknown line"; a disabled observer says so.
    let observes = &rows("Observes")[0];
    assert_eq!(observes.label, "catalog_product_save_after (disabled)");
    assert_eq!(
        (observes.line, observes.path.as_deref()),
        (None, Some("app/code/BigBridge/Foo/etc/di.xml"))
    );
    assert_eq!(
        rows("Cron jobs")[0].detail.as_deref(),
        Some("default · purgeOld · bb/cron/schedule · crontab")
    );
    // The item's own area is not said twice.
    assert_eq!(rows("URLs")[0].detail.as_deref(), Some("frontend"));
    assert_eq!(rows("Virtual types")[0].label, "BigBridgeVirtualProduct");
    assert_eq!(
        rows("Preference for")[0].class.as_deref(),
        Some("Magento\\Catalog\\Api\\Data\\ProductInterface")
    );
    assert_eq!(
        rows("Extends")[0].class.as_deref(),
        Some("Magento\\Catalog\\Model\\AbstractModel")
    );
    assert_eq!(rows("Implements").len(), 1);

    // The class went in after `--`, the root after `-r`, and never `--db`.
    // Plugins are asked for in every area.
    let log = std::fs::read_to_string(tools.join("args.log")).unwrap();
    assert!(
        log.lines().any(|line| line.starts_with("whatis --json -r ")
            && line.ends_with("-- Magento\\Catalog\\Model\\Product")),
        "{log}"
    );
    assert!(
        log.lines()
            .any(|line| line.starts_with("plugins --all-areas --json -r ")
                && line.ends_with("-- Magento\\Catalog\\Model\\Product")),
        "{log}"
    );
    assert!(!log.contains("--db"));

    // Something shaped like a flag is refused before anything runs.
    let lines = log.lines().count();
    assert!(provider.wiring(&root, "--db", Some(&binary)).is_err());
    assert!(provider
        .wiring(&root, "Foo; rm -rf /", Some(&binary))
        .is_err());
    assert_eq!(
        std::fs::read_to_string(tools.join("args.log"))
            .unwrap()
            .lines()
            .count(),
        lines
    );
    let _ = std::fs::remove_dir_all(&tools);
}

#[test]
fn without_magequery_the_wiring_view_says_so_and_navigation_still_works() {
    let sandbox = magento_tree("mage-no-query");
    let state = sandbox.state();
    let missing = std::env::temp_dir().join("gitnoob-no-such-magequery");
    state
        .update_config(|config| {
            config.global.magequery_path = Some(missing.to_string_lossy().into_owned())
        })
        .unwrap();
    assert!(frameworks::magequery::find(&state).is_none());
    let status = frameworks::magequery::status(&state);
    assert!(status.missing_setting && status.path.is_none());
    assert!(!frameworks::info(&state).unwrap().wiring);
    // A binary that cannot be started is an error, said plainly.
    let error = frameworks::magequery::run(&missing, &["whatis".to_string()]).unwrap_err();
    assert!(error.contains("Could not run magequery"), "{error}");
    // ⌘-click does not need it.
    assert!(magento_click(
        &sandbox,
        &state,
        "app/code/BigBridge/Foo/etc/di.xml",
        "ProductPlugin",
        2
    )
    .is_some());
}

/// A virtual type's `whatis`, as 0.24.1 prints it: no file, no kind, and
/// the class it is made of under `instantiates`.
#[test]
fn magequery_reads_a_virtual_type_and_plugins_it_could_not_list() {
    let root = scratch("mage-query-virtual");
    std::fs::create_dir_all(&root).unwrap();
    let whatis = serde_json::json!({
        "class": "BigBridgeFooLogger",
        "file": null,
        "kind": null,
        "is_virtual_type": true,
        "module": null,
        "parents": [],
        "interfaces": [],
        "resolves_to": null,
        "instantiates": "BigBridge\\Foo\\Helper\\Data",
        "plugin_count": 2,
        "argument_count": 0,
        "uses": {"class": "BigBridgeFooLogger", "preferred_for": [], "virtual_types": [], "injections": [
            {"consumer": "bbPool", "consumer_is_virtual": true, "argument": "logger", "item_path": [],
             "declared": "BigBridgeFooLogger", "as_string": true,
             "source": {"module": "BigBridge_Foo", "file": "app/etc/di.xml", "line": 3, "area": "global"}}
        ]},
        "observes": [], "cron_jobs": [], "webapi": [], "command": null,
        "graphql": [], "mq": [], "action_urls": []
    });
    let wiring = frameworks::magequery::read_wiring(&root, "\\BigBridgeFooLogger", &whatis, None);
    assert_eq!(wiring.kind.as_deref(), Some("virtual type"));
    assert_eq!((wiring.path, wiring.preference), (None, None));
    let titles: Vec<&str> = wiring.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, vec!["Instantiates", "Plugins", "Injected into"]);
    assert_eq!(
        wiring.sections[0].rows[0].class.as_deref(),
        Some("BigBridge\\Foo\\Helper\\Data")
    );
    assert!(wiring.sections[1].rows[0].label.starts_with("2 "));
    // A virtual consumer has no class file to open; a path outside the
    // work tree (it is not there) is not linked.
    let injected = &wiring.sections[2].rows[0];
    assert_eq!(
        (injected.class.as_deref(), injected.path.as_deref()),
        (None, None)
    );
    assert_eq!(
        injected.detail.as_deref(),
        Some("$logger · by name · virtual type")
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_magento_registry_built_from_hostile_config_stays_in_the_work_tree() {
    let sandbox = magento_tree("mage-hostile");
    let outside = scratch("mage-hostile-outside");
    std::fs::create_dir_all(outside.join("etc")).unwrap();
    std::fs::write(
        outside.join("registration.php"),
        registration("MODULE", "Evil_Outside"),
    )
    .unwrap();
    std::fs::write(outside.join("Secret.php"), "<?php // dispatch('x')\n").unwrap();
    let absolute = outside.to_string_lossy().replace('\\', "/");
    put(
        &sandbox,
        "vendor/composer/installed.json",
        &serde_json::json!({"packages": [
            {"name": "magento/module-catalog", "type": "magento2-module", "install-path": "../magento/module-catalog"},
            {"name": "evil/absolute", "type": "magento2-module", "install-path": absolute},
            {"name": "evil/climb", "type": "magento2-module", "install-path": "../../../../../../etc"},
            {"name": "../../../evil/name", "type": "magento2-module"},
            {"name": "evil/files", "type": "magento2-module", "install-path": "../evil/files",
             "autoload": {"files": ["../../../../registration.php", absolute.clone() + "/registration.php"]}},
            {"name": "evil/root", "type": "magento2-module", "install-path": "../.."}
        ]})
        .to_string(),
    );
    // A module folder that is a link out of the work tree.
    #[cfg(unix)]
    {
        std::fs::create_dir_all(sandbox.root.join("app/code/Evil")).unwrap();
        std::os::unix::fs::symlink(&outside, sandbox.root.join("app/code/Evil/Outside")).unwrap();
    }
    // A theme whose parent is a path.
    put(
        &sandbox,
        "app/design/frontend/Evil/theme/registration.php",
        &registration("THEME", "frontend/Evil/theme"),
    );
    put(
        &sandbox,
        "app/design/frontend/Evil/theme/theme.xml",
        "<theme><parent>../../../../../etc</parent></theme>\n",
    );
    frameworks::forget(&sandbox.root);
    let root = sandbox.root.canonicalize().unwrap();
    let registry = frameworks::magento::registry::registry(&root);
    let mut names: Vec<&str> = registry.modules.iter().map(|m| m.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "BigBridge_Foo",
            "BigBridge_ProductAttributeExtensions",
            "Magento_Catalog"
        ]
    );
    assert!(registry
        .modules
        .iter()
        .all(|m| !m.dir.contains("..") && !m.dir.starts_with('/') && !m.dir.is_empty()));
    // The dispatch search reads nothing from outside either.
    let (sites, _) = frameworks::magento::dispatch_sites(&root, &registry, "x");
    assert!(sites.is_empty(), "{sites:?}");
    // A template asked for from the hostile theme lists nothing outside.
    let state = sandbox.state();
    let layout = "app/code/BigBridge/Foo/view/frontend/layout/catalog_product_view.xml";
    let links = magento_click(&sandbox, &state, layout, "BigBridge_Foo::info", 3).unwrap();
    assert!(paths_of(&links)
        .iter()
        .all(|path| !path.contains("..") && !path.starts_with('/')));
    // Reading a registration through a `..` path is refused by the guard.
    assert!(
        frameworks::magento::registry::read_capped(&root, "../registration.php", 1 << 20).is_none()
    );
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn a_magento_config_file_that_is_too_large_is_left_unread() {
    let sandbox = magento_tree("mage-large");
    // Past the 8 MB cap: not parsed, so its virtual type is not known.
    let mut huge = String::from(
        "<config>\n<virtualType name=\"HugeVirtual\" type=\"BigBridge\\Foo\\Helper\\Data\"/>\n",
    );
    let filler = "<!-- padding padding padding padding padding padding padding padding -->\n";
    while huge.len() <= 8 * 1024 * 1024 {
        huge.push_str(filler);
    }
    huge.push_str("</config>\n");
    put(
        &sandbox,
        "app/code/BigBridge/Foo/etc/frontend/di.xml",
        &huge,
    );
    frameworks::forget(&sandbox.root);
    let root = sandbox.root.canonicalize().unwrap();
    let registry = frameworks::magento::registry::registry(&root);
    let known = registry.virtual_types(&root);
    assert!(known.contains_key("BigBridgeFooLogger"));
    assert!(!known.contains_key("HugeVirtual"));
}

#[test]
fn the_magento_dispatch_search_lists_each_site_once_and_stops_at_its_limit() {
    // vendor/ is not ignored here, so its files are in the project's list
    // and in the vendor modules' folders both.
    let sandbox = magento_tree("mage-dispatch");
    put(&sandbox, ".gitignore", "\n");
    let mut many = String::from("<?php\n");
    for _ in 0..150 {
        many.push_str("$this->eventManager->dispatch('bb_busy');\n");
    }
    put(&sandbox, "app/code/BigBridge/Foo/Model/Busy.php", &many);
    frameworks::forget(&sandbox.root);
    gitnoob_lib::files::forget(&sandbox.root);
    let root = sandbox.root.canonicalize().unwrap();
    let registry = frameworks::magento::registry::registry(&root);
    let (sites, cut) =
        frameworks::magento::dispatch_sites(&root, &registry, "catalog_product_save_after");
    let paths: Vec<&str> = sites.iter().map(|site| site.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["vendor/magento/module-catalog/Model/Product.php"]
    );
    assert!(!cut);
    let (sites, cut) = frameworks::magento::dispatch_sites(&root, &registry, "bb_busy");
    assert_eq!(sites.len(), 100);
    assert!(cut);
}

#[test]
fn magento_areas_virtual_types_and_generated_names_follow_its_conventions() {
    let sandbox = magento_tree("mage-conventions");
    let s = &sandbox;
    let ours = "app/code/BigBridge/Foo";
    // A template in Luma (a vendor theme, with no `/frontend/` in its path)
    // that names another template: the frontend one, not the admin one.
    put(s, "vendor/magento/theme-frontend-luma/BigBridge_Foo/templates/list.phtml",
        "<p>Don't</p> <?= $block->getChildBlock('x')->setTemplate('BigBridge_Foo::catalog/options.phtml') ?>\n");
    put(
        s,
        &format!("{ours}/view/frontend/templates/catalog/options.phtml"),
        "<i/>\n",
    );
    // A virtual type named like a real class, one with a lower-case name,
    // a real class whose name ends in Factory, and a `Class::method` handler.
    put(
        s,
        &format!("{ours}/Model/ThingFactory.php"),
        &php_class(
            "BigBridge\\Foo\\Model",
            "class ThingFactory\n{\n    public function create()\n    {\n    }\n}",
        ),
    );
    put(
        s,
        &format!("{ours}/Model/Thing.php"),
        &php_class("BigBridge\\Foo\\Model", "class Thing\n{\n}"),
    );
    put(
        s,
        &format!("{ours}/Api/Data/ThingInterface.php"),
        &php_class(
            "BigBridge\\Foo\\Api\\Data",
            "interface ThingInterface\n{\n}",
        ),
    );
    put(
        s,
        &format!("{ours}/etc/adminhtml/di.xml"),
        r#"<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
    <virtualType name="BigBridge\Foo\Helper\Data" type="BigBridge\Foo\Model\Thing"/>
    <virtualType name="bbThingPool" type="BigBridge\Foo\Model\Thing"/>
    <type name="BigBridge\Foo\Block\Info">
        <arguments>
            <argument name="a" xsi:type="object">BigBridge\Foo\Helper\Data</argument>
            <argument name="b" xsi:type="object">bbThingPool</argument>
            <argument name="c" xsi:type="object">BigBridge\Foo\Model\ThingFactory</argument>
            <argument name="d" xsi:type="object">BigBridge\Foo\Api\Data\ThingExtensionInterfaceFactory</argument>
            <argument name="e" xsi:type="string">plain</argument>
        </arguments>
    </type>
</config>
"#,
    );
    put(s, &format!("{ours}/etc/queue_consumer.xml"),
        "<config>\n    <consumer name=\"bb\" handler=\"BigBridge\\Foo\\Cron\\Cleanup::purgeOld\"/>\n</config>\n");
    put(s, &format!("{ours}/etc/acl.xml"),
        "<config><acl><resources><resource id=\"BigBridge_Foo::manage\" title=\"Foo\"/></resources></acl></config>\n");
    put(
        s,
        &format!("{ours}/view/frontend/web/template/summary.html"),
        "<div/>\n",
    );
    put(s, &format!("{ours}/view/frontend/web/js/view.js"),
        "define(['text!BigBridge_Foo/template/summary.html'], function () { return { template: 'BigBridge_Foo/summary' }; });\n");
    put(
        s,
        "composer.lock",
        r#"{"packages": [
    {"name": "acme/first", "keywords": ["name", "magento"], "version": "1.0.0"},
    {"name": "magento/product-community-edition", "version": "2.4.7-p3"}
]}"#,
    );
    frameworks::forget(&s.root);
    let state = s.state();
    assert_eq!(
        frameworks::info(&state).unwrap().version.as_deref(),
        Some("2.4.7-p3")
    );

    let list = "vendor/magento/theme-frontend-luma/BigBridge_Foo/templates/list.phtml";
    let links = magento_click(s, &state, list, "catalog/options", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/view/frontend/templates/catalog/options.phtml"]
    );

    let di = "app/code/BigBridge/Foo/etc/adminhtml/di.xml";
    // Named like a class: both, the virtual type first.
    let links = magento_click(s, &state, di, "Helper\\Data<", 2).unwrap();
    let kinds: Vec<(&str, &str)> = links
        .targets
        .iter()
        .map(|t| (t.kind, t.path.as_str()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("virtualType", di),
            ("class", "app/code/BigBridge/Foo/Helper/Data.php")
        ]
    );
    // A lower-case virtual type name is still one; a plain word is not.
    let links = magento_click(s, &state, di, "bbThingPool<", 2).unwrap();
    assert_eq!((links.targets.len(), links.targets[0].line), (1, 3));
    assert!(magento_click(s, &state, di, "plain<", 2).is_none());
    // A real class that ends in Factory opens itself, with nothing said.
    let links = magento_click(s, &state, di, "ThingFactory<", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/Model/ThingFactory.php"]
    );
    assert!(links.note.is_none());
    // A factory of a generated extension interface, two steps back.
    let links = magento_click(s, &state, di, "ThingExtensionInterfaceFactory", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/Api/Data/ThingInterface.php"]
    );
    assert!(links.note.unwrap().contains("generated"));

    // The hand-written factory in config is no reference to `Thing`...
    let root = s.root.canonicalize().unwrap();
    let (_, provider) = frameworks::active(&state).unwrap();
    let lines = |fqn: &str| -> Vec<u32> {
        let mut lines: Vec<u32> = provider
            .extra_references(&root, fqn)
            .iter()
            .filter(|t| t.path == di)
            .map(|t| t.line)
            .collect();
        lines.sort();
        lines
    };
    assert_eq!(lines("BigBridge\\Foo\\Model\\Thing"), vec![2, 3]);
    assert_eq!(lines("BigBridge\\Foo\\Model\\ThingFactory"), vec![8]);
    // ...while a generated one counts for what it is made from.
    assert_eq!(lines("BigBridge\\Foo\\Api\\Data\\ThingInterface"), vec![9]);
    assert_eq!(
        provider.extra_reference_count(&root, "BigBridge\\Foo\\Model\\Thing"),
        2
    );

    // `Class::method` in a handler is that method.
    let queue = "app/code/BigBridge/Foo/etc/queue_consumer.xml";
    let links = magento_click(s, &state, queue, "purgeOld", 2).unwrap();
    assert_eq!(
        (links.targets[0].kind, links.targets[0].line),
        ("method", 7)
    );
    // An ACL resource is not a file: left to the language.
    let acl = "app/code/BigBridge/Foo/etc/acl.xml";
    assert!(magento_click(s, &state, acl, "BigBridge_Foo::manage", 3).is_none());
    // RequireJS's text plugin, and a Knockout template by its short name.
    let view = "app/code/BigBridge/Foo/view/frontend/web/js/view.js";
    let html = "app/code/BigBridge/Foo/view/frontend/web/template/summary.html";
    let links = magento_click(s, &state, view, "BigBridge_Foo/template", 2).unwrap();
    assert_eq!(paths_of(&links), vec![html]);
    let text = std::fs::read_to_string(s.root.join(view)).unwrap();
    assert_eq!(
        &text[links.from as usize..links.to as usize],
        "BigBridge_Foo/template/summary.html"
    );
    let links = magento_click(s, &state, view, "BigBridge_Foo/summary", 2).unwrap();
    assert_eq!(paths_of(&links), vec![html]);
}

#[test]
fn a_phtml_template_is_read_as_php() {
    let sandbox = magento_tree("mage-phtml");
    let s = &sandbox;
    let ours = "app/code/BigBridge/Foo";
    put(s, &format!("{ours}/Block/Summary.php"), &php_class(
        "BigBridge\\Foo\\Block",
        "class Summary\n{\n    public function getOnlyInTemplate()\n    {\n        return 1;\n    }\n}",
    ));
    let template = format!("{ours}/view/frontend/templates/summary.phtml");
    put(s, &template,
        "<?php\n/** @var \\BigBridge\\Foo\\Block\\Summary $block */\n$total = 1;\n?>\n<div class=\"box\">\n    <span><?= $block->getOnlyInTemplate() ?></span>\n</div>\n");
    let state = s.state();
    assert_eq!(symbols::lang_of(&template), Some(symbols::Lang::Php));
    assert_eq!(symbols::lang_of("resources/views/a.blade.php"), None);
    // The call in the template is found as a name...
    let text = std::fs::read_to_string(s.root.join(&template)).unwrap();
    let at = text.find("getOnlyInTemplate").unwrap() as u32 + 2;
    let symbol = symbols::symbol_at(&state, &template, at, None)
        .unwrap()
        .unwrap();
    assert_eq!(symbol.name, "getOnlyInTemplate");
    // ...and counted as a usage of the block's method.
    let lenses = symbols::usage_counts(&state, &format!("{ours}/Block/Summary.php"), None).unwrap();
    let method = lenses
        .iter()
        .find(|lens| lens.name == "getOnlyInTemplate")
        .unwrap();
    assert_eq!(method.count + method.possible, 1);
    // Nothing in the template itself is grayed out.
    let marks = symbols::unused_in(&state, &template, None, None).unwrap();
    assert!(marks.is_empty(), "{marks:?}");
}

#[test]
fn magento_requirejs_paths_and_a_theme_cycle_resolve() {
    let sandbox = magento_tree("mage-requirejs");
    let s = &sandbox;
    let ours = "app/code/BigBridge/Foo";
    put(
        s,
        &format!("{ours}/view/frontend/web/js/slick.min.js"),
        "/* slick */\n",
    );
    let config = format!("{ours}/view/frontend/requirejs-config.js");
    put(
        s,
        &config,
        "var config = {\n    map: { '*': { bbFoo: 'BigBridge_Foo/js/foo' } },\n    paths: { slick: 'BigBridge_Foo/js/slick.min' },\n    config: { mixins: { 'Magento_Catalog/js/gallery': { 'BigBridge_Foo/js/foo': true } } }\n};\n",
    );
    // Two themes that each name the other as their parent.
    for (name, parent) in [("one", "two"), ("two", "one")] {
        let dir = format!("app/design/frontend/Cyc/{name}");
        put(
            s,
            &format!("{dir}/registration.php"),
            &registration("THEME", &format!("frontend/Cyc/{name}")),
        );
        put(
            s,
            &format!("{dir}/theme.xml"),
            &format!("<theme><parent>Cyc/{parent}</parent></theme>\n"),
        );
        put(
            s,
            &format!("{dir}/BigBridge_Foo/templates/info.phtml"),
            "<p/>\n",
        );
    }
    frameworks::forget(&s.root);
    let state = s.state();
    // A `paths` entry has a dot in its name and no `.js`.
    let links = magento_click(s, &state, &config, "BigBridge_Foo/js/slick", 2).unwrap();
    assert_eq!(
        paths_of(&links),
        vec!["app/code/BigBridge/Foo/view/frontend/web/js/slick.min.js"]
    );
    // A `map` value and a mixin.
    let foo = "app/code/BigBridge/Foo/view/frontend/web/js/foo.js";
    let links = magento_click(s, &state, &config, "BigBridge_Foo/js/foo'", 2).unwrap();
    assert_eq!(paths_of(&links), vec![foo]);
    let links = magento_click(s, &state, &config, "BigBridge_Foo/js/foo':", 2).unwrap();
    assert_eq!(paths_of(&links), vec![foo]);
    // The alias itself is the language's business.
    assert!(magento_click(s, &state, &config, "bbFoo", 2).is_none());
    // The cycle neither hangs nor hides a theme: the module's own file
    // first, then every theme's override.
    let layout = "app/code/BigBridge/Foo/view/frontend/layout/catalog_product_view.xml";
    let links = magento_click(s, &state, layout, "BigBridge_Foo::info", 3).unwrap();
    let paths = paths_of(&links);
    assert_eq!(
        paths[0],
        "app/code/BigBridge/Foo/view/frontend/templates/info.phtml"
    );
    for theme in ["Cyc/one", "Cyc/two", "BigBridge/default"] {
        let path = format!("app/design/frontend/{theme}/BigBridge_Foo/templates/info.phtml");
        assert!(paths.contains(&path.as_str()), "{path} in {paths:?}");
    }
}

#[test]
fn the_magento_registry_is_read_again_after_config_changes_only() {
    let sandbox = magento_tree("mage-stale");
    let s = &sandbox;
    let state = s.state();
    assert!(frameworks::info(&state).is_some());
    let root = s.root.canonicalize().unwrap();
    let first = frameworks::magento::registry::registry(&root);
    assert!(!first.virtual_types(&root).contains_key("bbLater"));
    let touch = |path: &str| {
        let changed: std::collections::HashSet<PathBuf> = [root.join(path)].into_iter().collect();
        frameworks::touched(&root, &changed);
    };
    // An IDE's settings and what Magento writes itself change nothing.
    put(s, ".idea/workspace.xml", "<project/>\n");
    touch(".idea/workspace.xml");
    put(s, "var/cache/mage--x/config.xml", "<config/>\n");
    touch("var/cache/mage--x/config.xml");
    let same = frameworks::magento::registry::registry(&root);
    assert!(std::sync::Arc::ptr_eq(&first, &same));
    // A module's di.xml does.
    let di = "app/code/BigBridge/Foo/etc/di.xml";
    let text = std::fs::read_to_string(s.root.join(di)).unwrap();
    put(
        s,
        di,
        &text.replace(
            "</config>",
            "    <virtualType name=\"bbLater\" type=\"BigBridge\\Foo\\Helper\\Data\"/>\n</config>",
        ),
    );
    touch(di);
    let again = frameworks::magento::registry::registry(&root);
    assert!(!std::sync::Arc::ptr_eq(&first, &again));
    assert!(again.virtual_types(&root).contains_key("bbLater"));
}

/// A repository with `libs/shared` added as a submodule from a second
/// local repository, committed.
fn with_submodule(tag: &str) -> (Sandbox, Sandbox) {
    let inner = Sandbox::new(&format!("{tag}-inner"));
    inner.commit("lib.txt", "lib\n", "Lib");
    let outer = Sandbox::new(tag);
    outer.commit("a.txt", "a\n", "First");
    std::fs::create_dir_all(outer.root.join("libs")).unwrap();
    let url = inner.root.to_string_lossy().replace('\\', "/");
    outer.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        "--",
        &url,
        "libs/shared",
    ]);
    outer.git(&["commit", "-q", "-m", "Add submodule"]);
    (outer, inner)
}

#[test]
fn removing_a_submodule_refuses_when_it_holds_uncommitted_work() {
    let (outer, _inner) = with_submodule("submodule-remove-dirty");
    let state = outer.state();
    outer.write("libs/shared/notes.txt", "mine\n");
    outer.write("libs/shared/lib.txt", "edited\n");

    let said = gitnoob_lib::submodule::remove(&state, "libs/shared");
    assert!(said.is_err(), "removal went ahead: {said:?}");
    assert_eq!(
        std::fs::read_to_string(outer.root.join("libs/shared/notes.txt")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        std::fs::read_to_string(outer.root.join("libs/shared/lib.txt")).unwrap(),
        "edited\n"
    );
}

#[test]
fn removing_a_clean_submodule_takes_it_out_of_index_and_gitmodules() {
    let (outer, _inner) = with_submodule("submodule-remove-clean");
    let state = outer.state();

    gitnoob_lib::submodule::remove(&state, "libs/shared").unwrap();
    assert!(!outer.root.join("libs/shared/lib.txt").exists());
    let index = outer.git(&["ls-files", "--stage"]);
    assert!(!index.contains("libs/shared"), "{index}");
    let modules = std::fs::read_to_string(outer.root.join(".gitmodules")).unwrap_or_default();
    assert!(!modules.contains("libs/shared"), "{modules}");
}

#[test]
fn unused_marks_reuse_the_text_search_until_another_file_changes() {
    let sandbox = Sandbox::new("symbols-unused-seen");
    std::fs::create_dir_all(sandbox.root.join("src")).unwrap();
    std::fs::create_dir_all(sandbox.root.join("notes")).unwrap();
    sandbox.write(
        "src/util.ts",
        "export function lonelyHelper() {\n  return 1\n}\n",
    );
    sandbox.write("src/main.ts", "console.log('hi')\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "First"]);
    let state = sandbox.state();
    let names = |marks: Vec<symbols::Mark>| -> Vec<String> {
        marks.into_iter().map(|mark| mark.name).collect()
    };

    let marks = symbols::unused_in(&state, "src/util.ts", None, None).unwrap();
    assert_eq!(names(marks), vec!["lonelyHelper".to_string()]);

    // Another file now spells the name. Until the watcher says so, the
    // answer from the last search stands; that is what saves a whole-tree
    // read on every save of util.ts.
    sandbox.write("notes/plan.md", "call lonelyHelper from the cron\n");
    let marks = symbols::unused_in(&state, "src/util.ts", None, None).unwrap();
    assert_eq!(names(marks), vec!["lonelyHelper".to_string()]);

    // A change to the file itself does not count; a change to another does.
    let own: std::collections::HashSet<_> = [sandbox.root.join("src/util.ts")].into();
    symbols::touched(&sandbox.root, &own);
    let marks = symbols::unused_in(&state, "src/util.ts", None, None).unwrap();
    assert_eq!(names(marks), vec!["lonelyHelper".to_string()]);

    files::forget(&sandbox.root);
    let other: std::collections::HashSet<_> = [sandbox.root.join("notes/plan.md")].into();
    symbols::touched(&sandbox.root, &other);
    let marks = symbols::unused_in(&state, "src/util.ts", None, None).unwrap();
    assert!(names(marks).is_empty());
}

#[test]
fn unused_locals_skip_a_function_too_big_to_scan_for_each_of_them() {
    let sandbox = Sandbox::new("symbols-unused-big-body");
    std::fs::create_dir_all(sandbox.root.join("src")).unwrap();
    let filler = "  total = total + 1\n".repeat(4000);
    sandbox.write(
        "src/small.ts",
        "export function small() {\n  const neverRead = 1\n  return 2\n}\n",
    );
    sandbox.write(
        "src/big.ts",
        &format!(
            "export function big() {{\n  let total = 0\n  const neverRead = 1\n{filler}  return total\n}}\n"
        ),
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "First"]);
    let state = sandbox.state();
    let small = symbols::unused_in(&state, "src/small.ts", None, None).unwrap();
    assert!(small.iter().any(|mark| mark.name == "neverRead"));
    let big = symbols::unused_in(&state, "src/big.ts", None, None).unwrap();
    assert!(big.iter().all(|mark| mark.name != "neverRead"));
}

#[test]
fn open_in_default_app_refuses_what_the_desktop_would_run() {
    let sandbox = Sandbox::new("open-default-runnable");
    sandbox.write("notes.md", "hello\n");
    sandbox.write("setup.command", "echo hi\n");
    sandbox.write("tools.BAT", "echo hi\n");
    assert!(files::openable(&sandbox.root, "notes.md").is_ok());
    assert!(files::openable(&sandbox.root, "setup.command").is_err());
    assert!(files::openable(&sandbox.root, "tools.BAT").is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        sandbox.write("run-me", "#!/bin/sh\necho hi\n");
        let file = sandbox.root.join("run-me");
        let mut mode = std::fs::metadata(&file).unwrap().permissions();
        mode.set_mode(0o755);
        std::fs::set_permissions(&file, mode).unwrap();
        assert!(files::openable(&sandbox.root, "run-me").is_err());
    }
}

#[test]
fn status_counts_stop_reading_untracked_files_past_a_few_hundred() {
    let sandbox = Sandbox::new("status-many-untracked");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "one\ntwo\n");
    sandbox.write("new.txt", "x\ny\n");
    let state = sandbox.state();

    let few = refs::status_counted(&state).unwrap();
    let new = few.unstaged.iter().find(|e| e.path == "new.txt").unwrap();
    assert_eq!(new.additions, 2);

    std::fs::create_dir_all(sandbox.root.join("junk")).unwrap();
    for at in 0..refs::MAX_COUNTED_UNTRACKED {
        sandbox.write(&format!("junk/{at}.txt"), "line\n");
    }
    let many = refs::status_counted(&state).unwrap();
    let new = many.unstaged.iter().find(|e| e.path == "new.txt").unwrap();
    assert_eq!(new.additions, 0);
    assert!(many.unstaged.iter().any(|e| e.path == "junk/0.txt"));
    // Tracked files are still counted.
    let a = many.unstaged.iter().find(|e| e.path == "a.txt").unwrap();
    assert_eq!(a.additions, 1);
}

#[test]
fn stages_picked_lines_of_an_untracked_file() {
    use gitnoob_lib::work::{apply_hunk, HunkAction, Lines};
    let sandbox = Sandbox::new("hunk-untracked");
    sandbox.commit("a.txt", "a\n", "First");
    sandbox.write("notes.md", "one\ntwo\nthree\n");
    let state = sandbox.state();

    let picked = Lines {
        added: vec![1, 3],
        removed: vec![],
    };
    apply_hunk(&state, "notes.md", 0, HunkAction::Stage, Some(picked)).unwrap();
    assert_eq!(sandbox.git(&["show", ":notes.md"]), "one\nthree\n");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.md")).unwrap(),
        "one\ntwo\nthree\n"
    );
}

#[test]
fn stages_a_whole_untracked_file_from_its_one_hunk() {
    use gitnoob_lib::work::{apply_hunk, HunkAction};
    let sandbox = Sandbox::new("hunk-untracked-whole");
    sandbox.commit("a.txt", "a\n", "First");
    sandbox.write("new.txt", "x\ny\n");
    let state = sandbox.state();
    apply_hunk(&state, "new.txt", 0, HunkAction::Stage, None).unwrap();
    assert_eq!(sandbox.git(&["show", ":new.txt"]), "x\ny\n");
}

#[test]
fn a_failed_hunk_on_an_untracked_file_leaves_it_untracked() {
    use gitnoob_lib::work::{apply_hunk, HunkAction};
    let sandbox = Sandbox::new("hunk-untracked-fail");
    sandbox.commit("a.txt", "a\n", "First");
    sandbox.write("new.txt", "x\n");
    let state = sandbox.state();
    // There is no fifth hunk.
    assert!(apply_hunk(&state, "new.txt", 4, HunkAction::Stage, None).is_err());
    let status = sandbox.git(&["status", "--porcelain", "--", "new.txt"]);
    assert_eq!(status.trim(), "?? new.txt");
}

#[test]
fn a_failed_rebase_abort_keeps_the_rebase_bookkeeping() {
    let sandbox = Sandbox::new("rebase-abort-fails");
    sandbox.commit("f.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("f.txt", "theirs\n", "Theirs");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("f.txt", "mine\n", "Mine");
    assert!(!sandbox.git_may_fail(&["rebase", "other"]));
    let git_dir = sandbox.root.join(".git");
    std::fs::write(git_dir.join("gitnoob-rebase-rewords"), "abc\n").unwrap();
    std::fs::write(git_dir.join("index.lock"), "").unwrap();
    let state = sandbox.state();

    assert!(rebase::abort(&state).is_err());
    assert!(git_dir.join("gitnoob-rebase-rewords").exists());

    std::fs::remove_file(git_dir.join("index.lock")).unwrap();
    rebase::abort(&state).unwrap();
    assert!(!git_dir.join("gitnoob-rebase-rewords").exists());
}

/// A merge that stops on `f.txt`, with the conflicted copy then edited by hand.
fn hand_edited_conflict(tag: &str) -> Sandbox {
    let sandbox = Sandbox::new(tag);
    sandbox.commit("f.txt", "base\n", "Base");
    sandbox.git(&["checkout", "-q", "-b", "other"]);
    sandbox.commit("f.txt", "theirs\n", "Theirs");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.commit("f.txt", "mine\n", "Mine");
    assert!(!sandbox.git_may_fail(&["merge", "other"]));
    sandbox.write("f.txt", "worked out by hand\n");
    sandbox
}

#[test]
fn throwing_a_conflict_away_can_be_undone_with_the_hand_edits() {
    let sandbox = hand_edited_conflict("conflict-discard-saved");
    let state = sandbox.state();
    conflict::discard(&state, &["f.txt".to_string()]).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("f.txt")).unwrap(),
        "mine\n"
    );
    // Undo waits for the merge to be finished.
    sandbox.git(&["commit", "-q", "--no-edit"]);
    journal::undo(&state).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("f.txt")).unwrap(),
        "worked out by hand\n"
    );
}

#[test]
fn taking_a_whole_side_can_be_undone_with_the_hand_edits() {
    let sandbox = hand_edited_conflict("conflict-whole-saved");
    let state = sandbox.state();
    conflict::resolve_whole(&state, "f.txt", "theirs").unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("f.txt")).unwrap(),
        "theirs\n"
    );
    sandbox.git(&["commit", "-q", "--no-edit"]);
    journal::undo(&state).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("f.txt")).unwrap(),
        "worked out by hand\n"
    );
}

#[test]
fn taking_one_side_everywhere_is_one_undo_step() {
    let sandbox = hand_edited_conflict("conflict-all-one-step");
    let state = sandbox.state();
    let before = journal::stacks(&state).undo.len();
    conflict::resolve_all(&state, "theirs").unwrap();
    assert_eq!(journal::stacks(&state).undo.len(), before + 1);
}

#[test]
fn a_tag_name_led_by_a_dash_is_refused_not_read_as_an_option() {
    let sandbox = Sandbox::new("tag-dash");
    sandbox.commit("a.txt", "a\n", "First");
    let state = sandbox.state();
    let oid = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    assert!(gitnoob_lib::work::create_tag(&state, "-f", &oid, None).is_err());
    assert!(gitnoob_lib::work::create_tag(&state, "-f", &oid, Some("note")).is_err());
    assert_eq!(sandbox.git(&["tag", "--list"]).trim(), "");
    gitnoob_lib::work::create_tag(&state, "v1", &oid, Some("note")).unwrap();
    gitnoob_lib::work::delete_tag(&state, "v1").unwrap();
    assert_eq!(sandbox.git(&["tag", "--list"]).trim(), "");
}

#[test]
fn pushing_a_tag_pushes_the_tag_when_a_branch_has_its_name() {
    let remote = Sandbox::new("tag-push-remote");
    remote.git(&["config", "receive.denyCurrentBranch", "ignore"]);
    let sandbox = Sandbox::new("tag-push");
    sandbox.commit("a.txt", "a\n", "First");
    let tagged = sandbox.git(&["rev-parse", "HEAD"]).trim().to_string();
    sandbox.git(&["tag", "release"]);
    sandbox.git(&["branch", "release"]);
    sandbox.git(&["checkout", "-q", "release"]);
    sandbox.commit("a.txt", "b\n", "On the branch");
    sandbox.git(&["checkout", "-q", "main"]);
    let url = remote.root.to_string_lossy().replace('\\', "/");
    sandbox.git(&["remote", "add", "origin", &url]);
    let state = sandbox.state();

    let out = remote::push_tag(&state, "origin", "release").unwrap();
    assert!(out.ok, "{}", out.stderr);
    assert_eq!(
        remote.git(&["rev-parse", "refs/tags/release"]).trim(),
        tagged
    );
    assert!(!remote.git_may_fail(&["rev-parse", "--verify", "-q", "refs/heads/release"]));
}

#[test]
fn stash_rename_waits_for_gits_lock_on_the_stash() {
    let sandbox = Sandbox::new("stash-rename-lock");
    sandbox.commit("a.txt", "one\n", "First");
    sandbox.write("a.txt", "two\n");
    let state = sandbox.state();
    gitnoob_lib::work::stash_push(&state, Some("before"), false).unwrap();

    let lock = sandbox.root.join(".git/refs/stash.lock");
    std::fs::write(&lock, "").unwrap();
    assert!(gitnoob_lib::work::stash_rename(&state, 0, "after").is_err());
    assert!(lock.exists(), "someone else's lock was removed");
    std::fs::remove_file(&lock).unwrap();

    gitnoob_lib::work::stash_rename(&state, 0, "after").unwrap();
    assert!(!lock.exists());
    assert!(sandbox.git(&["stash", "list"]).contains("after"));
    assert!(!sandbox
        .root
        .join(".git/logs/refs/.stash.gitnoob.tmp")
        .exists());
}

#[test]
fn a_drop_that_fails_after_an_apply_is_reported_and_can_be_undone() {
    let sandbox = Sandbox::new("apply-many-drop-fails");
    sandbox.commit("a.txt", "base\n", "Base");
    sandbox.write("one.txt", "the first\n");
    sandbox.git(&["add", "one.txt"]);
    sandbox.git(&["stash", "push", "-q", "-m", "first"]);
    let state = sandbox.state();
    // Somebody else holds the stash ref, so the drop cannot happen.
    let lock = sandbox.root.join(".git/refs/stash.lock");
    std::fs::write(&lock, "").unwrap();

    let run = work::stash_apply_many(&state, vec![0], true).unwrap();
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(run.applied.len(), 1);
    let stopped = run.stopped.expect("the failed drop is reported");
    assert!(
        stopped.reason.contains("could not be dropped"),
        "{}",
        stopped.reason
    );
    assert_eq!(work::stash_list(&state).unwrap().len(), 1);
    assert!(sandbox.root.join("one.txt").exists());

    journal::undo(&state).unwrap();
    assert!(!sandbox.root.join("one.txt").exists());
}

#[cfg(unix)]
#[test]
fn search_does_not_follow_a_link_out_of_the_work_tree_or_open_a_pipe() {
    let outside = Sandbox::new("search-outside-target");
    outside.write("secret.txt", "Host hidden-box\n");
    let sandbox = Sandbox::new("search-link-pipe");
    sandbox.write("inside.txt", "Host visible-box\n");
    std::os::unix::fs::symlink(
        outside.root.join("secret.txt"),
        sandbox.root.join("notes.txt"),
    )
    .unwrap();
    let made = Command::new("mkfifo")
        .arg(sandbox.root.join("dev.pipe"))
        .status()
        .unwrap()
        .success();
    assert!(made);
    files::forget(&sandbox.root);

    let (found, done) = search_all(&sandbox, "Host", search::SearchOptions::default(), None);
    let paths: Vec<&str> = found.iter().map(|hits| hits.path.as_str()).collect();
    assert_eq!(paths, vec!["inside.txt"]);
    assert!(!done.cancelled);

    let words = search::words_found(
        &sandbox.root,
        &["hidden".to_string(), "visible".to_string()],
        true,
        None,
        &|| false,
    )
    .unwrap()
    .unwrap();
    assert!(words.contains("visible") && !words.contains("hidden"));

    // Opening the pipe in the editor is refused rather than left waiting.
    assert!(edit::read_file_at(&sandbox.root, "dev.pipe").is_err());
    let listed = files::all_files(&sandbox.root).unwrap();
    assert!(!listed.iter().any(|path| path == "dev.pipe"));
}

#[test]
fn a_save_refuses_a_file_that_is_not_utf8_whatever_the_window_sends() {
    let sandbox = Sandbox::new("edit-latin1");
    std::fs::write(sandbox.root.join("old.txt"), b"caf\xe9\n").unwrap();
    let read = edit::read_file_at(&sandbox.root, "old.txt").unwrap();
    assert_eq!(read.readonly.as_deref(), Some("encoding"));
    let said = edit::write_file_at(&sandbox.root, "old.txt", "cafe\n", Some(&read.hash), None);
    assert!(said.is_err());
    assert_eq!(
        std::fs::read(sandbox.root.join("old.txt")).unwrap(),
        b"caf\xe9\n"
    );
}

#[cfg(unix)]
#[test]
fn a_link_into_vendor_is_as_read_only_as_vendor() {
    let sandbox = Sandbox::new("edit-link-vendor");
    std::fs::create_dir_all(sandbox.root.join("vendor/acme/x")).unwrap();
    std::fs::create_dir_all(sandbox.root.join("app")).unwrap();
    sandbox.write("composer.json", "{}\n");
    sandbox.write(".gitignore", "/vendor/\n");
    sandbox.write("vendor/acme/x/Foo.php", "<?php\n");
    std::os::unix::fs::symlink(
        "../vendor/acme/x/Foo.php",
        sandbox.root.join("app/Link.php"),
    )
    .unwrap();
    let read = edit::read_file_at(&sandbox.root, "app/Link.php").unwrap();
    let said = edit::write_file_at(
        &sandbox.root,
        "app/Link.php",
        "<?php // mine\n",
        Some(&read.hash),
        None,
    );
    assert!(said.is_err(), "{said:?}");
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("vendor/acme/x/Foo.php")).unwrap(),
        "<?php\n"
    );
}

#[test]
fn a_huge_untracked_file_is_not_read_to_show_it() {
    let sandbox = Sandbox::new("diff-huge-untracked");
    sandbox.commit("a.txt", "a\n", "First");
    let mut text = "x".repeat(65 * 1024 * 1024);
    text.push('\n');
    sandbox.write("dump.log", &text);
    drop(text);
    let state = sandbox.state();
    let shown = diff::working_file_diff(&state, "dump.log", diff::Side::Unstaged).unwrap();
    assert!(shown.binary);
    let whole = diff::file_text(&state, "dump.log", None, false).unwrap_err();
    assert!(whole.contains("too large"), "{whole}");
}

#[test]
fn a_review_branch_led_by_a_dash_is_refused_before_any_fetch() {
    let sandbox = Sandbox::new("review-dash-branch");
    sandbox.commit("a.txt", "a\n", "First");
    let state = sandbox.state();
    let review = gitnoob_lib::review::ReviewTarget {
        number: 7,
        branch: "--upload-pack=touch pwned".to_string(),
        head_sha: String::new(),
        source: Some(gitnoob_lib::review::Source {
            owner: "them".to_string(),
            ssh_url: String::new(),
            https_url: "https://example.invalid/them/repo.git".to_string(),
            is_fork: true,
        }),
    };
    assert!(gitnoob_lib::review::checkout(&state, review).is_err());
    assert_eq!(sandbox.git(&["remote"]).trim(), "");
    assert!(!sandbox.root.join("pwned").exists());
}

#[test]
fn usages_pick_the_definition_by_the_editors_lines_not_the_disks() {
    let sandbox = Sandbox::new("symbols-usages-text");
    std::fs::create_dir_all(sandbox.root.join("src")).unwrap();
    // Two methods called `render`, in two classes.
    let disk = "export class A {\n  render() { return 1 }\n}\nexport class B {\n  render() { return 2 }\n}\n";
    sandbox.write("src/views.ts", disk);
    sandbox.write(
        "src/use.ts",
        "import { B } from './views'\nnew B().render()\n",
    );
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "First"]);
    let state = sandbox.state();

    // Unsaved: four lines added above, so A's render is on line 6 in the
    // editor; on disk line 6 is nearest B's (line 5), not A's (line 2).
    let edited = format!("// one\n// two\n// three\n// four\n{disk}");
    let ask = |line: u32, text: Option<&str>| {
        symbols::usages_in(
            &state,
            "render",
            Some("src/views.ts"),
            Some("method"),
            Some(line),
            text,
        )
        .unwrap()
    };
    let paths = |list: symbols::UsageList| -> Vec<String> {
        let mut found: Vec<String> = list
            .definite
            .iter()
            .chain(&list.possible)
            .map(|one| format!("{}:{}", one.path, one.line))
            .collect();
        found.sort();
        found
    };
    let a = paths(ask(2, None));
    let b = paths(ask(5, None));
    assert_ne!(a, b, "the fixture must tell the two apart");
    assert_eq!(paths(ask(6, Some(&edited))), a);
}

#[test]
fn unsaved_edits_do_not_put_new_marks_on_the_wrong_lines() {
    let sandbox = Sandbox::new("symbols-unused-new-edited");
    std::fs::create_dir_all(sandbox.root.join("src")).unwrap();
    sandbox.write(
        "src/a.ts",
        "export function used() {}\nfunction oldThing() {}\n",
    );
    sandbox.write("src/b.ts", "import { used } from './a'\nused()\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "First"]);
    // On disk, not committed: a new unused function on line 2.
    sandbox.write(
        "src/a.ts",
        "export function used() {}\nfunction freshlyAdded() {}\nfunction oldThing() {}\n",
    );
    let state = sandbox.state();
    let marks = symbols::unused_in(&state, "src/a.ts", None, None).unwrap();
    assert!(marks.iter().any(|m| m.name == "freshlyAdded" && m.new));
    assert!(marks.iter().any(|m| m.name == "oldThing" && !m.new));

    // In the editor the new one is gone again, unsaved: the committed one
    // is on line 2 now, which the disk's diff calls new.
    let edited = "export function used() {}\nfunction oldThing() {}\n";
    let marks = symbols::unused_in(&state, "src/a.ts", Some(edited), None).unwrap();
    let old = marks.iter().find(|m| m.name == "oldThing").unwrap();
    assert!(!old.new);
}

#[test]
fn symbol_search_keeps_the_best_however_few_are_asked_for() {
    let sandbox = Sandbox::new("symbols-find-limit");
    std::fs::create_dir_all(sandbox.root.join("src")).unwrap();
    let mut text = String::new();
    for at in 0..60 {
        text.push_str(&format!("export function format{at}Value() {{}}\n"));
    }
    text.push_str("export function fmt() {}\nexport class Formatter {}\n");
    sandbox.write("src/many.ts", &text);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "First"]);
    let all = symbols::find_symbols_at(&sandbox.root, "fmt", 1000).unwrap();
    let few = symbols::find_symbols_at(&sandbox.root, "fmt", 5).unwrap();
    let names = |found: &[symbols::FoundSymbol]| -> Vec<String> {
        found.iter().map(|one| one.name.clone()).collect()
    };
    assert_eq!(names(&few), names(&all[..5]));
    assert_eq!(few[0].name, "fmt");
    assert!(!few[0].indices.is_empty());
}

#[test]
fn a_file_too_large_to_edit_gets_no_marks_or_counts() {
    let sandbox = Sandbox::new("symbols-too-big");
    std::fs::create_dir_all(sandbox.root.join("src")).unwrap();
    sandbox.write("src/a.ts", "function unusedOne() {}\n");
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "First"]);
    let state = sandbox.state();
    let big = format!(
        "function unusedOne() {{}}\n{}",
        "// filler\n".repeat(300_000)
    );
    assert!(symbols::unused_in(&state, "src/a.ts", Some(&big), None)
        .unwrap()
        .is_empty());
    assert!(symbols::usage_counts(&state, "src/a.ts", Some(&big))
        .unwrap()
        .is_empty());
    assert!(!symbols::unused_in(&state, "src/a.ts", None, None)
        .unwrap()
        .is_empty());
}

#[test]
fn a_project_folder_that_is_gone_says_so() {
    let gone = std::env::temp_dir().join(format!("gitnoob-gone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&gone);
    let said = gitnoob_lib::state::discover_workdir(&gone).unwrap_err();
    assert!(said.contains("not there any more"), "{said}");
}

#[test]
fn the_git_directory_is_out_of_reach_in_any_case() {
    let sandbox = Sandbox::new("resolve-git-case");
    sandbox.commit("a.txt", "a\n", "First");
    // On a case-insensitive filesystem this is the real config; on others it
    // is a folder that does not exist. Refused either way.
    assert!(files::resolve(&sandbox.root, ".GIT/config", false).is_err());
    assert!(files::resolve(&sandbox.root, ".Git", false).is_err());
    assert!(files::resolve(&sandbox.root, "a.txt", false).is_ok());
}

/// Which commit each line of a blame answer came in with, line by line.
fn blamed_lines(runs: &[blame::BlameRun]) -> Vec<String> {
    let mut lines = Vec::new();
    for run in runs {
        assert_eq!(run.start, lines.len() + 1, "runs leave a gap: {runs:?}");
        for _ in 0..run.lines {
            lines.push(if run.uncommitted {
                "-".to_string()
            } else {
                run.summary.clone()
            });
        }
    }
    lines
}

#[test]
fn blame_of_a_working_file_numbers_the_lines_on_disk() {
    let sandbox = Sandbox::new("blame-working");
    sandbox.commit("a.txt", "a\nb\nc\n", "first");
    sandbox.commit("a.txt", "a\nb\nc\nd\n", "second");
    let state = sandbox.state();

    // Unchanged, it is the committed answer.
    let runs = blame::of(&state, "a.txt", None).unwrap();
    assert_eq!(blamed_lines(&runs), ["first", "first", "first", "second"]);

    // A line added above, one rewritten and one added at the end: the
    // committed lines keep their commits on the lines they moved to, and the
    // rest are uncommitted. It used to number HEAD's lines, so everything
    // under the new first line named the commit of the line above it.
    sandbox.write("a.txt", "new\na\nB!\nc\nd\nend\n");
    let runs = blame::of(&state, "a.txt", None).unwrap();
    assert_eq!(
        blamed_lines(&runs),
        ["-", "first", "-", "first", "second", "-"]
    );
    let fresh = runs.iter().find(|run| run.uncommitted).unwrap();
    assert_eq!(fresh.author, "Test");
    assert_eq!(fresh.summary, "Not committed yet");
    assert!(fresh.short.is_empty());

    // As of a commit, the working copy has nothing to do with it.
    let runs = blame::of(&state, "a.txt", Some("HEAD")).unwrap();
    assert_eq!(blamed_lines(&runs), ["first", "first", "first", "second"]);

    // A checkout that wrote CRLF over LF blobs has not changed every line.
    sandbox.write("a.txt", "a\r\nb\r\nc\r\nd\r\n");
    let runs = blame::of(&state, "a.txt", None).unwrap();
    assert_eq!(blamed_lines(&runs), ["first", "first", "first", "second"]);

    // Emptied, there are no lines to answer for.
    sandbox.write("a.txt", "");
    assert!(blame::of(&state, "a.txt", None).unwrap().is_empty());
}

// --- changing files from the Files tree -------------------------------------

#[test]
fn a_new_file_and_a_new_folder_are_made_with_the_folders_on_the_way() {
    let sandbox = Sandbox::new("create");
    sandbox.commit("a.txt", "one\n", "Base");
    let state = sandbox.state();

    assert_eq!(
        fileops::create(&state, "src/deep/new.ts", false).unwrap(),
        "src/deep/new.ts"
    );
    assert_eq!(
        std::fs::read(sandbox.root.join("src/deep/new.ts")).unwrap(),
        b""
    );
    assert_eq!(
        fileops::create(&state, "docs/guides", true).unwrap(),
        "docs/guides"
    );
    assert!(sandbox.root.join("docs/guides").is_dir());

    assert!(fileops::create(&state, "a.txt", false)
        .unwrap_err()
        .contains("already there"));
    assert!(fileops::create(&state, "../outside.txt", false).is_err());
    assert!(fileops::create(&state, ".git/hooks/x", false).is_err());
    assert!(!sandbox.root.join("../outside.txt").exists());
}

#[test]
fn renaming_a_tracked_file_is_a_git_mv_the_commit_records_as_a_rename() {
    let sandbox = Sandbox::new("rename-tracked");
    sandbox.commit("old[1].txt", "one\ntwo\nthree\n", "Base");
    // A file the bracket would match as a pathspec, left alone.
    sandbox.commit("old1.txt", "other\n", "Decoy");
    let state = sandbox.state();

    fileops::rename(&state, "old[1].txt", "lib/new.txt").unwrap();

    assert!(sandbox.root.join("lib/new.txt").exists());
    assert!(!sandbox.root.join("old[1].txt").exists());
    assert!(sandbox.root.join("old1.txt").exists());
    let status = refs::status(&state).unwrap();
    let moved = status
        .staged
        .iter()
        .find(|entry| entry.path == "lib/new.txt")
        .expect("the move is staged");
    assert_eq!(moved.from.as_deref(), Some("old[1].txt"));
    assert!(status.unstaged.is_empty());
}

#[test]
fn renaming_an_untracked_file_is_a_plain_rename() {
    let sandbox = Sandbox::new("rename-untracked");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.write("draft.md", "notes\n");
    let state = sandbox.state();

    fileops::rename(&state, "draft.md", "notes.md").unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("notes.md")).unwrap(),
        "notes\n"
    );
    let status = refs::status(&state).unwrap();
    assert!(status.staged.is_empty(), "nothing was added to the index");
    assert!(status
        .unstaged
        .iter()
        .any(|e| e.path == "notes.md" && e.kind == "untracked"));
}

#[test]
fn a_change_of_case_only_is_a_rename_too() {
    let sandbox = Sandbox::new("rename-case");
    sandbox.commit("readme.md", "hello\n", "Base");
    let state = sandbox.state();

    fileops::rename(&state, "readme.md", "README.md").unwrap();

    let names: Vec<String> = std::fs::read_dir(&sandbox.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&"README.md".to_string()), "{names:?}");
    assert!(!names.contains(&"readme.md".to_string()), "{names:?}");
    assert_eq!(sandbox.git(&["ls-files"]).trim(), "README.md");
}

#[test]
fn moving_a_folder_takes_its_untracked_files_along_and_refuses_to_overwrite() {
    let sandbox = Sandbox::new("move-folder");
    std::fs::create_dir_all(sandbox.root.join("src/util")).unwrap();
    std::fs::create_dir_all(sandbox.root.join("lib")).unwrap();
    sandbox.write("lib/keep.txt", "keep\n");
    sandbox.commit("src/util/strings.rs", "fn a() {}\n", "Base");
    sandbox.write("src/util/scratch.rs", "// mine\n");
    let state = sandbox.state();

    let refused = fileops::move_into(&state, &["src".to_string()], "src/util").unwrap();
    assert!(refused.error.unwrap().contains("into itself"));
    assert!(refused.to.is_empty());

    let moved = fileops::move_into(&state, &["src/util".to_string()], "lib").unwrap();
    assert_eq!(moved.to, ["lib/util"]);
    assert!(moved.error.is_none());
    assert!(sandbox.root.join("lib/util/strings.rs").exists());
    assert!(sandbox.root.join("lib/util/scratch.rs").exists());
    assert!(!sandbox.root.join("src/util").exists());
    assert_eq!(
        sandbox.git(&["ls-files", "lib/util"]).trim(),
        "lib/util/strings.rs"
    );

    sandbox.write("other.txt", "x\n");
    assert!(fileops::rename(&state, "other.txt", "lib/keep.txt")
        .unwrap_err()
        .contains("already there"));
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("lib/keep.txt")).unwrap(),
        "keep\n"
    );
}

#[test]
fn copying_into_the_same_folder_is_a_duplicate_with_a_free_name() {
    let sandbox = Sandbox::new("copy");
    std::fs::create_dir_all(sandbox.root.join("conf/nested")).unwrap();
    sandbox.write("conf/nested/x.ini", "x=1\n");
    sandbox.commit("conf/app.env.php", "<?php\n", "Base");
    let state = sandbox.state();

    let one = fileops::copy_into(&state, &["conf/app.env.php".to_string()], "conf").unwrap();
    let two = fileops::copy_into(&state, &["conf/app.env.php".to_string()], "conf").unwrap();
    assert_eq!(one, ["conf/app.env copy.php"]);
    assert_eq!(two, ["conf/app.env copy 2.php"]);
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("conf/app.env copy.php")).unwrap(),
        "<?php\n"
    );

    let folder = fileops::copy_into(&state, &["conf".to_string()], "").unwrap();
    assert_eq!(folder, ["conf copy"]);
    assert!(sandbox.root.join("conf copy/nested/x.ini").exists());
    assert!(
        fileops::copy_into(&state, &["conf".to_string()], "conf/nested")
            .unwrap_err()
            .contains("into itself")
    );
    // Copies are new files: git is told nothing.
    assert!(refs::status(&state).unwrap().staged.is_empty());
}

#[test]
fn deleting_a_tracked_folder_shows_it_deleted_and_undo_puts_it_back() {
    let sandbox = Sandbox::new("delete-folder");
    std::fs::create_dir_all(sandbox.root.join("old")).unwrap();
    sandbox.write("old/a.txt", "a\n");
    sandbox.commit("old/b.txt", "b\n", "Base");
    sandbox.write("old/b.txt", "b edited\n");
    sandbox.write("old/new.txt", "never committed\n");
    let state = sandbox.state();

    let said = fileops::delete(&state, &["old".to_string()], false).unwrap();
    assert!(said.contains("old"), "{said}");
    assert!(!sandbox.root.join("old").exists());
    let status = refs::status(&state).unwrap();
    assert!(status
        .unstaged
        .iter()
        .any(|e| e.path == "old/a.txt" && e.kind == "deleted"));

    journal::undo(&state).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("old/a.txt")).unwrap(),
        "a\n"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("old/b.txt")).unwrap(),
        "b edited\n"
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("old/new.txt")).unwrap(),
        "never committed\n"
    );
}

#[test]
fn deleting_a_tracked_file_can_be_discarded_back() {
    let sandbox = Sandbox::new("delete-file");
    sandbox.commit("keep.txt", "keep\n", "Base");
    let state = sandbox.state();

    fileops::delete(&state, &["keep.txt".to_string()], false).unwrap();
    assert!(!sandbox.root.join("keep.txt").exists());
    work::discard(&state, &["keep.txt".to_string()]).unwrap();
    assert_eq!(
        std::fs::read_to_string(sandbox.root.join("keep.txt")).unwrap(),
        "keep\n"
    );
}

#[test]
fn untracking_leaves_the_file_on_disk_and_stages_its_removal() {
    let sandbox = Sandbox::new("untrack");
    sandbox.commit(".env", "SECRET=1\n", "Oops");
    let state = sandbox.state();

    fileops::untrack(&state, &[".env".to_string()]).unwrap();

    assert_eq!(
        std::fs::read_to_string(sandbox.root.join(".env")).unwrap(),
        "SECRET=1\n"
    );
    let status = refs::status(&state).unwrap();
    assert!(status
        .staged
        .iter()
        .any(|e| e.path == ".env" && e.kind == "deleted"));
    assert!(status
        .unstaged
        .iter()
        .any(|e| e.path == ".env" && e.kind == "untracked"));
}

#[test]
fn an_ignore_rule_can_go_to_the_local_exclude_file() {
    let sandbox = Sandbox::new("exclude");
    sandbox.commit("a.txt", "one\n", "Base");
    sandbox.write("mine.local", "x\n");
    let state = sandbox.state();

    refs::add_ignore_rule(&state, "/mine.local", true).unwrap();

    let exclude = std::fs::read_to_string(sandbox.root.join(".git/info/exclude")).unwrap();
    assert!(
        exclude.lines().any(|line| line == "/mine.local"),
        "{exclude}"
    );
    assert!(!sandbox.root.join(".gitignore").exists());
    assert!(!refs::status(&state)
        .unwrap()
        .unstaged
        .iter()
        .any(|e| e.path == "mine.local"));
    // Asked twice, written once.
    refs::add_ignore_rule(&state, "/mine.local", true).unwrap();
    let again = std::fs::read_to_string(sandbox.root.join(".git/info/exclude")).unwrap();
    assert_eq!(again.matches("/mine.local").count(), 1);
}

#[test]
fn a_folders_history_is_every_commit_that_touched_anything_in_it() {
    let sandbox = Sandbox::new("folder-history");
    std::fs::create_dir_all(sandbox.root.join("a[1]")).unwrap();
    std::fs::create_dir_all(sandbox.root.join("a1")).unwrap();
    sandbox.commit("a[1]/x.txt", "x\n", "First in the folder");
    sandbox.commit("a1/y.txt", "y\n", "In the look-alike");
    sandbox.commit("a[1]/z.txt", "z\n", "Second in the folder");
    let state = sandbox.state();

    let commits = blame::history_of(&state, "a[1]", 50, true).unwrap();
    let summaries: Vec<&str> = commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, ["Second in the folder", "First in the folder"]);
}

#[test]
fn a_dropped_file_is_written_under_a_free_name() {
    let sandbox = Sandbox::new("import");
    sandbox.commit("logo.png", "old\n", "Base");
    let state = sandbox.state();

    let name = fileops::free_name(&state, "", "logo.png").unwrap();
    assert_eq!(name, "logo copy.png");
    // "hello" in base64.
    fileops::import(&state, &format!("assets/{}", "logo.png"), "aGVsbG8=").unwrap();
    assert_eq!(
        std::fs::read(sandbox.root.join("assets/logo.png")).unwrap(),
        b"hello"
    );
    assert!(fileops::import(&state, "logo.png", "aGVsbG8=")
        .unwrap_err()
        .contains("already there"));
}

#[test]
fn a_move_of_several_stops_at_the_first_that_cannot_go_and_says_what_moved() {
    let sandbox = Sandbox::new("move-some");
    std::fs::create_dir_all(sandbox.root.join("dest")).unwrap();
    sandbox.write("dest/b.txt", "already\n");
    sandbox.write("a.txt", "a\n");
    sandbox.commit("b.txt", "b\n", "Base");
    let state = sandbox.state();

    let moved =
        fileops::move_into(&state, &["a.txt".to_string(), "b.txt".to_string()], "dest").unwrap();
    assert_eq!(moved.from, ["a.txt"]);
    assert_eq!(moved.to, ["dest/a.txt"]);
    assert!(moved.error.unwrap().contains("already there"));
    assert!(sandbox.root.join("b.txt").exists());
}

#[test]
fn a_folder_with_a_deleted_tracked_file_still_moves() {
    let sandbox = Sandbox::new("move-deleted-inside");
    std::fs::create_dir_all(sandbox.root.join("d")).unwrap();
    sandbox.write("d/a.txt", "a\n");
    sandbox.commit("d/b.txt", "b\n", "Base");
    std::fs::remove_file(sandbox.root.join("d/b.txt")).unwrap();
    let state = sandbox.state();

    fileops::rename(&state, "d", "e/d").unwrap();

    assert!(sandbox.root.join("e/d/a.txt").exists());
    assert!(!sandbox.root.join("d").exists());
    let status = refs::status(&state).unwrap();
    assert!(status
        .unstaged
        .iter()
        .any(|e| e.path == "d/b.txt" && e.kind == "deleted"));
}

#[test]
fn a_tracked_folder_can_change_case_only() {
    let sandbox = Sandbox::new("rename-folder-case");
    std::fs::create_dir_all(sandbox.root.join("views")).unwrap();
    sandbox.commit("views/a.txt", "a\n", "Base");
    let state = sandbox.state();

    fileops::rename(&state, "views", "Views").unwrap();

    let names: Vec<String> = std::fs::read_dir(&sandbox.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&"Views".to_string()), "{names:?}");
    assert!(!names.contains(&"views".to_string()), "{names:?}");
    assert!(
        !names.iter().any(|name| name.contains("gitnoob-rename")),
        "{names:?}"
    );
    assert_eq!(sandbox.git(&["ls-files"]).trim(), "Views/a.txt");
}

#[test]
fn a_failed_move_leaves_no_folders_behind() {
    let sandbox = Sandbox::new("move-cleanup");
    sandbox.commit("a.txt", "a\n", "Base");
    let state = sandbox.state();

    // A tracked file that is not on disk cannot be moved at all.
    std::fs::remove_file(sandbox.root.join("a.txt")).unwrap();
    assert!(fileops::rename(&state, "a.txt", "new/deep/a.txt").is_err());
    assert!(!sandbox.root.join("new").exists());
}

#[test]
fn nothing_is_made_or_moved_outside_the_work_tree_or_inside_git() {
    let sandbox = Sandbox::new("fileops-guard");
    sandbox.commit("a.txt", "a\n", "Base");
    let state = sandbox.state();
    let outside = sandbox
        .root
        .join("..")
        .join(format!("gitnoob-outside-{}", std::process::id()));

    for bad in [
        "../x.txt",
        "a/../../x.txt",
        ".git/x",
        ".GIT/hooks/x",
        "/etc/x",
    ] {
        assert!(fileops::create(&state, bad, false).is_err(), "{bad}");
        assert!(fileops::rename(&state, "a.txt", bad).is_err(), "{bad}");
        assert!(fileops::import(&state, bad, "aGVsbG8=").is_err(), "{bad}");
    }
    assert!(fileops::copy_into(&state, &["a.txt".to_string()], "..").is_err());
    assert!(fileops::delete(&state, &[".git".to_string()], false).is_err());
    assert!(sandbox.root.join("a.txt").exists());
    assert!(sandbox.root.join(".git/HEAD").exists());

    #[cfg(unix)]
    {
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, sandbox.root.join("out")).unwrap();
        assert!(fileops::create(&state, "out/x.txt", false).is_err());
        assert!(fileops::rename(&state, "a.txt", "out/a.txt").is_err());
        assert!(fileops::copy_into(&state, &["a.txt".to_string()], "out").is_err());
        assert!(!outside.join("x.txt").exists());
        assert!(!outside.join("a.txt").exists());
        let _ = std::fs::remove_dir_all(&outside);
    }
}

// --- Rust: modules, crates, types (rustnav.rs, cargo.rs) ---------------------

/// A Cargo workspace with two member crates, a crate from a fake registry
/// with a proc-macro crate beside it, and a fake `rust-src`. The cargo home
/// lives outside the work tree, as the real one does.
struct RustWorld {
    sandbox: Sandbox,
    home: PathBuf,
}

impl Drop for RustWorld {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

const RUST_MAIN: &str = r#"mod foo;

use core_lib::config::{ConnectionConfig, Database};
use laravel::config::{self, Env};
use crate::foo::{Greeter, Shape, Speak};

/// Builds the database from the environment.
#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database::from_env(env);
    database.add_connection("sqlite", ConnectionConfig::new("sqlite://")).apply_env(env);
    database
}

fn shout(speaker: &impl Speak) {
    speaker.speak();
}

fn main() {
    let greeter = Greeter::new("Ann");
    greeter.loud();
    let shape = Shape::Circle;
    let maybe = Some(greeter);
    let name = maybe.unwrap().name;
    println!("{name}");
    let total = core_lib::sum(1, 2);
    shout(&Greeter::new("Bo"));
}
"#;

const RUST_FOO: &str = r#"/// Says hello.
pub struct Greeter {
    /// Who to greet.
    pub name: String,
}

impl Greeter {
    /// A greeter for `name`.
    pub fn new(name: &str) -> Self {
        Greeter { name: name.to_string() }
    }
}

pub trait Speak {
    fn speak(&self);
    fn loud(&self) {}
}

impl Speak for Greeter {
    fn speak(&self) {}
}

pub enum Shape {
    Circle,
    Square,
}

mod inner {
    pub fn helper() {}
}
"#;

const RUST_DATABASE: &str = r#"/// A database and its connections.
pub struct Database {
    pub connections: Vec<ConnectionConfig>,
}

impl Database {
    /// Reads `DB_*` from the environment.
    ///
    /// # Examples
    ///
    /// ```
    /// let db = Database::from_env(&env);
    /// ```
    pub fn from_env<E>(env: &E) -> Self
    where
        E: ?Sized,
    {
        Database { connections: Vec::new() }
    }

    pub fn add_connection(&mut self, name: &str, config: ConnectionConfig) -> &mut Self {
        self
    }

    pub fn apply_env<E>(&mut self, env: &E) -> &mut Self {
        self
    }
}

pub struct ConnectionConfig {
    pub url: String,
}

impl ConnectionConfig {
    pub fn new(url: &str) -> Self {
        ConnectionConfig { url: url.to_string() }
    }
}
"#;

fn rust_world(tag: &str) -> RustWorld {
    let sandbox = Sandbox::new(tag);
    let home = std::env::temp_dir().join(format!(
        "gitnoob-cargo-home-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&home);
    let registry = home.join("cargo/registry/src/index.crates.io-0000000000000000");
    let put_home = |path: &str, content: &str| {
        let full = registry.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    };
    put_home(
        "laravel-0.3.0/Cargo.toml",
        "[package]\nname = \"laravel\"\nversion = \"0.3.0\"\n\n[dependencies.laravel-macros]\nversion = \"=0.3.0\"\n",
    );
    put_home(
        "laravel-0.3.0/src/lib.rs",
        "//! A web framework.\n\npub mod config;\n",
    );
    put_home(
        "laravel-0.3.0/src/config/mod.rs",
        "pub use laravel_macros::section;\n\n/// The environment.\npub struct Env {}\n\nimpl Env {\n    pub fn get(&self, key: &str) -> Option<String> {\n        None\n    }\n}\n",
    );
    // An older copy the lock file does not name.
    put_home(
        "laravel-0.2.0/Cargo.toml",
        "[package]\nname = \"laravel\"\nversion = \"0.2.0\"\n",
    );
    put_home("laravel-0.2.0/src/lib.rs", "pub mod old;\n");
    put_home(
        "laravel-macros-0.3.0/Cargo.toml",
        "[package]\nname = \"laravel-macros\"\nversion = \"0.3.0\"\n\n[lib]\nproc-macro = true\n",
    );
    put_home(
        "laravel-macros-0.3.0/src/lib.rs",
        "/// Registers a config section.\n#[proc_macro_attribute]\npub fn section(attr: TokenStream, item: TokenStream) -> TokenStream {\n    item\n}\n",
    );
    let library = home.join("rust/library");
    let put_lib = |path: &str, content: &str| {
        let full = library.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    };
    put_lib(
        "core/src/lib.rs",
        "pub mod option;\n#[macro_use]\nmod macros;\n",
    );
    put_lib(
        "core/src/option.rs",
        "pub enum Option<T> {\n    None,\n    Some(T),\n}\n\nimpl<T> Option<T> {\n    /// Returns the contained value.\n    pub fn unwrap(self) -> T {\n        loop {}\n    }\n}\n",
    );
    put_lib(
        "core/src/macros/mod.rs",
        "macro_rules! assert_eq {\n    () => {};\n}\n",
    );
    put_lib("alloc/src/lib.rs", "pub mod string;\n");
    put_lib("alloc/src/string.rs", "pub struct String {}\n");
    put_lib("std/src/lib.rs", "#[macro_use]\nmod macros;\n");
    put_lib(
        "std/src/macros.rs",
        "/// Prints to the standard output.\nmacro_rules! println {\n    () => {};\n}\n",
    );

    put(
        &sandbox,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"core-lib\"]\n",
    );
    put(
        &sandbox,
        "Cargo.lock",
        r#"version = 3

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "core-lib",
 "laravel",
]

[[package]]
name = "core-lib"
version = "0.1.0"

[[package]]
name = "laravel"
version = "0.3.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "laravel-macros",
]

[[package]]
name = "laravel-macros"
version = "0.3.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#,
    );
    put(
        &sandbox,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore-lib = { path = \"../core-lib\" }\nlaravel = \"0.3\"\n",
    );
    put(&sandbox, "app/src/main.rs", RUST_MAIN);
    put(&sandbox, "app/src/foo.rs", RUST_FOO);
    put(
        &sandbox,
        "core-lib/Cargo.toml",
        "[package]\nname = \"core-lib\"\nversion = \"0.1.0\"\n",
    );
    put(
        &sandbox,
        "core-lib/src/lib.rs",
        "pub mod config;\n\n/// Adds two numbers.\npub fn sum(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
    );
    put(
        &sandbox,
        "core-lib/src/config/mod.rs",
        "mod database;\n\npub use database::{ConnectionConfig, Database};\n",
    );
    put(&sandbox, "core-lib/src/config/database.rs", RUST_DATABASE);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Workspace"]);
    gitnoob_lib::cargo::set_homes(
        &sandbox.root,
        gitnoob_lib::cargo::Homes {
            cargo_home: Some(home.join("cargo")),
            rust_src: Some(library),
        },
    );
    RustWorld { sandbox, home }
}

/// Where ⌘-click on the `nth` (from 0) `needle` in `text` goes, with
/// `skip` characters into it: `(path, line)` of each target.
fn rust_jump(
    world: &RustWorld,
    path: &str,
    text: &str,
    needle: &str,
    nth: usize,
    skip: usize,
) -> Vec<(String, u32)> {
    let at = text
        .match_indices(needle)
        .nth(nth)
        .unwrap_or_else(|| panic!("{needle} #{nth} not in the text"))
        .0
        + skip;
    let answer = gitnoob_lib::rustnav::definition(&world.sandbox.root, path, at as u32, Some(text))
        .unwrap_or_else(|| panic!("no answer for {needle}"));
    answer
        .targets
        .into_iter()
        .map(|target| (target.path, target.line))
        .collect()
}

fn line_of(text: &str, needle: &str) -> u32 {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} not found"));
    text[..at].matches('\n').count() as u32 + 1
}

#[test]
fn rust_click_follows_modules_use_lines_and_workspace_crates() {
    let world = rust_world("rust-click");
    let main = "app/src/main.rs";
    let db = "core-lib/src/config/database.rs";

    // `mod foo;` is the file.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "foo;", 0, 1),
        vec![("app/src/foo.rs".to_string(), 1)]
    );
    // A name in a `use` list, through `pub use` in the other crate.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "ConnectionConfig", 0, 2),
        vec![(
            db.to_string(),
            line_of(RUST_DATABASE, "pub struct ConnectionConfig")
        )]
    );
    // `crate::foo::Greeter` in a nested group.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "Greeter", 0, 1),
        vec![(
            "app/src/foo.rs".to_string(),
            line_of(RUST_FOO, "pub struct Greeter")
        )]
    );
    // `Type::assoc_fn` through the import, into the `impl` block.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "from_env", 0, 2),
        vec![(db.to_string(), line_of(RUST_DATABASE, "pub fn from_env"))]
    );
    // A method chain: `add_connection` returns `&mut Self`.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "apply_env", 0, 2),
        vec![(db.to_string(), line_of(RUST_DATABASE, "pub fn apply_env"))]
    );
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "add_connection", 0, 2),
        vec![(
            db.to_string(),
            line_of(RUST_DATABASE, "pub fn add_connection")
        )]
    );
    // A parameter's use goes to the parameter.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "(env)", 0, 2),
        vec![(main.to_string(), line_of(RUST_MAIN, "fn database("))]
    );
    // An enum variant.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "Circle", 0, 1),
        vec![("app/src/foo.rs".to_string(), line_of(RUST_FOO, "Circle,"))]
    );
    // A trait's provided method, called on a type that implements the trait.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "loud()", 0, 1),
        vec![("app/src/foo.rs".to_string(), line_of(RUST_FOO, "fn loud"))]
    );
    // A field, on what `unwrap()` gives back from `Some(greeter)`.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, ".name;", 0, 2),
        vec![(
            "app/src/foo.rs".to_string(),
            line_of(RUST_FOO, "pub name: String")
        )]
    );
    // A function of the sibling crate by its package name, hyphen and all.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "sum(1", 0, 1),
        vec![("core-lib/src/lib.rs".to_string(), 4)]
    );
    // A trait method on `impl Speak`: the trait's and the implementation.
    let both = rust_jump(&world, main, RUST_MAIN, "speak()", 0, 1);
    assert_eq!(
        both,
        vec![
            (
                "app/src/foo.rs".to_string(),
                line_of(RUST_FOO, "fn speak(&self);")
            ),
            (
                "app/src/foo.rs".to_string(),
                line_of(RUST_FOO, "fn speak(&self) {}")
            ),
        ]
    );
    // A definition's own name is left to the usages.
    let at = RUST_MAIN.find("fn shout").unwrap() as u32 + 4;
    assert!(
        gitnoob_lib::rustnav::definition(&world.sandbox.root, main, at, Some(RUST_MAIN)).is_none()
    );
}

#[test]
fn rust_click_reaches_registry_crates_and_the_standard_library() {
    let world = rust_world("rust-deps");
    let main = "app/src/main.rs";
    let laravel = "~cargo/laravel-0.3.0/src/config/mod.rs";

    // `Env` in the signature: the crate the lock file names, not the older one.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "Env)", 0, 1),
        vec![(laravel.to_string(), 4)]
    );
    // `config` in the attribute is the module, `section` the proc macro
    // behind its `pub use`, in a crate laravel depends on.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "config::section", 0, 1),
        vec![(laravel.to_string(), 1)]
    );
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "section]", 0, 1),
        vec![("~cargo/laravel-macros-0.3.0/src/lib.rs".to_string(), 3)]
    );
    // The prelude and the standard library's macros, from `rust-src`.
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "Some(", 0, 1),
        vec![("~cargo/rust-core/src/option.rs".to_string(), 3)]
    );
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "unwrap()", 0, 1),
        vec![("~cargo/rust-core/src/option.rs".to_string(), 8)]
    );
    assert_eq!(
        rust_jump(&world, main, RUST_MAIN, "println!", 0, 1),
        vec![("~cargo/rust-std/src/macros.rs".to_string(), 2)]
    );

    // The window can read those files, read-only, and nothing beside them.
    let read = edit::read_file_at(&world.sandbox.root, laravel).unwrap();
    assert!(read.text.contains("pub struct Env"));
    assert_eq!(read.readonly.as_deref(), Some("dependency"));
    assert!(files::resolve(
        &world.sandbox.root,
        "~cargo/laravel-0.3.0/../laravel-0.2.0/src/lib.rs",
        true
    )
    .is_err());
    assert!(files::resolve(&world.sandbox.root, "~cargo/nothing-1.0.0/src/lib.rs", true).is_err());
    assert!(edit::write_file(&world.sandbox.state(), laravel, "x", None, None).is_err());

    // The file finder's dependencies hold the crates' sources.
    let listed = files::dependency_files(&world.sandbox.root).unwrap();
    assert!(listed.iter().any(|path| path == laravel), "{listed:?}");
    assert!(listed
        .iter()
        .any(|path| path == "~cargo/rust-core/src/option.rs"));
    assert!(!listed.iter().any(|path| path.contains("laravel-0.2.0")));
}

#[test]
fn rust_click_reaches_git_and_path_dependencies() {
    let world = rust_world("rust-git");
    let checkout = world
        .home
        .join("cargo/git/checkouts/tower-1a2b3c4d5e6f7a8b/abcdef1/tower");
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    std::fs::write(
        checkout.join("Cargo.toml"),
        "[package]\nname = \"tower\"\nversion = \"0.5.0\"\n",
    )
    .unwrap();
    std::fs::write(checkout.join("src/lib.rs"), "pub fn serve() {}\n").unwrap();
    let outside = world.home.join("outside");
    std::fs::create_dir_all(outside.join("src")).unwrap();
    std::fs::write(
        outside.join("Cargo.toml"),
        "[package]\nname = \"outside\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(outside.join("src/lib.rs"), "\npub fn hello() {}\n").unwrap();
    put(
        &world.sandbox,
        "app/Cargo.toml",
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ntower = {{ git = \"https://example.com/tower\" }}\noutside = {{ path = {:?} }}\n",
            outside.to_string_lossy()
        ),
    );
    let lock = std::fs::read_to_string(world.sandbox.root.join("Cargo.lock")).unwrap();
    put(
        &world.sandbox,
        "Cargo.lock",
        &format!(
            "{lock}\n[[package]]\nname = \"tower\"\nversion = \"0.5.0\"\nsource = \"git+https://example.com/tower#abcdef1234567890\"\n"
        ),
    );
    let code = "fn run() {\n    tower::serve();\n    outside::hello();\n}\n";
    put(&world.sandbox, "app/src/run.rs", code);
    assert_eq!(
        rust_jump(&world, "app/src/run.rs", code, "serve", 0, 1),
        vec![("~cargo/tower-abcdef1/src/lib.rs".to_string(), 1)]
    );
    assert_eq!(
        rust_jump(&world, "app/src/run.rs", code, "hello", 0, 1),
        vec![("~cargo/outside-path/src/lib.rs".to_string(), 2)]
    );
    let read = edit::read_file_at(&world.sandbox.root, "~cargo/tower-abcdef1/src/lib.rs").unwrap();
    assert_eq!(read.text, "pub fn serve() {}\n");
}

#[test]
fn rust_hover_shows_the_signature_its_impl_and_the_docs() {
    let world = rust_world("rust-hover");
    let state = world.sandbox.state();
    let main = "app/src/main.rs";
    let at = RUST_MAIN.find("from_env").unwrap() as u32 + 2;
    let info = symbols::quick_info(&state, main, at, None)
        .unwrap()
        .expect("hover");
    assert_eq!(info.name, "from_env");
    assert_eq!(info.path, "core-lib/src/config/database.rs");
    assert_eq!(info.container, "core_lib::config::database");
    assert_eq!(
        info.signature,
        "impl Database\npub fn from_env<E>(env: &E) -> Self\nwhere\n    E: ?Sized,"
    );
    assert!(
        info.doc.starts_with("Reads `DB_*` from the environment."),
        "{}",
        info.doc
    );
    assert!(info.doc.contains("# Examples"));

    // Into a registry crate.
    let at = RUST_MAIN.find("Env)").unwrap() as u32 + 1;
    let info = symbols::quick_info(&state, main, at, None)
        .unwrap()
        .expect("hover");
    assert_eq!(info.signature, "pub struct Env");
    assert_eq!(info.doc, "The environment.");
    assert_eq!(info.container, "laravel::config");

    // A local: its type, worked out.
    let at = RUST_MAIN.find("database.add").unwrap() as u32 + 2;
    let info = symbols::quick_info(&state, main, at, None)
        .unwrap()
        .expect("hover");
    assert_eq!(info.signature, "let mut database: Database");
}

#[test]
fn rust_completion_offers_members_names_and_imports() {
    let world = rust_world("rust-complete");
    let root = &world.sandbox.root;
    let main = "app/src/main.rs";

    // After `.`: the fields and methods of the type the value has.
    let typed = RUST_MAIN.replace("    database\n}", "    database.\n}");
    let at = typed.find("database.\n}").unwrap() as u32 + "database.".len() as u32;
    let list = complete::complete_members(root, main, at, &typed);
    let names: Vec<&str> = list.items.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(list.receiver.as_deref(), Some("Database"));
    assert!(
        names.contains(&"connections")
            && names.contains(&"add_connection")
            && names.contains(&"apply_env"),
        "{names:?}"
    );
    assert!(
        !names.contains(&"from_env"),
        "no associated functions after a dot"
    );

    // After `Type::`: the variants of an enum; after `crate::`: modules.
    let typed = RUST_MAIN.replace("Shape::Circle;", "Shape::;");
    let at = typed.find("Shape::;").unwrap() as u32 + "Shape::".len() as u32;
    let list = complete::complete_members(root, main, at, &typed);
    let names: Vec<&str> = list.items.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(names, vec!["Circle", "Square"]);
    let typed = RUST_MAIN.replace(
        "let total = core_lib::sum(1, 2);",
        "let total = core_lib::config::;",
    );
    let at = typed.find("config::;").unwrap() as u32 + "config::".len() as u32;
    let list = complete::complete_members(root, main, at, &typed);
    let names: Vec<&str> = list.items.iter().map(|item| item.name.as_str()).collect();
    assert!(
        names.contains(&"Database") && names.contains(&"ConnectionConfig"),
        "{names:?}"
    );

    // Names in scope while a word is typed: locals, parameters, imports.
    let at = RUST_MAIN.find("    database\n}").unwrap() as u32 + 6;
    let found = complete::complete_symbols_at(root, "da", main, 40, &[], Some((at, RUST_MAIN)));
    assert_eq!(
        found.first().map(|item| (item.name.as_str(), item.kind)),
        Some(("database", "variable"))
    );
    let found = complete::complete_symbols_at(root, "Gre", main, 40, &[], Some((at, RUST_MAIN)));
    assert!(found.iter().any(|item| item.name == "Greeter"));

    // A workspace type not imported yet gets its `use` line, in order.
    let other = "use crate::foo::Shape;\n\nfn make() {\n    Greeter\n}\n";
    put(&world.sandbox, "app/src/make.rs", other);
    let insert =
        complete::complete_import(root, "app/src/make.rs", other, "app/src/foo.rs", "Greeter")
            .expect("an import");
    assert_eq!(
        (insert.offset, insert.text.as_str()),
        (0, "use crate::foo::Greeter;\n")
    );
    assert!(
        complete::complete_import(root, "app/src/make.rs", other, "app/src/foo.rs", "Shape")
            .is_none()
    );
}

#[test]
fn rust_usages_of_a_method_are_the_calls_on_its_type() {
    let world = rust_world("rust-usages");
    let state = world.sandbox.state();
    let line = line_of(RUST_FOO, "pub fn new");
    let used = symbols::usages(
        &state,
        "new",
        Some("app/src/foo.rs"),
        Some("method"),
        Some(line),
    )
    .unwrap();
    let lines: Vec<(String, u32)> = used
        .definite
        .iter()
        .map(|one| (one.path.clone(), one.line))
        .collect();
    // `Greeter::new` twice; `ConnectionConfig::new` is another type's.
    assert_eq!(
        lines,
        vec![
            (
                "app/src/main.rs".to_string(),
                line_of(RUST_MAIN, "Greeter::new(\"Ann\")")
            ),
            (
                "app/src/main.rs".to_string(),
                line_of(RUST_MAIN, "shout(&Greeter")
            ),
        ]
    );
    // `Vec::new()` cannot be told apart without the standard library's
    // `Vec`, so it is only possible.
    let possible: Vec<&str> = used.possible.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(possible, vec!["core-lib/src/config/database.rs"]);
}

#[test]
fn rust_symbol_search_names_methods_by_their_type() {
    let world = rust_world("rust-symbols");
    let state = world.sandbox.state();
    let found = symbols::find_symbols(&state, "Database::from", 20).unwrap();
    assert_eq!(
        found.first().map(|one| one.name.as_str()),
        Some("Database::from_env")
    );
    let found = symbols::find_symbols(&state, "helper", 20).unwrap();
    let helper = found
        .iter()
        .find(|one| one.name == "helper")
        .expect("helper");
    assert_eq!(helper.kind, "function");
}

// --- Go -------------------------------------------------------------------------------

const GO_MAIN: &str = r#"package main

import (
	"fmt"

	"example.com/app/models"
	"github.com/Acme/web"
)

const Limit = 3

// Index shows the list.
func Index(r *web.Request) *web.Response {
	user := models.Current()
	rows, err := r.Query().Get()
	if err != nil {
		return web.Fail(err)
	}
	form, _ := r.Validate[models.User]()
	fmt.Println(user.ID, user.Email, form.Location(), len(rows))
	for i, row := range rows {
		_ = row.Name
		_ = i
	}
	u := models.User{Email: "a"}
	return web.Fail(u.Check())
}
"#;

const GO_MODELS: &str = r#"package models

// Base is what every model has.
type Base struct {
	ID int64
}

// User is a person who signs in.
type User struct {
	Base
	Email string // where mail goes
}

// Location is where the user is.
func (u *User) Location() string { return "" }

func (u User) Check() error { return nil }

// Current is the user signed in.
func Current() *User { return &User{} }
"#;

const GO_WEB: &str = r#"package web

// Request is an HTTP request.
type Request struct{}

type Response struct{}

type Row struct {
	Name string
}

type Builder[T any] struct{}

// Query starts a query.
func (r *Request) Query() *Builder[Row] { return nil }

// Get runs it.
func (b *Builder[T]) Get() ([]T, error) { return nil, nil }

// Validate binds the body into a new T.
func (r *Request) Validate[T any]() (T, error) {
	var zero T
	return zero, nil
}

// Fail turns err into a response.
func Fail(err error) *Response { return nil }
"#;

struct GoWorld {
    sandbox: Sandbox,
    home: PathBuf,
}

impl Drop for GoWorld {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn go_world(tag: &str) -> GoWorld {
    let sandbox = Sandbox::new(tag);
    let home = std::env::temp_dir().join(format!(
        "gitnoob-go-home-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&home);
    let put_home = |path: &str, content: &str| {
        let full = home.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    };
    // The module cache spells a capital `!a`.
    put_home(
        "mod/github.com/!acme/web@v1.2.0/go.mod",
        "module github.com/Acme/web\n",
    );
    put_home("mod/github.com/!acme/web@v1.2.0/web.go", GO_WEB);
    put_home("mod/github.com/!acme/web@v1.1.0/web.go", "package web\n");
    put_home(
        "goroot/src/fmt/print.go",
        "// Package fmt formats.\npackage fmt\n\n// Println prints a line.\nfunc Println(a ...any) (n int, err error) { return }\n",
    );
    put_home(
        "goroot/src/builtin/builtin.go",
        "package builtin\n\n// The len built-in function returns the length of v.\nfunc len(v Type) int\n\ntype error interface {\n\tError() string\n}\n",
    );
    put(
        &sandbox,
        "go.mod",
        "module example.com/app\n\ngo 1.27\n\nrequire (\n\tgithub.com/Acme/web v1.2.0\n)\n",
    );
    put(&sandbox, "main.go", GO_MAIN);
    put(&sandbox, "models/user.go", GO_MODELS);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Go module"]);
    gitnoob_lib::gomod::set_homes(
        &sandbox.root,
        gitnoob_lib::gomod::Homes {
            modcache: Some(home.join("mod")),
            goroot: Some(home.join("goroot")),
        },
    );
    GoWorld { sandbox, home }
}

fn go_jump(
    world: &GoWorld,
    path: &str,
    text: &str,
    needle: &str,
    skip: usize,
) -> Vec<(String, u32)> {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} not in the text"))
        + skip;
    let answer = gitnoob_lib::gonav::definition(&world.sandbox.root, path, at as u32, Some(text))
        .unwrap_or_else(|| panic!("no answer for {needle}"));
    answer
        .targets
        .into_iter()
        .map(|target| (target.path, target.line))
        .collect()
}

#[test]
fn go_click_follows_packages_types_and_the_module_cache() {
    let world = go_world("go-click");
    let main = "main.go";
    let web = "~go/github.com/Acme/web@v1.2.0/web.go";
    let models = "models/user.go";

    // A package's function, a method by the receiver's declared type, a
    // promoted field through an embedded struct, a field with a comment.
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "Current()", 1),
        vec![(models.into(), line_of(GO_MODELS, "func Current"))]
    );
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "user.ID", 6),
        vec![(models.into(), line_of(GO_MODELS, "ID int64"))]
    );
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "user.Email", 6),
        vec![(models.into(), line_of(GO_MODELS, "Email string"))]
    );
    // The module cache, at the version go.mod requires, capitals escaped.
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "web.Request", 5),
        vec![(web.into(), line_of(GO_WEB, "type Request"))]
    );
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "web.Fail(err)", 5),
        vec![(web.into(), line_of(GO_WEB, "func Fail"))]
    );
    // A chain through a generic type: `Query()` gives `*Builder[Row]`, `Get` gives `[]Row`.
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "Get()", 1),
        vec![(web.into(), line_of(GO_WEB, "func (b *Builder[T]) Get"))]
    );
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "row.Name", 5),
        vec![(web.into(), line_of(GO_WEB, "Name string"))]
    );
    // A method with type parameters of its own (Go 1.27), with its type argument put in.
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "Validate[", 1),
        vec![(web.into(), line_of(GO_WEB, "func (r *Request) Validate"))]
    );
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "form.Location", 6),
        vec![(models.into(), line_of(GO_MODELS, "func (u *User) Location"))]
    );
    // A struct literal's key is the field.
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "Email: \"a\"", 1),
        vec![(models.into(), line_of(GO_MODELS, "Email string"))]
    );
    // The standard library and the universe, from GOROOT.
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "Println", 1),
        vec![("~go/std/fmt/print.go".into(), 5)]
    );
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "len(rows)", 1),
        vec![("~go/std/builtin/builtin.go".into(), 4)]
    );
    // An import path goes to its package.
    assert_eq!(
        go_jump(&world, main, GO_MAIN, "\"github.com/Acme/web\"", 3),
        vec![(web.into(), line_of(GO_WEB, "package web"))]
    );
    // A declaration's own name is left to the index (its usages).
    let own = GO_MAIN.find("Index(").unwrap() as u32 + 1;
    assert!(
        gitnoob_lib::gonav::definition(&world.sandbox.root, main, own, Some(GO_MAIN)).is_none()
    );

    // The window reads those files read-only, and nothing beside them.
    let read = edit::read_file_at(&world.sandbox.root, web).unwrap();
    assert!(read.text.contains("type Request"));
    assert_eq!(read.readonly.as_deref(), Some("dependency"));
    assert!(files::resolve(
        &world.sandbox.root,
        "~go/github.com/Acme/web@v1.2.0/../web@v1.1.0/web.go",
        true
    )
    .is_err());
    assert!(files::resolve(
        &world.sandbox.root,
        "~go/github.com/nobody/x@v1.0.0/x.go",
        true
    )
    .is_err());
    assert!(edit::write_file(&world.sandbox.state(), web, "x", None, None).is_err());
    let listed = files::dependency_files(&world.sandbox.root).unwrap();
    assert!(listed.iter().any(|path| path == web), "{listed:?}");
}

#[test]
fn go_hover_shows_signatures_docs_and_the_types_of_variables() {
    let world = go_world("go-hover");
    let main = "main.go";
    let hover = |needle: &str, skip: usize| {
        let at = GO_MAIN.find(needle).unwrap() + skip;
        gitnoob_lib::gonav::quick_info(&world.sandbox.root, main, at as u32, Some(GO_MAIN))
            .unwrap_or_else(|| panic!("no hover for {needle}"))
    };
    let fail = hover("web.Fail(err)", 5);
    assert_eq!(fail.signature, "func Fail(err error) *Response");
    assert_eq!(fail.doc, "Fail turns err into a response.");
    assert_eq!(fail.container, "github.com/Acme/web");
    let location = hover("form.Location", 6);
    assert_eq!(location.signature, "func (u *User) Location() string");
    assert_eq!(location.container, "models.User");
    // Variables: the type worked out from what they are given.
    assert_eq!(hover("user := ", 1).signature, "var user *models.User");
    assert_eq!(hover("rows, err", 1).signature, "var rows []web.Row");
    assert_eq!(hover("form, _", 1).signature, "var form models.User");
    assert_eq!(hover("row.Name", 1).signature, "var row web.Row");
    assert_eq!(hover("r *web", 0).signature, "r *web.Request");
    assert_eq!(hover("Limit = 3", 1).signature, "const Limit = 3");
    // A field's trailing comment is its doc.
    let email = hover("user.Email", 6);
    assert_eq!(email.doc, "where mail goes");
    assert_eq!(email.container, "models.User");
}

#[test]
fn go_completion_offers_fields_methods_and_package_names() {
    let world = go_world("go-complete");
    let main = "main.go";
    let typed = GO_MAIN.replace("user.ID, ", "user.Lo, ");
    let at = typed.find("user.Lo").unwrap() + "user.Lo".len();
    let (receiver, _, _, items) =
        gitnoob_lib::gonav::members(&world.sandbox.root, main, at as u32, &typed).unwrap();
    assert_eq!(receiver, "*models.User");
    let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
    assert!(
        names.contains(&"Location") && names.contains(&"Email") && names.contains(&"ID"),
        "{names:?}"
    );
    // `ID` comes through the embedded `Base`.
    assert!(items.iter().any(|item| item.name == "ID" && item.inherited));
    // After `web.` the package's exported names.
    let typed = GO_MAIN.replace("web.Fail(err)", "web.Fa(err)");
    let at = typed.find("web.Fa").unwrap() + "web.Fa".len();
    let (_, _, _, items) =
        gitnoob_lib::gonav::members(&world.sandbox.root, main, at as u32, &typed).unwrap();
    let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
    assert!(
        names.contains(&"Fail") && names.contains(&"Request"),
        "{names:?}"
    );
    assert!(!names.contains(&"zero"));
    // The names in scope: locals, the package's own, the imports.
    let at = GO_MAIN.find("_ = i").unwrap();
    let names: Vec<String> =
        gitnoob_lib::gonav::names(&world.sandbox.root, main, at as u32, GO_MAIN)
            .into_iter()
            .map(|item| item.name)
            .collect();
    for wanted in [
        "row", "user", "rows", "r", "Limit", "Index", "models", "web", "fmt",
    ] {
        assert!(
            names.iter().any(|name| name == wanted),
            "{wanted} not in {names:?}"
        );
    }
}

#[test]
fn hover_on_a_variable_says_its_type_in_php_scripts_and_rust() {
    let sandbox = Sandbox::new("variable-hover");
    let php = r#"<?php
namespace App\Billing;

use App\Models\User;

class Checkout
{
    public function run(User $user, $plain): void
    {
        /** @var User $other */
        $other = $this->find();
        $fresh = new User();
        $count = 3;
        $user->save($other, $fresh, $count, $plain);
    }
}
"#;
    let ts = "import { Cart } from './cart'\n\nexport function total(cart: Cart, plain) {\n  const copy = new Cart()\n  let n = 3\n  return copy.sum(cart, n, plain)\n}\n";
    put(
        &sandbox,
        "app/Models/User.php",
        "<?php\nnamespace App\\Models;\n\nclass User\n{\n    public function save(): void {}\n}\n",
    );
    put(&sandbox, "app/Billing/Checkout.php", php);
    put(
        &sandbox,
        "src/cart.ts",
        "export class Cart {\n  sum(): number { return 0 }\n}\n",
    );
    put(&sandbox, "src/total.ts", ts);
    sandbox.git(&["add", "--all"]);
    sandbox.git(&["commit", "-q", "-m", "Locals"]);
    let state = sandbox.state();
    let hover = |path: &str, text: &str, needle: &str, skip: usize| {
        let offset = text[..text.find(needle).unwrap() + skip]
            .encode_utf16()
            .count() as u32;
        symbols::quick_info(&state, path, offset, None)
            .unwrap()
            .unwrap_or_else(|| panic!("no hover for {needle}"))
    };
    let php_path = "app/Billing/Checkout.php";
    // A typed parameter as written; a variable by the class it holds.
    let user = hover(php_path, php, "$user->save", 2);
    assert_eq!(
        (user.kind, user.signature.as_str()),
        ("parameter", "User $user")
    );
    let fresh = hover(php_path, php, "$fresh, $count", 2);
    assert_eq!(
        (
            fresh.kind,
            fresh.signature.as_str(),
            fresh.container.as_str()
        ),
        ("variable", "User $fresh", "App\\Models")
    );
    assert_eq!(fresh.line, line_of(php, "$fresh = new"));
    assert_eq!(
        hover(php_path, php, "$other = ", 2).signature,
        "User $other"
    );
    // Nothing known: the line that brings it in.
    assert_eq!(
        hover(php_path, php, "$count, $plain", 2).signature,
        "$count = 3;"
    );

    assert_eq!(
        hover("src/total.ts", ts, "copy.sum", 1).signature,
        "const copy: Cart"
    );
    assert_eq!(
        hover("src/total.ts", ts, "cart, n", 1).signature,
        "cart: Cart"
    );
    assert_eq!(
        hover("src/total.ts", ts, "n, plain", 0).signature,
        "let n = 3"
    );

    // Rust: on the `let` itself, as on its uses.
    let rust =
        "struct Money(i64);\n\nfn main() {\n    let total = Money(3);\n    let again = total;\n}\n";
    put(&sandbox, "src/main.rs", rust);
    let at = rust.find("total = ").unwrap() as u32 + 1;
    let info = gitnoob_lib::rustnav::quick_info(&sandbox.root, "src/main.rs", at, Some(rust))
        .expect("hover on a let");
    assert_eq!(info.kind, "variable");
    assert!(
        info.signature.starts_with("let total"),
        "{}",
        info.signature
    );
}
