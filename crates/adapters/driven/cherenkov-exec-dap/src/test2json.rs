//! A Go test binary's progress, as `go tool test2json` reports it: the
//! binary runs with `-test.v=test2json`, its output goes through a
//! `test2json` child, and each test's terminal event (an `Action` of `pass`,
//! `fail` or `skip` naming a `Test`) is one completion. Only `Action` and
//! `Test` are read, of lines that are JSON objects; every other line, and
//! every other field, is ignored.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cherenkov_run_ports::executor::ExecError;

use crate::error::Session;

/// How long the tool is given to end by itself once it has nothing more to
/// read; then it is killed.
const ENDS: Duration = Duration::from_secs(5);

/// A test that finished: its name, and whether it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completed {
    pub test: String,
    pub failed: bool,
}

/// The completion a line of test2json output reports, if it reports one.
pub fn completed_of(line: &str) -> Option<Completed> {
    let event: serde_json::Value = serde_json::from_str(line).ok()?;
    let test = event.get("Test")?.as_str().filter(|t| !t.is_empty())?;
    let failed = match event.get("Action")?.as_str()? {
        "pass" | "skip" => false,
        "fail" => true,
        _ => return None,
    };
    Some(Completed {
        test: test.to_string(),
        failed,
    })
}

/// What the events read so far say.
#[derive(Default)]
pub struct Seen {
    completed: AtomicUsize,
    failed: Mutex<Vec<String>>,
}

impl Seen {
    /// Tests completed so far, passed, failed or skipped.
    pub fn completed(&self) -> usize {
        self.completed.load(Ordering::SeqCst)
    }

    /// The tests that failed, in the order their events came.
    pub fn failed(&self) -> Vec<String> {
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn note(&self, done: &Completed) {
        self.completed.fetch_add(1, Ordering::SeqCst);
        if done.failed {
            self.failed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(done.test.clone());
        }
    }
}

/// The `test2json` tool of the Go toolchain `go` belongs to.
/// It is asked of the toolchain `go` names (`go env GOTOOLDIR`), never searched for:
/// the Go the run uses is the Go that reads the program. A toolchain
/// without it is [`Session::NoTest2Json`], not a run without progress; a
/// toolchain that cannot be asked is [`Session::GoEnv`].
pub fn tool_of(go: &Path) -> Result<PathBuf, ExecError> {
    let tool_name = go.display().to_string();
    let go_env = |detail: String| {
        ExecError::of(&Session::GoEnv {
            tool: tool_name.clone(),
            detail,
        })
    };
    let asked = Command::new(go)
        .args(["env", "GOTOOLDIR"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| go_env(e.to_string()))?;
    if !asked.status.success() {
        return Err(go_env(format!(
            "{}: {}",
            asked.status,
            String::from_utf8_lossy(&asked.stderr).trim()
        )));
    }
    let dir = String::from_utf8_lossy(&asked.stdout).trim().to_string();
    let tool = Path::new(&dir).join("test2json");
    if dir.is_empty() || !tool.is_file() {
        return Err(ExecError::of(&Session::NoTest2Json {
            tool: tool_name,
            detail: format!("{} is not a file", tool.display()),
        }));
    }
    Ok(tool)
}

/// A running `test2json`: lines fed to it come back as events, counted.
pub struct Test2Json {
    pid: u32,
    /// Shared so a write is made without the lock held: a wedged tool must not
    /// keep [`Test2Json::finish`] from ending it, which is what unwedges the write.
    stdin: Mutex<Option<Arc<ChildStdin>>>,
    child: Mutex<Option<Child>>,
    reader: Mutex<Option<JoinHandle<()>>>,
    seen: Arc<Seen>,
}

impl Test2Json {
    /// Start `tool`, the `test2json` of a Go toolchain ([`tool_of`]).
    pub fn start(tool: &Path) -> Result<Test2Json, ExecError> {
        let mut child = Command::new(tool)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                ExecError::of(&Session::Spawn {
                    tool: tool.display().to_string(),
                    detail: e.to_string(),
                })
            })?;
        let stdin = child.stdin.take().map(Arc::new);
        let stdout = child.stdout.take();
        let seen = Arc::new(Seen::default());
        let reading = seen.clone();
        let reader = stdout.map(|stdout| {
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if let Some(done) = completed_of(&line) {
                        reading.note(&done);
                    }
                }
            })
        });
        Ok(Test2Json {
            pid: child.id(),
            stdin: Mutex::new(stdin),
            child: Mutex::new(Some(child)),
            reader: Mutex::new(reader),
            seen,
        })
    }

    /// The child's process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// What the events say so far.
    pub fn seen(&self) -> Arc<Seen> {
        self.seen.clone()
    }

    /// Give `text` (program output, whole lines) to the tool.
    pub fn feed(&self, text: &str) {
        let pipe = self
            .stdin
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(pipe) = pipe else { return };
        let mut pipe = &*pipe;
        if pipe
            .write_all(text.as_bytes())
            .and_then(|()| pipe.flush())
            .is_err()
        {
            *self.stdin.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
    }

    /// End the tool: what it was fed is read to the end, and the child is
    /// gone, reaped, when this returns. Again is harmless.
    pub fn finish(&self) {
        drop(
            self.stdin
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let child = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut child) = child {
            let by = Instant::now() + ENDS;
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < by {
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        let reader = self
            .reader
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(reader) = reader {
            let _ = reader.join();
        }
    }
}

impl Drop for Test2Json {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
#[path = "test2json.test.rs"]
mod tests;
