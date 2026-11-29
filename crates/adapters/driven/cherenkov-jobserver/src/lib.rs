//! A GNU make jobserver as a run's CPU budget.
//!
//! Make, cargo and the tools they start share their parallelism through a
//! jobserver: tokens, one for each job that may run beyond the one every
//! client has implicitly. A run started under one ([`from_env`]) holds a
//! token while a worker executes ([`Throttled`]), so several runs and a
//! hook, all under the same jobserver, run no more workers at once than its
//! tokens and their implicit ones. The protocol (pipes, fifos, named
//! semaphores) is the `jobserver` crate's; this is the seam: the implicit
//! token, and the one `unsafe` call the crate's `from_env` needs.

mod throttled;

use std::sync::Arc;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use jobserver::{Acquired, Client, FromEnvErrorKind, HelperThread};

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
/// Call it once, early (the run does, before it opens anything of its own).
pub fn from_env() -> Result<Option<Throttle>, Unusable> {
    match inherited() {
        Ok(client) => Throttle::new(client).map(Some).map_err(|e| Unusable {
            cause: e.to_string(),
        }),
        Err(e) => match e.kind() {
            FromEnvErrorKind::NoEnvVar | FromEnvErrorKind::NoJobserver => Ok(None),
            _ => Err(Unusable {
                cause: e.to_string(),
            }),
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
fn inherited() -> Result<Client, jobserver::FromEnvError> {
    // SAFETY: the process joins the jobserver once, at the start of a run,
    // before it opens any file of its own (`from_env`'s caller is the run's
    // start: the store, the build and the debuggers all come after). The
    // descriptors `--jobserver-auth=R,W` names are therefore the ones the
    // parent passed, not ones this process has since opened, so taking
    // ownership of them is sound. `check_pipe` makes the crate refuse a
    // descriptor that is not a pipe.
    unsafe { Client::from_env_ext(true).client }
}

/// A token a worker runs on.
enum Token {
    /// The process's own.
    Implicit,
    /// One of the jobserver's, given back to it when dropped.
    Given { _acquired: Acquired },
    /// The jobserver failed to give one (its other end is gone): the work
    /// goes on, unbudgeted.
    Unbudgeted,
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
        let tokens = Arc::new(Tokens::default());
        tokens.locked().free.push(Token::Implicit);
        let arrived = tokens.clone();
        let helper = client.into_helper_thread(move |acquired| {
            let token = acquired.map_or(Token::Unbudgeted, |_acquired| Token::Given { _acquired });
            arrived.give(token);
        })?;
        Ok(Throttle {
            tokens,
            helper: Mutex::new(helper),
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
