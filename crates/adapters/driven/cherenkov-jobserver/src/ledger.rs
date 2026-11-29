//! The holders' ledger of the shared jobserver: one file for each run that
//! has joined, named `<pid>-<nanoseconds>`, locked by its run for as long as
//! the run lives (rust-support's `file-lock`: `flock(2)`, which the operating
//! system releases when the process ends, however it ends) and holding, as a
//! versioned TOML document, how many of the jobserver's tokens the run holds.
//!
//! A lock that can be taken is a dead run's, and the tokens its record says
//! it held go back to the jobserver ([`scan`]).
//!
//! Where this is approximate (a record is kept in step with the tokens, it
//! is not atomic with them):
//!
//! - a token is recorded *after* it is read from the jobserver, and a
//!   token's record is dropped *before* it is written back; so a run killed
//!   in the instant between the two steps has a token the record does not
//!   say, and that token is lost until the jobserver is rebuilt (the next
//!   run that finds no other run alive tops the jobserver up to its size).
//!   The record never says more than the run holds, so repair never
//!   returns a token twice. At most one token is in flight in a run at a
//!   time (the helper thread reads one and records it before it reads the
//!   next), so a kill loses at most one token, and only inside that window;
//! - a record that cannot be written (a full disk) is dropped, not retried;
//! - a record that cannot be read (a run killed while creating its file)
//!   counts as holding nothing.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use file_lock::{LockError, Locked};
use file_system::Fs;
use serde::{Deserialize, Serialize};
use tidemark::Registry;
use tidemark_files::{Layout, load};
use tidemark_toml::Toml;

/// The record at version 1: who holds, and how many tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HolderV1 {
    pub version: u32,
    pub pid: u32,
    pub held: usize,
}

/// The record's current type: the one place that changes with version 2.
pub(crate) type Holder = HolderV1;

fn registry() -> Registry<Holder> {
    Registry::<Holder>::builder(1, 1)
        .build()
        .expect("a registry of one version")
}

fn layout() -> Layout<Toml> {
    Layout::new(Toml).root_key("version").at::<HolderV1>(1)
}

/// The record's text, always the same length so that it is overwritten in
/// place by one `write`: a run killed between two syscalls leaves the old
/// record or the new, never half of either.
fn text(pid: u32, held: usize) -> String {
    format!("version = 1\npid = {pid:>10}\nheld = {held:>10}\n")
}

/// One run's membership: its locked file and the tokens it says it holds.
pub(crate) struct Ledger {
    file: File,
    pid: u32,
    held: Mutex<usize>,
    _locked: Locked,
}

impl Ledger {
    /// Join: a new holder file in `holders`, locked, holding nothing.
    pub fn register(fs: &dyn Fs, holders: &Path) -> std::io::Result<Ledger> {
        let pid = std::process::id();
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = holders.join(format!("{pid}-{at}"));
        let locked =
            file_lock::lock_within(fs, &path, Duration::ZERO).map_err(std::io::Error::other)?;
        let file = std::fs::OpenOptions::new().write(true).open(&path)?;
        file.write_all_at(text(pid, 0).as_bytes(), 0)?;
        Ok(Ledger {
            file,
            pid,
            held: Mutex::new(0),
            _locked: locked,
        })
    }

    /// A token was read from the jobserver.
    pub fn took(&self) {
        self.adjust(|held| held + 1);
    }

    /// A token is about to be written back.
    pub fn returned(&self) {
        self.adjust(|held| held.saturating_sub(1));
    }

    fn adjust(&self, to: impl FnOnce(usize) -> usize) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        *held = to(*held);
        // Best effort: see the module's account of what a missed write costs.
        drop(self.file.write_all_at(text(self.pid, *held).as_bytes(), 0));
    }
}

/// A run that ended without giving its tokens back: its file stays, locked
/// by the scan, until the tokens are written back and it is [`Dead::forget`]ten,
/// so a scan that is itself killed in between leaves the record to the next.
pub(crate) struct Dead {
    path: PathBuf,
    /// The tokens its record says it held.
    pub held: usize,
    _locked: Locked,
}

impl Dead {
    pub fn forget(self) {
        drop(std::fs::remove_file(&self.path));
    }
}

/// What a scan of the holders found.
#[derive(Default)]
pub(crate) struct Found {
    /// Runs alive: holders whose lock another process holds.
    pub live: usize,
    pub dead: Vec<Dead>,
}

/// The holder files of `holders`, sorted into live runs and dead ones. A
/// file whose lock cannot be taken belongs to a live run. The caller holds
/// the directory's creation lock, so no run is between creating its file
/// and locking it.
pub(crate) fn scan(fs: &dyn Fs, holders: &Path) -> std::io::Result<Found> {
    let mut found = Found::default();
    for entry in std::fs::read_dir(holders)?.flatten() {
        let path = entry.path();
        match file_lock::lock_within(fs, &path, Duration::ZERO) {
            Ok(locked) => found.dead.push(Dead {
                held: read_held(fs, &path),
                path,
                _locked: locked,
            }),
            Err(LockError::Timeout { .. }) => found.live += 1,
            Err(_) => {}
        }
    }
    Ok(found)
}

fn read_held(fs: &dyn Fs, path: &Path) -> usize {
    load(fs, path, &layout(), &registry()).map_or(0, |loaded| loaded.migrated.object.held)
}
