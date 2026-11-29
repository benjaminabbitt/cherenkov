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
//! # Joining
//!
//! The `jobserver` crate joins a fifo only through the process's
//! environment, which a process cannot change for itself safely. So a run
//! that inherited no jobserver makes the directory and fifo ([`reexec_shared`])
//! and replaces itself with itself, the environment naming the fifo
//! (`MAKEFLAGS`, or `CARGO_MAKEFLAGS` when that is set) and the directory
//! (`CHERENKOV_SHARED_JOBSERVER`); the new process joins it at its start like
//! any inherited jobserver, and, the marker being valid ([`marked`]: the
//! user's own directory, its fifo ours, named by the variable the crate
//! read), as a member of the shared one: sizes it, repairs it, registers.
//! A re-execution that does not end in a join is not repeated.
//!
//! # Size
//!//!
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
use std::os::unix::process::CommandExt;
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

/// The variable naming the shared jobserver's directory to the process
/// that was re-executed to join it.
const MARKER: &str = "CHERENKOV_SHARED_JOBSERVER";

/// Set on the re-execution, so that one that did not end in a join is not
/// tried again.
const ATTEMPT: &str = "CHERENKOV_SHARED_JOBSERVER_EXEC";

/// With no jobserver inherited, make the shared one's directory and fifo and
/// replace this process with itself (same arguments, working directory and
/// environment) with the fifo named in `CARGO_MAKEFLAGS` (when set) or
/// `MAKEFLAGS` and the directory in a marker: the `jobserver` crate joins a
/// fifo only through the environment, which a process cannot safely change
/// for itself, and the re-executed process joins it at its start (`from_env`).
///
/// `None` when this process is that re-execution (it is not tried twice);
/// else it returns only if the jobserver could not be made or the exec
/// failed, with the cause: the run goes on with no shared budget.
pub fn reexec_shared() -> Option<String> {
    if std::env::var_os(ATTEMPT).is_some() {
        return None;
    }
    let dir = default_location();
    let failure = exec_into(&dir);
    Some(format!(
        "the shared jobserver at {}: {failure}",
        dir.display()
    ))
}

/// Make the directory and fifo, then exec: what comes back is why not.
fn exec_into(dir: &Path) -> std::io::Error {
    match made(dir) {
        Ok(()) => reexecuted(dir),
        Err(e) => e,
    }
}

fn made(dir: &Path) -> std::io::Result<()> {
    let fs = seam()?;
    prepare(dir)?;
    let _creating = file_lock::lock_within(&fs, &dir.join("create.lock"), JOIN_WAIT)
        .map_err(std::io::Error::other)?;
    ensure_fifo(&dir.join("fifo"))
}

/// This program again, naming the shared jobserver; only an error returns.
fn reexecuted(dir: &Path) -> std::io::Error {
    let variable = if std::env::var_os("CARGO_MAKEFLAGS").is_some() {
        "CARGO_MAKEFLAGS"
    } else {
        "MAKEFLAGS"
    };
    let flags = std::env::var(variable).unwrap_or_default();
    let flags = format!("{flags} --jobserver-auth={}", auth(dir));
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return e,
    };
    let mut args = std::env::args_os();
    let mut command = std::process::Command::new(exe);
    if let Some(argv0) = args.next() {
        command.arg0(argv0);
    }
    command
        .args(args)
        .env(variable, flags.trim_start())
        .env(MARKER, dir)
        .env(ATTEMPT, "1");
    command.exec()
}

/// `fifo:PATH` of the shared jobserver at `dir`.
fn auth(dir: &Path) -> String {
    format!("fifo:{}", dir.join("fifo").display())
}

/// The shared jobserver's directory, when the environment's marker names it
/// and what the crate read (`var`: the variable and its value) names its
/// fifo. The marker must be the user's own directory, as [`location`] has
/// it, made `0700` and the user's, and its fifo a fifo the user owns; else a
/// stray marker is no marker, and the jobserver the environment names is
/// taken as any other inherited one is.
pub(crate) fn marked(var: Option<&(&'static str, std::ffi::OsString)>) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os(MARKER)?);
    let (_, value) = var?;
    let names = value
        .to_str()?
        .split_whitespace()
        .any(|word| word.strip_prefix("--jobserver-auth=") == Some(&auth(&dir)));
    let fifo = std::fs::symlink_metadata(dir.join("fifo")).ok()?;
    let ours = dir == default_location()
        && fifo.file_type().is_fifo()
        && fifo.uid() == rustix::process::getuid().as_raw()
        && own(&dir, 0o077).is_ok();
    (names && ours).then_some(dir)
}

/// A run that was re-executed to join the shared jobserver and found its
/// environment does not name it: the cause.
pub(crate) fn after_reexec() -> Option<String> {
    std::env::var_os(ATTEMPT).map(|_| {
        "the shared jobserver was not named by the environment after the run re-executed itself"
            .to_string()
    })
}

/// Join the shared jobserver at `dir` through `client` (the fifo, opened
/// from the environment): size it, repair it, register.
pub(crate) fn enter(dir: &Path, client: Client, size: usize) -> Result<Throttle, Unusable> {
    member(dir, client, size).map_err(|e| Unusable {
        cause: format!("the shared jobserver at {}: {e}", dir.display()),
    })
}

fn member(dir: &Path, client: Client, size: usize) -> std::io::Result<Throttle> {
    let fs = seam()?;
    let holders = prepare(dir)?;
    let _joining: Locked = file_lock::lock_within(&fs, &dir.join("create.lock"), JOIN_WAIT)
        .map_err(std::io::Error::other)?;
    settle(ledger::scan(&fs, &holders)?, &client, size)?;
    let ledger = Arc::new(Ledger::register(&fs, &holders)?);
    Throttle::recorded(client, ledger, dir.to_path_buf())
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
