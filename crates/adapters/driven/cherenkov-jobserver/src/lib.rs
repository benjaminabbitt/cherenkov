//! A GNU make jobserver as a run's CPU budget.
//!
//! Make, cargo and the tools they start share their parallelism through a
//! jobserver: tokens, one for each job that may run beyond the one every
//! client has implicitly. A run started under one ([`from_env`]) holds a
//! token while a worker executes ([`Throttled`]), so several runs and a
//! hook, all under the same jobserver, run no more workers at once than its
//! tokens and their implicit ones. The protocol (pipes, fifos, named
//! semaphores) is the `jobserver` crate's; this is the seam: the implicit
//! token, the one `allow(unsafe_code)` the crate's `from_env` needs, and the
//! per-user shared jobserver ([`shared`]) a run under none joins.

mod ledger;
mod shared;
mod throttled;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use jobserver::{Acquired, Client, FromEnv, FromEnvErrorKind, HelperThread};

use ledger::Ledger;
pub use shared::{default_location, location, reexec_shared};
pub use throttled::Throttled;

/// Why a jobserver the environment names could not be joined.
#[derive(Debug)]
pub struct Unusable {
    pub cause: String,
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.cause)
    }
}

impl std::error::Error for Unusable {}

/// The jobserver this process's environment names (`CARGO_MAKEFLAGS`,
/// `MAKEFLAGS`, `MFLAGS`), if it names one. One that cannot be joined
/// (closed or non-pipe descriptors, a path that does not open) is an error:
/// the run goes on without a budget and says so.
///
/// One it names may be the shared jobserver this process was re-executed
/// into ([`reexec_shared`]): the marker says so and is validated
/// ([`shared::marked`]), and then the run joins it as a member ([`shared`]
/// module: `size` tokens when it makes the fifo) and its [`Throttle`] says
/// where ([`Throttle::shared_at`]).
///
/// Call it once, early (the run does, before it opens anything of its own).
pub fn from_env(size: usize) -> Result<Option<Throttle>, Unusable> {
    let found = inherited();
    let unusable = |cause: String| Unusable { cause };
    match found.client {
        Ok(client) => match shared::marked(found.var.as_ref()) {
            Some(dir) => shared::enter(&dir, client, size.max(1)),
            None => Throttle::new(client).map_err(|e| unusable(e.to_string())),
        }
        .map(Some),
        Err(e) => match e.kind() {
            FromEnvErrorKind::NoEnvVar | FromEnvErrorKind::NoJobserver => {
                shared::after_reexec().map_or(Ok(None), |cause| Err(unusable(cause)))
            }
            _ => Err(unusable(e.to_string())),
        },
    }
}

/// The only `unsafe` of the workspace: the jobserver the environment names,
/// joined by the `jobserver` crate.
///
/// `Client::from_env_ext` is `unsafe`; its documented contract is: "This
/// function is `unsafe` to call on Unix specifically as it transitively
/// requires usage of the `from_raw_fd` function, which is itself unsafe in
/// some circumstances. It's recommended to call this function very early in
/// the lifetime of a program before any other file descriptors are opened.
/// That way you can make sure to take ownership properly of the file
/// descriptors passed down, if any. It is ok to call this function any
/// number of times."
#[allow(unsafe_code)]
fn inherited() -> FromEnv {
    // SAFETY: the process joins the jobserver once, at the start of a run,
    // before it opens any file of its own (`from_env`'s caller is the run's
    // start: the store, the build and the debuggers all come after). The
    // descriptors `--jobserver-auth=R,W` names are therefore the ones the
    // parent passed, not ones this process has since opened, so taking
    // ownership of them is sound. `check_pipe` makes the crate refuse a
    // descriptor that is not a pipe.
    unsafe { Client::from_env_ext(true) }
}

/// A token a worker runs on.
enum Token {
    /// The process's own.
    Implicit,
    /// One of the jobserver's, given back to it when dropped.
    Given { _given: Given },
    /// The jobserver failed to give one (its other end is gone): the work
    /// goes on, unbudgeted.
    Unbudgeted,
}

/// A token of the jobserver a worker holds. In the shared jobserver the
/// run's ledger says so while it does: recorded when read, and dropped from
/// the record before it is written back (field order: `drop` runs first).
struct Given {
    ledger: Option<Arc<Ledger>>,
    _acquired: Acquired,
}

impl Given {
    fn new(acquired: Acquired, ledger: Option<Arc<Ledger>>) -> Given {
        if let Some(ledger) = &ledger {
            ledger.took();
        }
        Given {
            ledger,
            _acquired: acquired,
        }
    }
}

impl Drop for Given {
    fn drop(&mut self) {
        if let Some(ledger) = &self.ledger {
            ledger.returned();
        }
    }
}

/// What the waiting workers and the helper thread share.
#[derive(Default)]
struct Tokens {
    state: Mutex<Free>,
    freed: Condvar,
}

#[derive(Default)]
struct Free {
    /// Tokens no worker is running on.
    free: Vec<Token>,
    /// Workers waiting for one.
    wanting: usize,
}

impl Tokens {
    fn locked(&self) -> MutexGuard<'_, Free> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A worker is done with `token`, or the jobserver gave one: a worker
    /// still without one has it, else a jobserver's goes back to the
    /// jobserver at once.
    fn give(&self, token: Token) {
        let mut state = self.locked();
        if state.free.len() >= state.wanting && matches!(token, Token::Given { .. }) {
            drop(state);
            drop(token);
            return;
        }
        state.free.push(token);
        drop(state);
        self.freed.notify_all();
    }
}

/// A jobserver joined: the process's implicit token and the jobserver's.
/// A token is asked of the jobserver when a worker waits for one (by a
/// helper thread, the crate's way to wait for a pipe and for the implicit
/// token's release at once); the helper installs a `SIGUSR1` handler that
/// does nothing, with which it interrupts its own read when it ends.
pub struct Throttle {
    tokens: Arc<Tokens>,
    helper: Mutex<HelperThread>,
    /// Keeps the run's place in the shared jobserver's ledger while it lives.
    _ledger: Option<Arc<Ledger>>,
    /// The shared jobserver's directory, when this is a member of it.
    shared: Option<PathBuf>,
}

/// The right to run one worker. Dropping it gives the token back.
pub struct Hold {
    tokens: Arc<Tokens>,
    token: Option<Token>,
}

impl Throttle {
    /// The budget `client`'s jobserver gives, with the process's implicit
    /// token to start.
    pub fn new(client: Client) -> std::io::Result<Throttle> {
        Throttle::build(client, true, None)
    }

    /// A budget of the shared jobserver: no implicit token (the run is not
    /// under a job of any other client), so every worker runs on one of its
    /// tokens, which `ledger` records.
    fn recorded(client: Client, ledger: Arc<Ledger>, dir: PathBuf) -> std::io::Result<Throttle> {
        let mut throttle = Throttle::build(client, false, Some(ledger))?;
        throttle.shared = Some(dir);
        Ok(throttle)
    }

    /// The directory of the shared jobserver this budget is a member of.
    pub fn shared_at(&self) -> Option<&Path> {
        self.shared.as_deref()
    }

    fn build(
        client: Client,
        implicit: bool,
        ledger: Option<Arc<Ledger>>,
    ) -> std::io::Result<Throttle> {
        let tokens = Arc::new(Tokens::default());
        if implicit {
            tokens.locked().free.push(Token::Implicit);
        }
        let arrived = tokens.clone();
        let recording = ledger.clone();
        let helper = client.into_helper_thread(move |acquired| {
            let token = acquired.map_or(Token::Unbudgeted, |acquired| Token::Given {
                _given: Given::new(acquired, recording.clone()),
            });
            arrived.give(token);
        })?;
        Ok(Throttle {
            tokens,
            helper: Mutex::new(helper),
            _ledger: ledger,
            shared: None,
        })
    }

    /// Wait for the right to run one worker: a token no worker runs on,
    /// else one asked of the jobserver.
    pub fn hold(self: &Arc<Self>) -> Hold {
        let mut state = self.tokens.locked();
        if let Some(token) = state.free.pop() {
            return self.held(token);
        }
        state.wanting += 1;
        self.helper
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .request_token();
        let mut state = loop {
            state = self
                .tokens
                .freed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            if !state.free.is_empty() {
                break state;
            }
        };
        state.wanting -= 1;
        let token = state.free.pop().unwrap_or(Token::Unbudgeted);
        drop(state);
        self.held(token)
    }

    fn held(&self, token: Token) -> Hold {
        Hold {
            tokens: self.tokens.clone(),
            token: Some(token),
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            self.tokens.give(token);
        }
    }
}
