//! The product's races with GDB's output, forced: a fake `gdb` that speaks
//! just enough DAP over stdio delivers the program's last output after the
//! executor's own wait for it, as a loaded machine does. The interleaving is
//! injected (the fake's delay is longer than any wait the session makes),
//! never waited for.
//!
//! These are product-race tests: the race is in `GdbSession`, not in the
//! test.

use std::path::{Path, PathBuf};
use std::time::Duration;

#[path = "../../../../../test-support/fake_tool.rs"]
mod fake_tool;

use cherenkov_exec_dap::gdb::{GdbConfig, GdbSession};
use cherenkov_exec_dap::native::{NativeSession, RunEnd};

/// A fake GDB: answers every request, runs nothing, and on `continue` plays
/// `PLAY`: events, each after its delay in seconds.
const FAKE_GDB: &str = r#"#!/usr/bin/env python3
import json, sys, threading, time, os

out = sys.stdout.buffer
lock = threading.Lock()
seq = [0]

def send(msg):
    with lock:
        seq[0] += 1
        msg["seq"] = seq[0]
        data = json.dumps(msg).encode()
        out.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
        out.flush()

def event(name, body):
    send({"type": "event", "event": name, "body": body})

def respond(req, body=None, success=True):
    send({"type": "response", "request_seq": req["seq"], "success": success,
          "command": req["command"], "body": body or {}})

def read():
    inp = sys.stdin.buffer
    length = None
    while True:
        line = inp.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":")[1])
    return json.loads(inp.read(length))

PLAY = __PLAY__
LAUNCH_LOG = "__LAUNCH_LOG__"

def play():
    for delay, name, body in PLAY:
        time.sleep(delay)
        event(name, body)

launch_req = None
while True:
    req = read()
    if req is None:
        break
    cmd = req["command"]
    if cmd == "launch":
        launch_req = req
        if not LAUNCH_LOG.startswith("__"):
            with open(LAUNCH_LOG, "w") as log:
                json.dump(req["arguments"], log)
    elif cmd == "configurationDone":
        respond(req)
        respond(launch_req)
        event("stopped", {"reason": "breakpoint", "threadId": 1})
    elif cmd == "evaluate":
        expr = req["arguments"]["expression"]
        result = ""
        if "selected_inferior().pid" in expr:
            result = str(os.getpid())
        elif "$rdi" in expr:
            result = "101"
        respond(req, {"result": result, "variablesReference": 0})
    elif cmd == "continue":
        respond(req, {"allThreadsContinued": True})
        threading.Thread(target=play, daemon=True).start()
    elif cmd == "disconnect":
        respond(req)
        break
    else:
        respond(req)
"#;

/// A session over a fake GDB that plays `play` (a Python list literal of
/// `(delay seconds, event name, body)`) when the program continues.
fn session(name: &str, play: &str) -> (GdbSession, TestDir) {
    session_of(name, play, true)
}

/// [`session`] over a program that is `libtest` (lists tests) or not.
fn session_of(name: &str, play: &str, libtest: bool) -> (GdbSession, TestDir) {
    let dir = TestDir::new(&format!("cherenkov-gdb-fake-{name}"));
    let gdb = dir.join("gdb");
    let script = FAKE_GDB.replace("__PLAY__", play).replace(
        "__LAUNCH_LOG__",
        &dir.join("launch.json").display().to_string(),
    );
    fake_tool::install(&gdb, &script);
    let config = GdbConfig {
        gdb,
        test_binary: Path::new("/nonexistent/tests").to_path_buf(),
        test_args: Vec::new(),
        cwd: None,
        env: Vec::new(),
        source_root: None,
        libtest,
    };
    (start(&config), dir)
}

/// The environment a fake GDB was asked to launch the program with, for a
/// configuration with `env` added.
fn launched_env(name: &str, env: &[(&str, &str)]) -> serde_json::Value {
    let dir = TestDir::new(&format!("cherenkov-gdb-fake-{name}"));
    let gdb = dir.join("gdb");
    let log = dir.join("launch.json");
    let script = FAKE_GDB
        .replace("__PLAY__", "[]")
        .replace("__LAUNCH_LOG__", &log.display().to_string());
    fake_tool::install(&gdb, &script);
    let config = GdbConfig {
        gdb,
        test_binary: Path::new("/nonexistent/tests").to_path_buf(),
        test_args: Vec::new(),
        cwd: None,
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
        source_root: None,
        libtest: true,
    };
    let _session = start(&config);
    let launch: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&log).unwrap()).unwrap();
    launch["env"].clone()
}

#[test]
fn test_a_program_without_configured_environment_runs_one_test_thread() {
    // Only meaningful when the host sets no choice of its own.
    if std::env::var_os("RUST_TEST_THREADS").is_some() {
        return;
    }
    let env = launched_env("threads-default", &[]);
    assert_eq!(env["RUST_TEST_THREADS"], "1");
}

#[test]
fn test_a_configured_test_thread_count_is_kept() {
    let env = launched_env("threads-configured", &[("RUST_TEST_THREADS", "3")]);
    assert_eq!(env["RUST_TEST_THREADS"], "3");
}

#[test]
fn test_configured_variables_other_than_threads_still_get_one_test_thread() {
    if std::env::var_os("RUST_TEST_THREADS").is_some() {
        return;
    }
    let env = launched_env("threads-other", &[("CARGO_PKG_NAME", "x")]);
    assert_eq!(env["RUST_TEST_THREADS"], "1");
    assert_eq!(env["CARGO_PKG_NAME"], "x");
}

/// Start the session. Another test's thread forking while this one has the
/// script open for writing makes the kernel refuse to execute it
/// (`ETXTBSY`) until that child has exec'd: the start is retried.
fn start(config: &GdbConfig) -> GdbSession {
    let mut tries = 0;
    loop {
        match GdbSession::start(config) {
            Ok(session) => return session,
            Err(e) if e.to_string().contains("busy") && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

fn output(text: &str) -> String {
    format!(
        r#"(0, "output", {{"category": "stdout", "output": {}}})"#,
        serde_json::to_string(text).unwrap()
    )
}

/// The program fails a test and exits with 101; GDB forwards the rest of its
/// output (the failure report and libtest's summary) 3 s after the `exited`
/// event, past any wait the session makes for it, then says `terminated`.
#[test]
fn test_last_output_arriving_after_the_exit_wait_is_still_in_the_run_output() {
    let play = format!(
        r#"[{}, (0, "exited", {{"exitCode": 101}}), (3, "output", {{"category": "stdout", "output": "failures:\n\ntest result: FAILED. 1 passed; 1 failed\n"}}), (0, "terminated", {{}})]"#,
        output("running 2 tests\ntest a ... ok\ntest b ... FAILED\n"),
    );
    let (mut session, _dir) = session("late", &play);
    let (end, _) = session.run_reaching(&[], Duration::from_secs(30)).unwrap();
    let seen = session.take_output();
    assert_eq!(end, RunEnd::Exited(101));
    assert!(
        seen.contains("test result: FAILED"),
        "the run ended with its last output still on the way: {seen:?}"
    );
}

/// GDB never says `terminated`: the output cannot be known complete, so the
/// run is an error that says so, not an exit whose output is trusted.
#[test]
fn test_a_run_whose_output_never_ends_is_an_error_naming_the_output() {
    let play = format!(
        r#"[{}, (0, "exited", {{"exitCode": 0}})]"#,
        output("running 1 test\ntest a ... ok\n"),
    );
    let (mut session, _dir) = session("never", &play);
    session.set_last_output_wait(Duration::from_millis(500));
    let started = std::time::Instant::now();
    let ended = session.run_reaching(&[], Duration::from_secs(30));
    let waited = started.elapsed();
    let why = ended
        .expect_err("an exit with incomplete output must not be a verdict")
        .to_string();
    assert!(
        waited < Duration::from_secs(10),
        "the set bound was ignored: {waited:?}"
    );
    assert!(why.contains("output"), "{why}");
}

const SYSCALL_EXIT: &str = r#"(0, "stopped", {"reason": "syscall 'exit_group'", "threadId": 1})"#;

/// The program is caught at its exit: its output so far has libtest's
/// header and results but not the summary, which GDB forwards 0.5 s later,
/// after the session's idle wait.
#[test]
fn test_summary_arriving_after_the_caught_exit_settles_is_still_in_the_run_output() {
    let play = format!(
        r#"[{}, {SYSCALL_EXIT}, (0.5, "output", {{"category": "stdout", "output": "\ntest result: FAILED. 1 passed; 1 failed\n"}})]"#,
        output("running 2 tests\ntest a ... ok\ntest b ... FAILED\n"),
    );
    let (mut session, _dir) = session("syscall-late", &play);
    let (end, _) = session.run_reaching(&[], Duration::from_secs(30)).unwrap();
    let seen = session.take_output();
    assert_eq!(end, RunEnd::Exited(101));
    assert!(
        seen.contains("test result: FAILED"),
        "the exit was caught with its summary still on the way: {seen:?}"
    );
}

/// A libtest run caught at its exit whose summary never comes is an error
/// that names the output.
#[test]
fn test_a_caught_exit_whose_summary_never_comes_is_an_error_naming_the_output() {
    let play = format!(
        r#"[{}, {SYSCALL_EXIT}]"#,
        output("running 2 tests\ntest a ... ok\n"),
    );
    let (mut session, _dir) = session("syscall-never", &play);
    session.set_last_output_wait(Duration::from_millis(500));
    let started = std::time::Instant::now();
    let ended = session.run_reaching(&[], Duration::from_secs(30));
    let waited = started.elapsed();
    assert!(
        waited < Duration::from_secs(10),
        "the bound that was set is not the one waited: {waited:?}"
    );
    let why = ended
        .expect_err("a summary-less libtest exit has no verdict")
        .to_string();
    assert!(why.contains("output"), "{why}");
}

/// A program that is not libtest has no summary to wait for: its caught
/// exit settles when its output goes quiet, as before.
#[test]
fn test_a_caught_exit_of_a_program_without_libtest_output_is_an_exit() {
    let play = format!(r#"[{}, {SYSCALL_EXIT}]"#, output("hello\n"));
    let (mut session, _dir) = session_of("syscall-plain", &play, false);
    session.set_last_output_wait(Duration::from_millis(300));
    let (end, _) = session.run_reaching(&[], Duration::from_secs(30)).unwrap();
    assert_eq!(end, RunEnd::Exited(101));
}

/// Whether a program is libtest is decided once, at its start, not by what
/// its output looks like: output that resembles libtest's header is not a
/// reason to wait for a summary from a program that is not libtest.
#[test]
fn test_a_caught_exit_whose_output_only_half_resembles_libtests_is_an_exit() {
    for (name, text) in [
        ("half-running", "running fast\n"),
        ("half-tests", "all tests\n"),
    ] {
        let play = format!(r#"[{}, {SYSCALL_EXIT}]"#, output(text));
        let (mut session, _dir) = session_of(name, &play, false);
        session.set_last_output_wait(Duration::from_millis(300));
        let (end, _) = session.run_reaching(&[], Duration::from_secs(30)).unwrap();
        assert_eq!(end, RunEnd::Exited(101), "{text:?}");
    }
}

/// Under load GDB forwards all of the program's output, libtest's header
/// too, long after the stop at its exit: a program known to be libtest is
/// still waited for, whatever the output so far shows.
#[test]
fn test_all_output_arriving_after_the_caught_exit_is_still_in_the_run_output() {
    let play = format!(
        r#"[{SYSCALL_EXIT}, (0.5, "output", {{"category": "stdout", "output": "running 2 tests\ntest a ... ok\ntest b ... FAILED\n\ntest result: FAILED. 1 passed; 1 failed\n"}})]"#,
    );
    let (mut session, _dir) = session("syscall-all-late", &play);
    let (end, _) = session.run_reaching(&[], Duration::from_secs(30)).unwrap();
    let seen = session.take_output();
    assert_eq!(end, RunEnd::Exited(101));
    assert!(
        seen.contains("test result: FAILED"),
        "the program was taken for another runner and its output lost: {seen:?}"
    );
}

/// A libtest run whose summary is already in when the exit is caught ends
/// at once, with that output.
#[test]
fn test_a_caught_exit_with_libtests_summary_already_in_is_an_exit_with_its_output() {
    let play = format!(
        r#"[{}, {SYSCALL_EXIT}]"#,
        output("running 1 test\ntest a ... ok\n\ntest result: ok. 1 passed\n"),
    );
    let (mut session, _dir) = session("syscall-complete", &play);
    session.set_last_output_wait(Duration::from_millis(300));
    let (end, _) = session.run_reaching(&[], Duration::from_secs(30)).unwrap();
    let seen = session.take_output();
    assert_eq!(end, RunEnd::Exited(101));
    assert!(seen.contains("test result: ok"), "{seen:?}");
}

// --- Cancelling a session from another thread.

use std::sync::Arc;

use cherenkov_exec_dap::cancel::Watch;
use cherenkov_run_ports::executor::Cancel;
use test_dir::TestDir;

/// Where a hung fake GDB stops answering.
enum Hangs {
    /// `continue` is never answered: the program never ends.
    OnContinue,
    /// `configurationDone` is never answered: the launch never ends.
    OnLaunch,
}

/// The fake GDB of [`FAKE_GDB`] with a `sleep 600` child, and `hangs`. It
/// writes its own pid and the child's to `pids`.
fn hung_gdb(hangs: &Hangs, pids: &Path) -> String {
    let mut script = FAKE_GDB.replace("__PLAY__", "[]").replace(
        "launch_req = None\nwhile True:",
        &format!(
            "import subprocess\nchild = subprocess.Popen([\"sleep\", \"600\"])\nopen({:?}, \"w\").write(\"%d %d\" % (os.getpid(), child.pid))\nlaunch_req = None\nwhile True:",
            pids.display().to_string()
        ),
    );
    script = match hangs {
        Hangs::OnContinue => script.replace(
            "        respond(req, {\"allThreadsContinued\": True})\n        threading.Thread(target=play, daemon=True).start()\n",
            "        pass\n",
        ),
        Hangs::OnLaunch => script.replace(
            "    elif cmd == \"configurationDone\":\n        respond(req)\n",
            "    elif cmd == \"configurationDone\":\n        pass\n        continue\n",
        ),
    };
    script
}

fn hung_config(name: &str, hangs: &Hangs) -> (GdbConfig, PathBuf, TestDir) {
    let dir = TestDir::new(&format!("cherenkov-gdb-cancel-{name}"));
    let (gdb, pids) = (dir.join("gdb"), dir.join("pids"));
    fake_tool::install(&gdb, &hung_gdb(hangs, &pids));
    let config = GdbConfig {
        gdb,
        test_binary: Path::new("/nonexistent/tests").to_path_buf(),
        test_args: Vec::new(),
        cwd: None,
        env: Vec::new(),
        source_root: None,
        libtest: false,
    };
    (config, pids, dir)
}

/// The fake's pid and its child's, once it has written them.
fn pids_of(path: &Path) -> (u32, u32) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some((a, b)) = text.split_once(' ')
            && let (Ok(a), Ok(b)) = (a.parse(), b.parse())
        {
            return (a, b);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the fake gdb wrote no pids");
}

/// Whether process `pid` is gone (or a zombie awaiting its parent's wait),
/// within five seconds.
fn gone(pid: u32) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => return true,
            Ok(stat)
                if stat
                    .rsplit_once(')')
                    .is_some_and(|(_, r)| r.trim_start().starts_with('Z')) =>
            {
                return true;
            }
            Ok(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    false
}

fn wait_for<T>(rx: &std::sync::mpsc::Receiver<T>) -> Option<T> {
    rx.recv_timeout(Duration::from_secs(5)).ok()
}

#[test]
fn test_cancelling_a_run_in_flight_ends_the_debugger_and_its_child_and_the_run_errors() {
    let (config, pids, _dir) = hung_config("run", &Hangs::OnContinue);
    let watch = Arc::new(Watch::default());
    let (done, result) = std::sync::mpsc::channel();
    let owner = watch.clone();
    let runner = std::thread::spawn(move || {
        let mut session = loop {
            match GdbSession::start_watched(&config, &owner) {
                Err(e) if e.to_string().contains("busy") => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => break other.unwrap(),
            }
        };
        let ended = session.run_to_exit(Duration::from_secs(600));
        let _ = done.send(ended.is_err());
        session
    });
    let (gdb, child) = pids_of(&pids);
    // The run is under way once gdb has the continue it never answers.
    std::thread::sleep(Duration::from_millis(500));
    watch.cancel();
    let errored = wait_for(&result);
    let (gdb_gone, child_gone) = (gone(gdb), gone(child));
    let session = runner.join().unwrap();
    drop(session);
    assert_eq!(
        errored,
        Some(true),
        "the blocked run did not return an error"
    );
    assert!(gdb_gone, "gdb {gdb} outlived the cancel");
    assert!(child_gone, "gdb's child {child} outlived the cancel");
}

#[test]
fn test_cancelling_while_the_debugger_launches_fails_the_start_and_ends_the_debugger() {
    let (config, pids, _dir) = hung_config("launch", &Hangs::OnLaunch);
    let watch = Arc::new(Watch::default());
    let (done, result) = std::sync::mpsc::channel();
    let owner = watch.clone();
    let starter = std::thread::spawn(move || {
        let started = loop {
            match GdbSession::start_watched(&config, &owner) {
                Err(e) if e.to_string().contains("busy") => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => break other,
            }
        };
        let _ = done.send(started.is_err());
    });
    let (gdb, child) = pids_of(&pids);
    std::thread::sleep(Duration::from_millis(500));
    watch.cancel();
    let errored = wait_for(&result);
    let (gdb_gone, child_gone) = (gone(gdb), gone(child));
    starter.join().unwrap();
    assert_eq!(
        errored,
        Some(true),
        "the blocked start did not return an error"
    );
    assert!(gdb_gone, "gdb {gdb} outlived the cancel");
    assert!(child_gone, "gdb's child {child} outlived the cancel");
}

fn stderr(text: &str) -> String {
    format!(
        r#"(0, "output", {{"category": "stderr", "output": {}}})"#,
        serde_json::to_string(text).unwrap()
    )
}

/// The output a person reads to diagnose a failure has stderr in it,
/// interleaved as it arrived; the output the verdict is read from is what
/// it was, stdout alone.
#[test]
fn test_diagnostic_output_has_stderr_in_arrival_order_and_the_verdict_output_does_not() {
    let play = format!(
        r#"[{}, {}, {}, (0, "exited", {{"exitCode": 101}}), (0, "terminated", {{}})]"#,
        output("test b ... FAILED\n"),
        stderr("thread 'b' panicked at src/lib.rs:5\n"),
        output("test result: FAILED\n"),
    );
    let (mut session, dir) = session("stderr", &play);
    let (end, _) = session.run_reaching(&[], Duration::from_secs(30)).unwrap();
    let verdict = session.take_output();
    let diagnostic = session.take_diagnostic_output();
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(end, RunEnd::Exited(101));
    assert_eq!(
        verdict, "test b ... FAILED\ntest result: FAILED\n",
        "what verdicts are read from does not change"
    );
    assert_eq!(
        diagnostic,
        "test b ... FAILED\nthread 'b' panicked at src/lib.rs:5\ntest result: FAILED\n"
    );
}

// --- Dropping a session.

/// Whether `/proc/<pid>` is absent: the process is reaped, not a zombie.
fn reaped(pid: u32) -> bool {
    !Path::new(&format!("/proc/{pid}")).exists()
}

/// The fake of [`hung_gdb`] reporting its `sleep` child as the program under
/// test. After the disconnect it waits on that child, so it ends only when
/// the debuggee is killed.
fn gdb_with_a_debuggee(pids: &Path) -> String {
    let mut script = hung_gdb(&Hangs::OnContinue, pids)
        .replace("result = str(os.getpid())", "result = str(child.pid)");
    script.push_str("\nchild.wait()\n");
    script
}

#[test]
fn test_a_dropped_gdb_session_leaves_no_debugger_or_inferior_behind() {
    let dir = TestDir::new("cherenkov-gdb-drop-reaps");
    let (gdb, pids) = (dir.join("gdb"), dir.join("pids"));
    fake_tool::install(&gdb, &gdb_with_a_debuggee(&pids));
    let config = GdbConfig {
        gdb,
        test_binary: Path::new("/nonexistent/tests").to_path_buf(),
        test_args: Vec::new(),
        cwd: None,
        env: Vec::new(),
        source_root: None,
        libtest: false,
    };
    let session = start(&config);
    let (gdb_pid, inferior) = pids_of(&pids);
    assert_eq!(session.pid(), gdb_pid);
    assert_eq!(session.debuggee_pid(), inferior);

    drop(session);

    // GDB is reaped by the drop's own wait. The inferior is only signalled
    // (SIGKILL) before GDB is killed, so nobody has to have reaped it yet:
    // a zombie counts, and the kernel's delivery of the signal is awaited.
    let (gdb_reaped, inferior_gone) = (reaped(gdb_pid), gone(inferior));
    // A leak must not outlive the failing test.
    for pid in [gdb_pid, inferior] {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
    }
    assert!(gdb_reaped, "gdb {gdb_pid} outlived the dropped session");
    assert!(
        inferior_gone,
        "the inferior {inferior} outlived the dropped session"
    );
}

/// The loader refuses the program (a library not found): GDB reports it
/// `exited` with code 127 and never `stopped`. The launch says so at once,
/// not after the wait for a stop.
#[test]
fn test_a_program_that_exits_before_main_is_reported_as_such() {
    let dir = TestDir::new("cherenkov-gdb-fake-premain");
    let gdb = dir.join("gdb");
    let script = FAKE_GDB.replace("__PLAY__", "[]").replace(
        r#"event("stopped", {"reason": "breakpoint", "threadId": 1})"#,
        r#"event("exited", {"exitCode": 127})"#,
    );
    fake_tool::install(&gdb, &script);
    let config = GdbConfig {
        gdb,
        test_binary: Path::new("/nonexistent/tests").to_path_buf(),
        test_args: Vec::new(),
        cwd: None,
        env: Vec::new(),
        source_root: None,
        libtest: false,
    };
    let started = std::time::Instant::now();
    let why = GdbSession::start(&config)
        .err()
        .expect("a program that never reached main is not a session")
        .to_string();
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "waited for a stop"
    );
    assert!(why.contains("exited-before-main"), "{why}");
    assert!(why.contains("127"), "{why}");
}

/// A line of libtest output, `delay` seconds after the one before.
fn result_after(delay: f64, line: &str) -> String {
    format!(
        r#"({delay}, "output", {{"category": "stdout", "output": {}}})"#,
        serde_json::to_string(&format!("{line}\n")).unwrap()
    )
}

/// A program whose tests each complete well within the bound, but which
/// takes far longer than the bound in all, is not hung: it is run to its
/// exit. (The bound is 4 s and the program takes 9: a fixed wall of the
/// bound's size would have timed it out.)
#[test]
fn test_a_run_that_keeps_completing_tests_past_the_per_test_bound_is_run_to_its_exit() {
    let results: Vec<String> = (1..=6)
        .map(|n| result_after(1.5, &format!("test t{n} ... ok")))
        .collect();
    let play = format!(
        r#"[{}, (0, "exited", {{"exitCode": 0}}), (0, "terminated", {{}})]"#,
        results.join(", ")
    );
    let (mut session, _dir) = session("progress", &play);
    let started = std::time::Instant::now();
    let end = session.run_by_progress(Duration::from_secs(4)).unwrap();
    assert_eq!(end, Some(RunEnd::Exited(0)));
    assert!(
        started.elapsed() > Duration::from_secs(4),
        "the program was shorter than the bound: it proves nothing"
    );
}

/// A program that stops completing tests is hung one bound after its last,
/// not at the end of any wall.
#[test]
fn test_a_run_that_stops_completing_tests_is_timed_out_one_bound_after_the_last() {
    let play = format!(
        r#"[{}, {}, (60, "exited", {{"exitCode": 0}}), (0, "terminated", {{}})]"#,
        result_after(0.5, "test t1 ... ok"),
        result_after(1.0, "test t2 ... ok"),
    );
    let (mut session, _dir) = session("stalled", &play);
    let started = std::time::Instant::now();
    let end = session.run_by_progress(Duration::from_secs(3)).unwrap();
    let took = started.elapsed();
    assert_eq!(end, Some(RunEnd::TimedOut));
    assert!(
        took >= Duration::from_secs(4) && took < Duration::from_secs(10),
        "timed out {took:?} in: the bound is 3 s after the last test, at 1.5 s"
    );
}

/// A program that is not libtest has no tests to see complete: nothing runs,
/// and the caller bounds the run itself.
#[test]
fn test_a_program_that_is_not_libtest_is_not_run_by_progress() {
    let play = r#"[(0, "exited", {"exitCode": 0})]"#;
    let (mut session, _dir) = session_of("blind", play, false);
    assert_eq!(
        session.run_by_progress(Duration::from_secs(3)).unwrap(),
        None
    );
}
