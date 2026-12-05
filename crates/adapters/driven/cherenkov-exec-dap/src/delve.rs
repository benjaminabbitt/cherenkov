//! The Delve driver. One headless Delve per run, serving both a DAP client
//! (session lifecycle: attach, configurationDone, continue, exit) and a
//! JSON-RPC client (code memory, disassembly, locations) on one listener.

use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::cancel::Watch;
use crate::error::{Cause, Session};
use cherenkov_dap_types::{
    Capabilities, ExitedEventBody, InitializeRequestArguments, StoppedEventBody,
};
use cherenkov_mutation::execution::TestReport;
use cherenkov_run_ports::executor::ExecError;
use serde_json::{Value, json};

use crate::dap::{DapClient, DapError};
use crate::load::{Allowance, Scheduling};
use crate::native::{Launcher, NativeSession, TierPExecutor, kill_debuggee};
use crate::rpc::DelveRpc;
use crate::test2json::{self, Seen, Test2Json};
use crate::tierp::Insn;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelveConfig {
    pub dlv: PathBuf,
    /// The Go toolchain that built the test binary: its `test2json` reads
    /// the program's progress.
    pub go: PathBuf,
    /// A test binary built with `-gcflags=all=-N -l`.
    pub test_binary: PathBuf,
    /// Arguments for the test binary, e.g. `-test.run ^TestX$`.
    pub test_args: Vec<String>,
}

pub use crate::native::{FunctionCode, RunEnd, outcome_of};
pub use crate::toolchain::build_go_test_binary;

const STARTUP: Duration = Duration::from_secs(20);
const REQUEST: Duration = Duration::from_secs(30);
/// The most a run's output is waited for after the run has ended.
const OUTPUT_BOUND: Duration = Duration::from_secs(2);

fn err<E: Cause>(step: &str) -> impl Fn(E) -> ExecError + '_ {
    move |e| {
        ExecError::of(&Session::Step {
            step: step.to_string(),
            cause: e.report(),
        })
    }
}

/// A running headless Delve, stopped at entry until [`DelveSession::run_to_exit`].
pub struct DelveSession {
    child: Child,
    watch: Arc<Watch>,
    dap: DapClient,
    rpc: DelveRpc,
    debuggee: Option<u32>,
    /// What the program has printed, read off Delve's stdout.
    printed: Arc<Printed>,
    /// Whether the last run ended with the process exiting (not a crash
    /// stop or a timeout): then its output ends with Go's verdict line.
    exited: bool,
    /// The Go toolchain, whose `test2json` reads a run's progress.
    go: PathBuf,
    /// Where the program's output goes to be read for progress.
    feed: Arc<Feed>,
    /// What the last run lost to waiting for a CPU, in its wall time.
    lost: Duration,
}

/// The `test2json` a run's output is being fed to, while there is one: only
/// a run bound by progress has it. The reader of Delve's stdout writes to it
/// before it records the line, so what the run's output holds has been fed.
#[derive(Default)]
struct Feed(Mutex<Option<Arc<Test2Json>>>);

impl Feed {
    fn slot(&self) -> MutexGuard<'_, Option<Arc<Test2Json>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn line(&self, line: &str) {
        // The write is made outside the slot's lock: a wedged tool must not
        // keep `detach` from taking the tool to end it.
        let tool = self.slot().clone();
        if let Some(tool) = tool {
            tool.feed(line);
        }
    }

    fn attach(&self, tool: Arc<Test2Json>) {
        *self.slot() = Some(tool);
    }

    /// Stop feeding, and end the tool the run's output was fed to: its
    /// events are read to the end, and its process is reaped.
    fn detach(&self) {
        if let Some(tool) = self.slot().take() {
            tool.finish();
        }
    }
}

/// How long a run may take: a wall from its start, or a window from its
/// start or its last completed test.
enum Bound {
    Wall(Instant),
    Progress(Allowance, Arc<Seen>),
}

impl Bound {
    /// How long to wait for the run's next event now; none left is out of time.
    fn left(&mut self) -> Duration {
        match self {
            Bound::Wall(deadline) => deadline.saturating_duration_since(Instant::now()),
            Bound::Progress(allowance, seen) => {
                allowance.observe(seen.completed());
                allowance.left()
            }
        }
    }

    /// Long waits are cut, to look at the progress again.
    fn slice(&mut self) -> Duration {
        let left = self.left();
        match self {
            Bound::Wall(_) => left,
            Bound::Progress(..) => left.min(LOOK),
        }
    }
}

/// How often a run bound by progress looks at its tests' progress.
const LOOK: Duration = Duration::from_secs(1);

impl DelveSession {
    /// A session nobody cancels.
    pub fn start(config: &DelveConfig) -> Result<DelveSession, ExecError> {
        Self::start_watched(config, &Arc::default())
    }

    /// A session whose debugger `watch` kills when it is cancelled.
    pub fn start_watched(
        config: &DelveConfig,
        watch: &Arc<Watch>,
    ) -> Result<DelveSession, ExecError> {
        Self::start_as(config, watch, &[])
    }

    /// A session for the unmutated run: the program is asked for the markers
    /// `go tool test2json` needs to tell each test's events apart (its
    /// output is then verbose, as the other runs' is not: their failures
    /// read where plain output puts them), and its progress is read from them.
    pub fn start_baseline_watched(
        config: &DelveConfig,
        watch: &Arc<Watch>,
    ) -> Result<DelveSession, ExecError> {
        Self::start_as(config, watch, &["-test.v=test2json"])
    }

    fn start_as(
        config: &DelveConfig,
        watch: &Arc<Watch>,
        asks: &[&str],
    ) -> Result<DelveSession, ExecError> {
        let mut child = Command::new(&config.dlv)
            .arg("exec")
            .arg(&config.test_binary)
            .args([
                "--headless",
                "--accept-multiclient",
                "--api-version=2",
                "--listen=127.0.0.1:0",
                "--",
            ])
            .args(&config.test_args)
            .args(asks)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                ExecError::of(&Session::Spawn {
                    tool: config.dlv.display().to_string(),
                    detail: e.to_string(),
                })
            })?;
        watch.debugger(child.id());
        let feed = Arc::new(Feed::default());
        let (addr, printed) = match listening_address(&mut child, &feed) {
            Ok(found) => found,
            Err(e) => {
                watch.released();
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        // From here, dropping the session tears the process down.
        let connect = |what: &str| {
            TcpStream::connect(&addr).map_err(|e| {
                ExecError::of(&Session::Connect {
                    what: what.to_string(),
                    addr: addr.clone(),
                    detail: e.to_string(),
                })
            })
        };
        let dap_stream = connect("dap");
        let rpc_stream = connect("json-rpc");
        let (dap_stream, rpc_stream) = match (dap_stream, rpc_stream) {
            (Ok(d), Ok(r)) => (d, r),
            (Err(e), _) | (_, Err(e)) => {
                watch.released();
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        rpc_stream
            .set_read_timeout(Some(REQUEST))
            .map_err(err("json-rpc"))?;
        let rpc = DelveRpc::new(rpc_stream).map_err(err("json-rpc"))?;
        let mut session = DelveSession {
            child,
            watch: watch.clone(),
            dap: DapClient::new(dap_stream, REQUEST),
            rpc,
            debuggee: None,
            printed,
            exited: false,
            go: config.go.clone(),
            feed,
            lost: Duration::ZERO,
        };
        session.initialize()?;
        // Recorded while the target is stopped and Delve responsive, for teardown.
        session.debuggee = session
            .rpc
            .call("ProcessPid", json!({}))
            .ok()
            .and_then(|r| r["Pid"].as_u64())
            .and_then(|p| u32::try_from(p).ok());
        Ok(session)
    }

    fn initialize(&mut self) -> Result<(), ExecError> {
        let args = json!({
            "clientID": "cherenkov",
            "adapterID": "go",
            "linesStartAt1": true,
            "columnsStartAt1": true,
            "pathFormat": "path",
        });
        // Validate against the generated protocol types before sending.
        let args: InitializeRequestArguments =
            serde_json::from_value(args).map_err(err("initialize arguments"))?;
        let body = self
            .dap
            .request(
                "initialize",
                serde_json::to_value(&args).map_err(err("initialize"))?,
            )
            .map_err(err("initialize"))?;
        let _caps: Capabilities =
            serde_json::from_value(body).map_err(err("initialize response"))?;
        // Delve-specific attach arguments: the process is already running
        // under the headless server, stopped at entry.
        self.dap
            .request("attach", json!({"mode": "remote", "stopOnEntry": true}))
            .map_err(err("attach"))?;
        // Delve's default breakpoints on unrecovered panics and fatal throws
        // stay set: a crashing mutant stops under the debugger and is
        // reported with its message instead of taking the process down.
        Ok(())
    }

    /// Process id of the program under test.
    pub fn debuggee_pid(&self) -> u32 {
        self.debuggee.unwrap_or(0)
    }

    /// Process id of the Delve server.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl NativeSession for DelveSession {
    fn function_code(&mut self, file: &Path, line: u32) -> Result<Option<FunctionCode>, ExecError> {
        let loc = format!("{}:{line}", file.display());
        let locs = self.rpc.find_location(&loc).map_err(err("find location"))?;
        let first = locs
            .first()
            .ok_or_else(|| ExecError::of(&Session::NoCode { at: loc.clone() }))?;
        let entry = first
            .function
            .as_ref()
            .ok_or_else(|| ExecError::of(&Session::NoFunction { at: loc.clone() }))?
            .value;
        let reported_file = first.file.clone();
        let insns = self
            .rpc
            .disassemble_function(entry)
            .map_err(err("disassemble"))?;
        let insns = insns
            .into_iter()
            .map(|i| Insn {
                pc: i.loc.pc,
                bytes: i.bytes,
                file: i.loc.file,
                line: i.loc.line,
                column: 0,
            })
            .collect();
        Ok(Some(FunctionCode {
            file: reported_file,
            insns,
        }))
    }

    fn take_output(&mut self) -> String {
        match self.exited {
            true => self.printed.await_verdict(OUTPUT_BOUND),
            false => self.printed.await_quiet(QUIET, OUTPUT_BOUND),
        }
    }

    fn read(&mut self, addr: u64, len: usize) -> Result<Vec<u8>, ExecError> {
        self.rpc.read_memory(addr, len).map_err(err("read memory"))
    }

    fn write(&mut self, addr: u64, bytes: &[u8]) -> Result<(), ExecError> {
        self.rpc
            .write_memory(addr, bytes)
            .map_err(err("write memory"))
    }

    /// Finish configuration, continue, and wait until the process exits,
    /// crashes under the debugger, or `timeout` passes; with `reach`, also
    /// tell whether execution got to any of those instructions.
    fn run_reaching(
        &mut self,
        reach: &[u64],
        timeout: Duration,
    ) -> Result<(RunEnd, bool), ExecError> {
        let mut bound = Bound::Wall(Instant::now() + timeout);
        let ran = self.run_until_end(reach, &mut bound)?;
        self.ended(ran)
    }

    /// The program's own `-test.v=test2json` events say how far it is: a run
    /// is hung when no test completes within `per_test`. Its events are
    /// `go tool test2json`'s, read of the output as it is printed; a toolchain
    /// without the tool is an error, never a run without progress. A test
    /// that failed makes an exit 0 an exit 1: the program swallowed it.
    fn run_by_progress(&mut self, per_test: Duration) -> Result<Option<RunEnd>, ExecError> {
        let tool = Arc::new(Test2Json::start(&test2json::tool_of(&self.go)?)?);
        let seen = tool.seen();
        self.feed.attach(tool);
        let waiting = Scheduling::new(self.pid(), self.debuggee_pid());
        let mut bound = Bound::Progress(Allowance::new(per_test, Box::new(waiting)), seen.clone());
        let ran = self.run_until_end(&[], &mut bound);
        if let Bound::Progress(allowance, _) = &mut bound {
            self.lost = allowance.finish();
        }
        let ended = ran.and_then(|ran| self.ended(ran));
        self.feed.detach();
        let (end, _) = ended?;
        Ok(Some(match end {
            RunEnd::Exited(0) if !seen.failed().is_empty() => RunEnd::Exited(1),
            end => end,
        }))
    }

    fn lost_to_load(&self) -> Duration {
        self.lost
    }
}

impl DelveSession {
    /// A run ended as `ran` says: note it, and wait for the output of a
    /// process that exited to be all in.
    fn ended(&mut self, ran: (RunEnd, bool)) -> Result<(RunEnd, bool), ExecError> {
        self.exited = matches!(ran.0, RunEnd::Exited(_));
        if let RunEnd::Exited(code) = ran.0 {
            self.printed.settle_exit(code, OUTPUT_BOUND)?;
        }
        Ok(ran)
    }

    /// [`NativeSession::run_reaching`], before it notes how the run ended.
    fn run_until_end(
        &mut self,
        reach: &[u64],
        bound: &mut Bound,
    ) -> Result<(RunEnd, bool), ExecError> {
        let mut watching = !reach.is_empty();
        if watching {
            self.instruction_breakpoints(reach)?;
        }
        self.dap
            .request("configurationDone", Value::Null)
            .map_err(err("configurationDone"))?;
        self.dap
            .request("continue", json!({"threadId": 1}))
            .map_err(err("continue"))?;
        let mut reached = false;
        loop {
            let wait = bound.slice();
            let event = match self.dap.wait_any_event(&["exited", "stopped"], wait) {
                Ok(e) => e,
                Err(DapError::Timeout(_)) if bound.left().is_zero() => {
                    return Ok((RunEnd::TimedOut, reached));
                }
                Err(DapError::Timeout(_)) => continue,
                Err(e) => {
                    return Err(ExecError::of(&Session::Wait {
                        detail: e.to_string(),
                    }));
                }
            };
            if event["event"] == "exited" {
                let body: ExitedEventBody =
                    serde_json::from_value(event["body"].clone()).map_err(err("exited event"))?;
                return Ok((RunEnd::Exited(body.exit_code), reached));
            }
            let body: StoppedEventBody =
                serde_json::from_value(event["body"].clone()).map_err(err("stopped event"))?;
            // A crash stops the run. The `entry` stop from attaching is still
            // queued and is skipped.
            if body.reason == "exception" {
                let kind = body
                    .description
                    .clone()
                    .unwrap_or_else(|| "exception".into());
                let end = RunEnd::Crashed {
                    kind,
                    message: self.crash_message(&body),
                };
                return Ok((end, reached));
            }
            if watching && body.reason.contains("breakpoint") {
                reached = true;
                watching = false;
                self.instruction_breakpoints(&[])?;
                let thread = body.thread_id.unwrap_or(1);
                self.dap
                    .request("continue", json!({"threadId": thread}))
                    .map_err(err("continue"))?;
            }
        }
    }

    /// Replace the instruction breakpoints with one at each address.
    fn instruction_breakpoints(&mut self, addrs: &[u64]) -> Result<(), ExecError> {
        let bps: Vec<Value> = addrs
            .iter()
            .map(|a| json!({"instructionReference": format!("{a:#x}")}))
            .collect();
        self.dap
            .request("setInstructionBreakpoints", json!({"breakpoints": bps}))
            .map_err(err("setInstructionBreakpoints"))?;
        Ok(())
    }

    /// What the crash says about itself: Delve's message when it has one
    /// (`exceptionInfo`, else the stopped event's text), otherwise its
    /// goroutine stack, which locates the crash and the test that hit it.
    /// Delve cannot extract a message from Go runtime errors such as an
    /// index out of range; the stack is still reported.
    fn crash_message(&mut self, stopped: &StoppedEventBody) -> String {
        // Read fields leniently: Delve sends `"breakMode": ""`, which the
        // protocol's ExceptionBreakMode does not allow, so the generated
        // ExceptionInfoResponseBody rejects the whole body.
        let info = stopped
            .thread_id
            .and_then(|t| {
                self.dap
                    .request("exceptionInfo", json!({"threadId": t}))
                    .ok()
            })
            .unwrap_or(Value::Null);
        let text = |v: &Value| v.as_str().map(String::from);
        let description = text(&info["description"]);
        let stack = text(&info["details"]["stackTrace"]);
        [description, stopped.text.clone(), stack]
            .into_iter()
            .flatten()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default()
    }
}

/// What the program under test prints, as Delve's stdout carries it.
///
/// A looping mutant can print at pipe speed for as long as its session
/// idles, so the buffer is bounded: it keeps the head, where the first
/// tests report, and the tail, which ends with Go's verdict line, and says
/// that lines between are omitted. It stops recording once its output has
/// been taken.
struct Printed {
    state: Mutex<Buffer>,
    grew: Condvar,
    head_cap: usize,
    tail_cap: usize,
}

#[derive(Default)]
struct Buffer {
    head: String,
    /// What came after the head filled: only its last lines are kept.
    tail: String,
    omitted: bool,
    taken: bool,
    /// How many lines have been pushed, to tell output from a wakeup.
    pushes: u64,
}

impl Buffer {
    /// The end of what was printed: where the verdict line is.
    fn last(&self) -> &str {
        if self.omitted { &self.tail } else { &self.head }
    }

    fn text(&mut self) -> String {
        let mut text = std::mem::take(&mut self.head);
        if self.omitted {
            text.push_str(OMITTED);
            text.push_str(&self.tail);
        }
        self.tail.clear();
        self.taken = true;
        text
    }
}

/// The line that stands where the lines between a capped head and tail were.
const OMITTED: &str = "[cherenkov: output omitted]\n";
/// The head and the tail of a run's output that are kept.
const HEAD_CAP: usize = 256 * 1024;
const TAIL_CAP: usize = 16 * 1024;

impl Default for Printed {
    fn default() -> Printed {
        Printed::capped(HEAD_CAP, TAIL_CAP)
    }
}

/// Output going quiet for this long, in a run whose program is stopped
/// (a crash stops it before its verdict), is all the run printed.
const QUIET: Duration = Duration::from_millis(100);

/// How much of `quiet` is left when the last output was at `last_change`.
fn quiet_left(last_change: Instant, now: Instant, quiet: Duration) -> Duration {
    quiet.saturating_sub(now.saturating_duration_since(last_change))
}

impl Printed {
    fn capped(head_cap: usize, tail_cap: usize) -> Printed {
        Printed {
            state: Mutex::new(Buffer::default()),
            grew: Condvar::new(),
            head_cap,
            tail_cap,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Buffer> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, line: &str) {
        let mut buffer = self.lock();
        if buffer.taken {
            return;
        }
        buffer.pushes += 1;
        if !buffer.omitted && buffer.head.len() + line.len() <= self.head_cap {
            buffer.head.push_str(line);
        } else {
            buffer.omitted = true;
            buffer.tail.push_str(line);
            self.trim_tail(&mut buffer.tail);
        }
        drop(buffer);
        self.grew.notify_all();
    }

    /// Cut the oldest lines of `tail` once it is twice its cap.
    fn trim_tail(&self, tail: &mut String) {
        if tail.len() <= 2 * self.tail_cap {
            return;
        }
        let mut cut = tail.len() - self.tail_cap;
        while !tail.is_char_boundary(cut) {
            cut += 1;
        }
        let from = tail[cut..].find('\n').map_or(cut, |n| cut + n + 1);
        tail.drain(..from);
    }

    /// What a run whose process exited printed: waits, for at most `bound`,
    /// until the verdict line (`PASS` or `FAIL`, which Go prints last) is in.
    /// No timer decides: an exited process has printed everything it will,
    /// and what remains is the pipe delivering it. Without the verdict by
    /// the bound, what is there is returned whole. What is returned is taken.
    fn await_verdict(&self, bound: Duration) -> String {
        self.wait_for_verdict(self.lock(), bound).text()
    }

    /// Waits, for at most `bound`, until the verdict line is in; the
    /// output stays untaken.
    fn wait_for_verdict<'a>(
        &'a self,
        mut buffer: MutexGuard<'a, Buffer>,
        bound: Duration,
    ) -> MutexGuard<'a, Buffer> {
        let deadline = Instant::now() + bound;
        while !has_verdict(buffer.last()) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            buffer = self
                .grew
                .wait_timeout(buffer, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        buffer
    }

    /// A process that exited with `code` has printed all it will. Exit 0
    /// means the test binary ran to its end, so Go's verdict line must
    /// arrive within `bound`; without it the output is incomplete, an error.
    /// A nonzero exit with no verdict is a test or `TestMain` calling
    /// `os.Exit` or `log.Fatal`: its output so far names who failed, and
    /// stays to be read. Nothing is taken.
    fn settle_exit(&self, code: i32, bound: Duration) -> Result<(), ExecError> {
        let buffer = self.wait_for_verdict(self.lock(), bound);
        if code == 0 && !has_verdict(buffer.last()) {
            return Err(ExecError::of(&Session::OutputIncomplete {
                what: "PASS verdict".to_string(),
                waited: format!("{bound:?}"),
            }));
        }
        Ok(())
    }

    /// What a run whose process was stopped (a crash, a timeout) printed:
    /// no verdict will come, so the output is what it was once it has been
    /// quiet for `quiet` by the clock, or the verdict is in, or `bound` has
    /// passed. What is returned is taken.
    fn await_quiet(&self, quiet: Duration, bound: Duration) -> String {
        let deadline = Instant::now() + bound;
        let mut last_change = Instant::now();
        let mut buffer = self.lock();
        let mut seen = buffer.pushes;
        while !has_verdict(buffer.last()) {
            let now = Instant::now();
            let left =
                quiet_left(last_change, now, quiet).min(deadline.saturating_duration_since(now));
            if left.is_zero() {
                break;
            }
            buffer = self
                .grew
                .wait_timeout(buffer, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            if buffer.pushes != seen {
                seen = buffer.pushes;
                last_change = Instant::now();
            }
        }
        buffer.text()
    }
}

/// Whether the last line is the verdict line of a Go test binary.
fn has_verdict(text: &str) -> bool {
    matches!(text.lines().next_back(), Some("PASS" | "FAIL")) && text.ends_with('\n')
}

/// The lines of Delve's stdout, each with its newline: the banner's
/// address goes to `listening`, and what follows the banner, which is the
/// program's, to `printed`. What came before the banner is Delve's own.
fn split_stdout(
    mut reader: impl BufRead,
    mut listening: impl FnMut(String),
    mut printed: impl FnMut(&str),
) {
    let mut announced = false;
    let mut raw = Vec::new();
    loop {
        raw.clear();
        if !matches!(reader.read_until(b'\n', &mut raw), Ok(n) if n > 0) {
            return;
        }
        let line = String::from_utf8_lossy(&raw);
        match line.strip_prefix(BANNER) {
            Some(addr) if !announced => {
                announced = true;
                listening(addr.trim().to_string());
            }
            _ if announced => printed(&line),
            _ => {}
        }
    }
}

const BANNER: &str = "API server listening at: ";

/// What `-test.v=test2json` puts before the lines the testing package
/// prints, for `test2json` to tell them from the test's own: it is left for
/// `test2json` and taken off what the run's output says.
const MARK: char = '\u{16}';

/// `line` as the run's output says it: with the marker taken off wherever it
/// stands, not only at the start (a test that prints without a newline puts
/// the marker mid-line).
fn unmarked(line: &str) -> String {
    line.replace(MARK, "")
}

/// Read Delve's stdout until it announces its listener; keep draining both
/// pipes afterwards so the test process never blocks on a full pipe. The
/// program's output after the banner is kept for [`Printed::settled`].
fn listening_address(
    child: &mut Child,
    feed: &Arc<Feed>,
) -> Result<(String, Arc<Printed>), ExecError> {
    let stdout = child.stdout.take().ok_or_else(|| {
        ExecError::of(&Session::NoPipe {
            pipe: "stdout".to_string(),
        })
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        ExecError::of(&Session::NoPipe {
            pipe: "stderr".to_string(),
        })
    })?;
    let (tx, rx) = mpsc::channel();
    let printed = Arc::new(Printed::default());
    let program = Arc::clone(&printed);
    let feed = Arc::clone(feed);
    thread::spawn(move || {
        let mut sent = false;
        split_stdout(
            BufReader::new(stdout),
            |addr| {
                sent = true;
                let _ = tx.send(Ok(addr));
            },
            |line| {
                feed.line(line);
                program.push(&unmarked(line));
            },
        );
        if !sent {
            let _ = tx.send(Err(()));
        }
    });
    let stderr_text = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&stderr_text);
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Ok(mut s) = sink.lock() {
                s.push_str(&line);
                s.push('\n');
            }
        }
    });
    match rx.recv_timeout(STARTUP) {
        Ok(Ok(addr)) => Ok((addr, printed)),
        Ok(Err(())) | Err(_) => {
            thread::sleep(Duration::from_millis(100));
            let stderr = stderr_text
                .lock()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            Err(ExecError::of(&Session::NotListening { detail: stderr }))
        }
    }
}

impl Drop for DelveSession {
    fn drop(&mut self) {
        // The debugger is ours to end and reap from here: a cancel signals
        // nothing after this.
        self.watch.released();
        // Kill the debuggee through Delve first: killing only Delve would
        // detach ptrace and leave a looping mutant running. While DAP holds
        // the target in `continue` (a timed-out mutant), JSON-RPC calls,
        // `halt` included, block until the RPC timeout; a DAP `pause`
        // stops the target at once (measured), after which `Detach` returns.
        let _ = self.dap.request("pause", json!({"threadId": 1}));
        let _ = self.rpc.call("Detach", json!({"Kill": true}));
        kill_debuggee(self.debuggee);
        let _ = self.child.kill();
        let _ = self.child.wait();
        // A run cut short leaves its `test2json` attached: it ends and is
        // reaped with the session.
        self.feed.detach();
    }
}

impl Launcher for DelveConfig {
    type Session = DelveSession;

    fn start(&self, watch: &Arc<Watch>) -> Result<DelveSession, ExecError> {
        DelveSession::start_watched(self, watch)
    }

    fn start_baseline(&self, watch: &Arc<Watch>) -> Result<DelveSession, ExecError> {
        DelveSession::start_baseline_watched(self, watch)
    }

    fn abi(&self) -> &'static str {
        "go"
    }

    fn binary(&self) -> Option<&Path> {
        Some(&self.test_binary)
    }

    /// The tests that failed. A baseline runs verbose (`-test.v=test2json`)
    /// and so names the ones that passed too; a Go run has always reported
    /// its failures only, and what reads its tests still does.
    fn tests_of(&self, output: &str) -> Vec<TestReport> {
        crate::gotest::reports(output)
            .into_iter()
            .filter(TestReport::is_failed)
            .collect()
    }
}

/// Go mutants under unmodified Delve, applied as tier P patches.
pub type DelveExecutor = TierPExecutor<DelveConfig>;

#[cfg(test)]
#[path = "delve.test.rs"]
mod tests;
