//! The per-user shared jobserver: a GNU make fifo jobserver at a well-known
//! directory that every run on the machine joins, so that runs started from
//! different sessions share one budget, and that make, cargo and ninja can
//! join too (the runs' children are given it:
//! `MAKEFLAGS=--jobserver-auth=fifo:<dir>/fifo`).
//!
//! # The directory
//!
//! `$XDG_RUNTIME_DIR/cherenkov/jobserver` (the per-user runtime directory,
//! which the system clears at the user's last logout), else
//! `<temp dir>/cherenkov-<uid>/jobserver`. It is made `0700`; one that is not
//! the user's own, or that others can write, is refused (the fallback is in a
//! directory every user can write). It holds:
//!
//! - `fifo`: the jobserver, a POSIX fifo holding one byte for each free token;
//! - `create.lock`: taken, with `flock(2)`, to join (creating the fifo,
//!   sizing it, repairing it, registering) so that runs starting together
//!   create one fifo and size it once;
//! - `holders/<pid>-<ns>`: the ledger (see [`crate::ledger`]).
//!
//! # Size
//!
//! A fifo's bytes live only while some process has it open: when the last
//! run ends the tokens are gone, though the file stays. So the first run to
//! join while no other is alive tops the fifo up to the machine's cores
//! (`size`, which is `std::thread::available_parallelism` for the run); the
//! later ones join what is there. A run is not under a job of any other
//! client, so it has no implicit token: every worker runs on a token, and the
//! runs together run at most `size` workers at once.
//!
//! # Repair
//!
//! A run killed while holding tokens cannot give them back. Each run keeps a
//! locked file in `holders/` saying how many tokens it holds; a run joining
//! finds the files it can lock (their runs are dead) and writes those
//! tokens back to the fifo, when another run is alive to have kept the fifo's
//! bytes. When none is, the fifo is topped up to `size` and the dead runs'
//! files are dropped. The ledger's own account says where this is
//! approximate.
//!
//! To reset: end every run, then delete the directory. Deleting it under a
//! live run leaves that run on a fifo no later run joins.

use std::ffi::OsStr;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use file_lock::Locked;
use jobserver::Client;
use rustix::fs::{CWD, FileType, Mode, mknodat};

use crate::ledger::{self, Found, Ledger};
use crate::{Throttle, Unusable};

/// How long a run waits to join while another does.
const JOIN_WAIT: Duration = Duration::from_secs(30);

/// The shared jobserver's directory for a user: under `runtime` (the
/// `XDG_RUNTIME_DIR`) when it names an absolute path, else under `temp`.
pub fn location(runtime: Option<&OsStr>, temp: &Path, uid: u32) -> PathBuf {
    match runtime.map(Path::new).filter(|p| p.is_absolute()) {
        Some(runtime) => runtime.join("cherenkov").join("jobserver"),
        None => temp.join(format!("cherenkov-{uid}")).join("jobserver"),
    }
}

/// [`location`] for this process's user and environment.
pub fn default_location() -> PathBuf {
    location(
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        &std::env::temp_dir(),
        rustix::process::getuid().as_raw(),
    )
}

/// Join the shared jobserver at `dir`, making it (and sizing it to `size`
/// tokens) when no run is alive, and repairing it of the tokens of the runs
/// that ended holding some. Call it once, in a process that has started no
/// thread, as it names the jobserver to the process's children through the
/// environment.
pub fn shared(dir: &Path, size: usize) -> Result<Throttle, Unusable> {
    join(dir, size.max(1)).map_err(|e| Unusable {
        cause: format!("the shared jobserver at {}: {e}", dir.display()),
    })
}

fn join(dir: &Path, size: usize) -> std::io::Result<Throttle> {
    let fs = seam()?;
    let holders = prepare(dir)?;
    let _joining: Locked = file_lock::lock_within(&fs, &dir.join("create.lock"), JOIN_WAIT)
        .map_err(std::io::Error::other)?;
    let fifo = dir.join("fifo");
    ensure_fifo(&fifo)?;
    let client = crate::joined_fifo(&fifo).map_err(|u| std::io::Error::other(u.cause))?;
    settle(ledger::scan(&fs, &holders)?, &client, size)?;
    let ledger = Arc::new(Ledger::register(&fs, &holders)?);
    Throttle::recorded(client, ledger)
}

/// The file-system seam the locks are taken through.
fn seam() -> std::io::Result<file_system::Os> {
    file_system::Os::new(os::host(), &std::env::current_dir()?)
}

/// `dir` and its `holders`, the user's alone.
fn prepare(dir: &Path) -> std::io::Result<PathBuf> {
    let holders = dir.join("holders");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&holders)?;
    own(dir, 0o077)?;
    // Whoever owns the directory it is in could swap it for their own.
    if let Some(parent) = dir.parent() {
        own(parent, 0)?;
    }
    Ok(holders)
}

/// `dir` is the user's, and none of the permission bits in `denied` are set.
fn own(dir: &Path, denied: u32) -> std::io::Result<()> {
    let meta = std::fs::metadata(dir)?;
    if meta.uid() != rustix::process::getuid().as_raw() || meta.mode() & denied != 0 {
        return Err(std::io::Error::other(format!(
            "{} is not the user's alone",
            dir.display()
        )));
    }
    Ok(())
}

fn ensure_fifo(fifo: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(fifo) {
        Ok(meta) if meta.file_type().is_fifo() => Ok(()),
        Ok(_) => Err(std::io::Error::other(format!(
            "{} is not a fifo",
            fifo.display()
        ))),
        Err(_) => mknodat(CWD, fifo, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0)
            .map_err(std::io::Error::from),
    }
}

/// The fifo made right for the run joining: another run alive kept its
/// bytes, so the dead runs' tokens are written back; none alive, it is
/// topped up to `size`, which has them all.
fn settle(found: Found, client: &Client, size: usize) -> std::io::Result<()> {
    if found.live == 0 {
        for _ in client.available()?..size {
            client.release_raw()?;
        }
    } else {
        for dead in &found.dead {
            for _ in 0..dead.held {
                client.release_raw()?;
            }
        }
    }
    for dead in found.dead {
        dead.forget();
    }
    Ok(())
}
