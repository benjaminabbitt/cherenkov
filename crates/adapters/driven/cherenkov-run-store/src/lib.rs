//! Where a run's streams are kept. The run application asks only for
//! angzarr's store ports (`RunStore` in `cherenkov-embedded-edge`), so any
//! store with them serves: angzarr's SQLite store ([`open`]) in a file under
//! the project, which keeps a run past the process (a killed run is resumed
//! by the next, `layer::start`), or angzarr-ports' in-memory store
//! ([`memory`]), which keeps one for the process's life.

pub mod lock;

use std::io;
use std::path::{Path, PathBuf};

use angzarr_ports::StoreError;
use angzarr_ports::memory::MemoryStore;

pub use angzarr_store_sqlite::SqliteStore;

/// The en-US messages of the errors a store can fail with, for the program
/// that renders them.
pub const CATALOG_SOURCES: [(&str, &str); 1] = [angzarr_store_sqlite::EN_US];

/// The store a run is kept in when it need not outlive the process: in
/// memory, empty.
pub fn memory() -> MemoryStore {
    MemoryStore::new()
}

/// The durable store in the file at `path`: made if it is not there (its
/// directory is the caller's to make), migrated if an earlier build made it.
/// A file that is not a store is refused and left as it is. One process
/// writes a store at a time.
pub async fn open(path: &Path) -> Result<SqliteStore, StoreError> {
    SqliteStore::open(path).await
}

/// Where a project's store is: `.cherenkov/store/runs.sqlite` under its
/// root. Nothing is made.
pub fn project_store(root: &Path) -> PathBuf {
    root.join(".cherenkov").join("store").join("runs.sqlite")
}

/// Where a project's store is, as [`project_store`] says. The directory is
/// made and its `.gitignore` names the store's files ([`ignore_store`]).
pub fn in_project(root: &Path) -> io::Result<PathBuf> {
    let store = project_store(root);
    if let Some(directory) = store.parent() {
        std::fs::create_dir_all(directory)?;
    }
    ignore_store(&store)?;
    Ok(store)
}

/// The marker line above the entries Cherenkov writes to a `.gitignore`.
const MARKER: &str = "# cherenkov store";

/// The `.gitignore` lines that name the files of the store at a file named
/// `name`, each anchored to the directory: the file, SQLite's `-wal` and
/// `-shm`, the lock and the holder's record ([`lock`]) and angzarr's
/// migration backups (`<name>.pre-<level>-<time>`).
fn store_entries(name: &str) -> Vec<String> {
    ["", "-wal", "-shm", ".lock", ".holder", ".pre-*"]
        .iter()
        .map(|suffix| format!("/{name}{suffix}"))
        .collect()
}

/// `existing` (a `.gitignore`'s text) with the lines of `entries` it lacks
/// added at the end, after the marker, and the `*` line an earlier Cherenkov
/// wrote (a first line of `*`) replaced by them. Every other line stays where
/// it is; the text ends in a newline. Unchanged when it has every entry.
fn with_entries(existing: &str, entries: &[String]) -> String {
    let mut lines: Vec<&str> = existing.lines().collect();
    let old_star = lines.first().is_some_and(|l| l.trim() == "*");
    let missing: Vec<&String> = entries
        .iter()
        .filter(|e| !lines.iter().any(|l| l.trim() == e.as_str()))
        .collect();
    if missing.is_empty() && !old_star {
        return existing.to_owned();
    }
    let mut added: Vec<&str> = Vec::new();
    if !lines.iter().any(|l| l.trim() == MARKER) {
        added.push(MARKER);
    }
    added.extend(missing.iter().map(|e| e.as_str()));
    if old_star {
        lines.splice(0..1, added);
    } else {
        lines.extend(added);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// Make the `.gitignore` in the directory of the store file `store` name the
/// store's own files, so none is committed by accident: added to what the
/// file holds (nothing else is changed or reordered), once however often it is
/// called. The `*` an earlier version wrote is replaced by the names. No file
/// outside the store's directory is touched, and the directory must exist.
pub fn ignore_store(store: &Path) -> io::Result<()> {
    let Some(name) = store.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a store path names a file",
        ));
    };
    let directory = store
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let ignore = directory.join(".gitignore");
    let existing = match std::fs::read_to_string(&ignore) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let text = with_entries(&existing, &store_entries(&name));
    if text != existing {
        std::fs::write(&ignore, text)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;
