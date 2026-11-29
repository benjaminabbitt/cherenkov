//! A GNU make jobserver as a run's CPU budget.
//!
//! Make, cargo and the tools they start share their parallelism through a
//! jobserver (<https://www.gnu.org/software/make/manual/html_node/POSIX-Jobserver.html>):
//! a pipe or a fifo holding one byte for each job that may run beyond the
//! one every client has implicitly. A client reads a byte before it starts
//! one more job and writes the same byte back when the job ends. A run
//! started under one ([`from_env`]) holds a token while a worker executes
//! ([`Throttled`]), so several runs and a hook, all under the same
//! jobserver, run no more workers at once than the jobserver's tokens and
//! their implicit ones.
//!
//! The protocol is spoken here, not by the `jobserver` crate: its
//! `from_env` takes ownership of the inherited file descriptors, which is
//! `unsafe`, and the workspace forbids `unsafe`. The descriptors are opened
//! again through `/dev/fd` instead, which names the same pipe. That crate
//! is what the tests hold this against.

mod throttled;

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use throttled::Throttled;

/// The variables a jobserver is named in, in the order cargo's `jobserver`
/// reads them.
/// How long a wait for a token sleeps between looks.
const LOOK: Duration = Duration::from_millis(5);

/// `O_NONBLOCK`.
const NONBLOCK: i32 = rustix::fs::OFlags::NONBLOCK.bits() as i32;

const VARIABLES: [&str; 3] = ["CARGO_MAKEFLAGS", "MAKEFLAGS", "MFLAGS"];

/// Why a jobserver the environment names could not be joined.
#[derive(Debug)]
pub struct Unusable {
    /// What it was named as.
    pub auth: String,
    pub cause: String,
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "jobserver {}: {}", self.auth, self.cause)
    }
}

impl std::error::Error for Unusable {}

/// How a jobserver is named.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Auth {
    /// Inherited descriptors: the read end, the write end.
    Fds(i32, i32),
    Fifo(PathBuf),
}

/// The last jobserver the make flags name, as written.
fn named(flags: &str) -> Option<&str> {
    flags
        .split_whitespace()
        .filter_map(|word| {
            word.strip_prefix("--jobserver-auth=")
                .or_else(|| word.strip_prefix("--jobserver-fds="))
        })
        .next_back()
}

fn parse(auth: &str) -> Result<Auth, String> {
    if let Some(path) = auth.strip_prefix("fifo:") {
        return Ok(Auth::Fifo(PathBuf::from(path)));
    }
    let (read, write) = auth
        .split_once(',')
        .ok_or_else(|| "neither `R,W` nor `fifo:PATH`".to_string())?;
    let fd = |text: &str| {
        text.parse::<i32>()
            .map_err(|_| format!("`{text}` is not a descriptor"))
    };
    let (read, write) = (fd(read)?, fd(write)?);
    if read < 0 || write < 0 {
        return Err("closed: the parent make did not pass it on".to_string());
    }
    Ok(Auth::Fds(read, write))
}

/// The reading end, which never blocks (a wait for a token also waits for
/// the implicit one to be free, which a blocked read could not see), and
/// the writing end.
fn open(auth: &Auth) -> io::Result<(File, File)> {
    let mut reading = OpenOptions::new();
    reading.read(true).custom_flags(NONBLOCK);
    let mut writing = OpenOptions::new();
    writing.write(true);
    match auth {
        Auth::Fds(read, write) => Ok((
            reading.open(format!("/dev/fd/{read}"))?,
            writing.open(format!("/dev/fd/{write}"))?,
        )),
        // A fifo opened for reading alone waits for a writer.
        Auth::Fifo(path) => Ok((
            reading.write(true).open(path)?,
            writing.read(true).open(path)?,
        )),
    }
}

/// The jobserver the environment names (`get` reads a variable), if it
/// names one. A name that cannot be joined (closed descriptors, a path that
/// does not open) is an error: the run goes on without a budget and says so.
pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Option<Throttle>, Unusable> {
    let Some(flags) = VARIABLES.iter().find_map(|name| get(name)) else {
        return Ok(None);
    };
    let Some(auth) = named(&flags) else {
        return Ok(None);
    };
    let unusable = |cause: String| Unusable {
        auth: auth.to_string(),
        cause,
    };
    let parsed = parse(auth).map_err(unusable)?;
    let (read, write) = open(&parsed).map_err(|e| unusable(e.to_string()))?;
    Ok(Some(Throttle {
        implicit: AtomicBool::new(false),
        read,
        write,
    }))
}

/// A jobserver joined: the process's implicit token and the jobserver's.
pub struct Throttle {
    /// The implicit token is held.
    implicit: AtomicBool,
    read: File,
    write: File,
}

/// What a hold gives back when it ends.
enum Kind {
    Implicit,
    /// The byte read, which is what is written back.
    Token(u8),
    /// The jobserver failed to give one (it was closed): the work went on.
    None,
}

/// What a look at the jobserver found.
enum Look {
    Token(u8),
    Empty,
    /// The other end is closed.
    Gone,
}

/// The right to run one worker. Dropping it gives the token back.
pub struct Hold {
    throttle: Arc<Throttle>,
    kind: Kind,
}

impl Throttle {
    /// Wait for the right to run one worker: the implicit token when it is
    /// free, else one of the jobserver's, whichever comes first. A
    /// jobserver that cannot give one (its other end is gone) does not stop
    /// the work.
    pub fn hold(self: &Arc<Self>) -> Hold {
        let kind = loop {
            if self.implicit_free() {
                break Kind::Implicit;
            }
            match self.look() {
                Look::Token(byte) => break Kind::Token(byte),
                Look::Gone => break Kind::None,
                Look::Empty => std::thread::sleep(LOOK),
            }
        };
        Hold {
            throttle: self.clone(),
            kind,
        }
    }

    /// Take the implicit token if it is free.
    fn implicit_free(&self) -> bool {
        self.implicit
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Read a byte if the jobserver has one.
    fn look(&self) -> Look {
        let mut byte = [0u8; 1];
        loop {
            return match (&self.read).read(&mut byte) {
                Ok(1) => Look::Token(byte[0]),
                Ok(_) => Look::Gone,
                Err(e) if e.kind() == ErrorKind::WouldBlock => Look::Empty,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => Look::Gone,
            };
        }
    }

    fn give(&self, byte: u8) {
        let _ = (&self.write).write_all(&[byte]);
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        match self.kind {
            Kind::Implicit => self.throttle.implicit.store(false, Ordering::Release),
            Kind::Token(byte) => self.throttle.give(byte),
            Kind::None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Auth, named, parse};
    use std::path::PathBuf;

    #[test]
    fn test_the_last_jobserver_the_flags_name_is_the_one() {
        assert_eq!(
            named("w --jobserver-auth=3,4 -j8 --jobserver-auth=5,6"),
            Some("5,6")
        );
        assert_eq!(named("--jobserver-fds=7,8"), Some("7,8"));
        assert_eq!(named("w -j8"), None);
    }

    #[test]
    fn test_descriptors_and_fifos_are_parsed_and_closed_ones_refused() {
        assert_eq!(parse("3,4"), Ok(Auth::Fds(3, 4)));
        assert_eq!(
            parse("fifo:/tmp/x"),
            Ok(Auth::Fifo(PathBuf::from("/tmp/x")))
        );
        assert!(parse("-2,-2").is_err());
        assert!(parse("3").is_err());
        assert!(parse("a,b").is_err());
    }
}
