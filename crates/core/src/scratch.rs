//! Scratch files: loose notes and snippets (a JSON answer to read, a query to try) that belong to
//! no repository. They live in one folder next to the settings and every project shows the same
//! ones, under its own files in the Files tree.
//!
//! The folder is flat, and it is not a repository: nothing here goes near git. Reading and saving
//! go through `edit.rs` like any file, so a save names the hash it was based on.

use std::path::{Path, PathBuf};

use crate::edit::{self, FileRead};
use crate::fileops;
use crate::state::AppState;

/// Where they are, whether or not there are any yet.
pub fn folder(state: &AppState) -> PathBuf {
    state.config_dir().join("scratches")
}

fn made(state: &AppState) -> Result<PathBuf, String> {
    let dir = folder(state);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not make the scratch folder: {e}"))?;
    Ok(dir)
}

/// A name typed for a scratch: one plain file name, no folders.
fn plain(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.contains(['/', '\\']) {
        return Err("Scratch files have no folders: leave out the slashes".to_string());
    }
    let mut parts = fileops::parts(name)?;
    Ok(parts.remove(0))
}

/// What the folder holds and a person did not put there: the Finder's notes, and a save that is
/// half-way (`edit.rs` writes beside the file first).
fn noise(name: &str) -> bool {
    name == ".DS_Store" || (name.starts_with('.') && name.contains(".gitnoob-") && name.ends_with(".tmp"))
}

/// Every scratch by name, ignoring case.
pub fn list(state: &AppState) -> Result<Vec<String>, String> {
    let entries = match std::fs::read_dir(folder(state)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Could not read the scratch folder: {e}")),
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !noise(name))
        .collect();
    names.sort_by_key(|name| (name.to_lowercase(), name.clone()));
    Ok(names)
}

/// `scratch.json`, then `scratch_1.json`, `scratch_2.json`…
fn numbered(name: &str, n: usize) -> String {
    if n == 0 {
        return name.to_string();
    }
    match name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()) {
        Some((stem, ext)) => format!("{stem}_{n}.{ext}"),
        None => format!("{name}_{n}"),
    }
}

/// Makes an empty scratch and answers with its name: the one asked for, or that with a number
/// when it is taken.
pub fn create(state: &AppState, name: &str) -> Result<String, String> {
    let name = plain(name)?;
    let dir = made(state)?;
    for n in 0..10_000 {
        let next = numbered(&name, n);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&next))
        {
            Ok(_) => return Ok(next),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // Windows says "access denied" for a folder of that name.
            Err(_) if dir.join(&next).exists() => continue,
            Err(e) => return Err(format!("Could not make {next}: {e}")),
        }
    }
    Err(format!("There are too many scratches named {name}"))
}

pub fn read(state: &AppState, name: &str) -> Result<FileRead, String> {
    edit::read_file_at(&made(state)?, &plain(name)?)
}

pub fn write(
    state: &AppState,
    name: &str,
    text: &str,
    expected: Option<&str>,
    new_shape: Option<(bool, bool)>,
) -> Result<String, String> {
    edit::write_file_at(&made(state)?, &plain(name)?, text, expected, new_shape)
}

/// Renames one, refused when the new name is taken. Answers with the new name.
pub fn rename(state: &AppState, from: &str, to: &str) -> Result<String, String> {
    fileops::rename(&state.pinned_to(made(state)?), &plain(from)?, &plain(to)?)
}

/// To the Trash. `to_trash` false deletes for good, which is for the tests.
pub fn delete(state: &AppState, names: &[String], to_trash: bool) -> Result<(), String> {
    let dir = made(state)?;
    let fulls = names
        .iter()
        .map(|name| fileops::existing(&dir, &plain(name)?))
        .collect::<Result<Vec<PathBuf>, String>>()?;
    if to_trash {
        return fileops::to_the_trash(&fulls);
    }
    for full in &fulls {
        std::fs::remove_file(full)
            .map_err(|e| format!("Could not delete {}: {e}", shown(full)))?;
    }
    Ok(())
}

fn shown(full: &Path) -> String {
    full.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::numbered;

    #[test]
    fn a_taken_name_gets_a_number_before_its_extension() {
        assert_eq!(numbered("scratch.json", 0), "scratch.json");
        assert_eq!(numbered("scratch.json", 2), "scratch_2.json");
        assert_eq!(numbered("notes", 1), "notes_1");
        assert_eq!(numbered(".env", 1), ".env_1");
    }
}
