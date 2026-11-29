//! The per-user shared jobserver: real runs (the test binary run again as a
//! child, as `cherenkov run` is a process of its own) joining one fifo
//! under one directory, killed, and joining again.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CHILD: &str = "CHERENKOV_SHARED_TEST_CHILD";

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn append(log: &Path, line: &str) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    file.write_all(line.as_bytes()).unwrap();
}

/// What a run does, by `CHERENKOV_SHARED_TEST_CHILD`:
/// `hold:THREADS:MS` runs that many workers, each holding for MS and
/// logging when it started and ended; `grab:N` holds N tokens until
/// killed; `keep` only joins. Each says `READY` once it has joined (and
/// holds what it holds).
#[test]
fn child_is_a_run() {
    let Some(mode) = std::env::var_os(CHILD) else {
        return;
    };
    let env = |name: &str| std::env::var(name).unwrap();
    let size: usize = env("SHARED_SIZE").parse().unwrap();
    let throttle =
        Arc::new(cherenkov_jobserver::shared(Path::new(&env("SHARED_DIR")), size).unwrap());
    let log = PathBuf::from(env("SHARED_LOG"));
    let mode = mode.to_string_lossy().to_string();
    let mut parts = mode.split(':');
    let workers = |count: usize, ms: u64| {
        let handles: Vec<_> = (0..count)
            .map(|_| {
                let (throttle, log) = (throttle.clone(), log.clone());
                std::thread::spawn(move || {
                    let _held = throttle.hold();
                    append(&log, &format!("S {}\n", nanos()));
                    std::thread::sleep(Duration::from_millis(ms));
                    append(&log, &format!("E {}\n", nanos()));
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    };
    match parts.next().unwrap() {
        "hold" => {
            let count = parts.next().unwrap().parse().unwrap();
            let ms = parts.next().unwrap().parse().unwrap();
            workers(count, ms);
            eprintln!("READY");
        }
        "grab" => {
            let count: usize = parts.next().unwrap().parse().unwrap();
            let held: Vec<_> = (0..count).map(|_| throttle.hold()).collect();
            eprintln!("READY");
            std::thread::sleep(Duration::from_secs(120));
            drop(held);
        }
        "env" => {
            for name in ["MAKEFLAGS", "CARGO_MAKEFLAGS"] {
                eprintln!("ENV {name}={}", std::env::var(name).unwrap_or_default());
            }
            eprintln!("READY");
        }
        _ => {
            eprintln!("READY");
            std::thread::sleep(Duration::from_secs(120));
        }
    }
}

struct Run {
    child: Child,
    said: BufReader<std::process::ChildStderr>,
}

/// A run a failed test leaves behind is ended with it.
impl Drop for Run {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

impl Run {
    fn ready(&mut self) {
        let mut line = String::new();
        loop {
            line.clear();
            assert!(self.said.read_line(&mut line).unwrap() > 0, "no READY");
            if line.trim() == "READY" {
                return;
            }
        }
    }

    /// What the run printed as `ENV name=value`, until `READY`.
    fn environment(&mut self) -> Vec<String> {
        let mut said = Vec::new();
        loop {
            let mut line = String::new();
            assert!(self.said.read_line(&mut line).unwrap() > 0, "no READY");
            match line.trim().strip_prefix("ENV ") {
                Some(var) => said.push(var.to_string()),
                None if line.trim() == "READY" => return said,
                None => {}
            }
        }
    }

    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    fn finish(mut self) {
        self.ready();
        assert!(self.child.wait().unwrap().success());
    }
}

fn start(dir: &Path, log: &Path, size: usize, mode: &str) -> Run {
    start_with(dir, log, size, mode, &[])
}

fn start_with(dir: &Path, log: &Path, size: usize, mode: &str, env: &[(&str, &str)]) -> Run {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "child_is_a_run",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, mode)
        .env("SHARED_DIR", dir)
        .env("SHARED_LOG", log)
        .env("SHARED_SIZE", size.to_string())
        .env_remove("CARGO_MAKEFLAGS")
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS")
        .envs(env.iter().copied())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let said = BufReader::new(child.stderr.take().unwrap());
    Run { child, said }
}

/// The most workers that overlapped, from the log of every run's workers.
fn most_at_once(log: &Path) -> usize {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let mut events: Vec<(u128, i64)> = text
        .lines()
        .map(|l| {
            let (kind, at) = l.split_once(' ').unwrap();
            (at.parse().unwrap(), if kind == "S" { 1 } else { -1 })
        })
        .collect();
    // An end at the instant of a start is no overlap.
    events.sort();
    let (mut now, mut most) = (0, 0);
    for (_, step) in events {
        now += step;
        most = most.max(now);
    }
    usize::try_from(most).unwrap()
}

fn scratch(tag: &str) -> test_dir::TestDir {
    test_dir::TestDir::new(&format!("cherenkov-shared-{tag}"))
}

/// The most workers at once of `runs` runs of `threads` workers each,
/// started together in `dir`.
fn at_once_of(dir: &Path, log: &Path, size: usize, runs: usize, threads: usize) -> usize {
    let started: Vec<_> = (0..runs)
        .map(|_| start(dir, log, size, &format!("hold:{threads}:300")))
        .collect();
    for run in started {
        run.finish();
    }
    most_at_once(log)
}

#[test]
fn test_two_runs_share_one_budget_whatever_their_workers() {
    let tmp = scratch("two");
    let (dir, log) = (tmp.join("js"), tmp.join("log"));
    assert_eq!(at_once_of(&dir, &log, 2, 2, 4), 2);
}

#[test]
fn test_runs_starting_together_make_one_fifo_sized_once() {
    let tmp = scratch("together");
    let (dir, log) = (tmp.join("js"), tmp.join("log"));
    assert_eq!(at_once_of(&dir, &log, 3, 6, 3), 3);
    let fifos: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_type().unwrap().is_fifo())
        .collect();
    assert_eq!(fifos.len(), 1);
}

#[test]
fn test_a_run_killed_holding_tokens_is_repaired_by_the_next_while_another_run_lives() {
    let tmp = scratch("repair");
    let (dir, log) = (tmp.join("js"), tmp.join("log"));
    let mut keeper = start(&dir, &log, 3, "keep");
    keeper.ready();
    let mut victim = start(&dir, &log, 3, "grab:2");
    victim.ready();
    victim.kill();
    assert_eq!(at_once_of(&dir, &log, 3, 1, 6), 3, "every token is back");
    keeper.kill();
}

#[test]
fn test_a_run_killed_holding_tokens_leaves_no_shortfall_when_no_other_run_lives() {
    let tmp = scratch("rebuild");
    let (dir, log) = (tmp.join("js"), tmp.join("log"));
    let mut victim = start(&dir, &log, 3, "grab:2");
    victim.ready();
    victim.kill();
    assert_eq!(at_once_of(&dir, &log, 3, 1, 6), 3);
}

#[test]
fn test_a_live_run_holding_tokens_is_not_repaired() {
    let tmp = scratch("live");
    let (dir, log) = (tmp.join("js"), tmp.join("log"));
    let mut holder = start(&dir, &log, 3, "grab:2");
    holder.ready();
    assert_eq!(at_once_of(&dir, &log, 3, 1, 4), 1, "one token is left");
    holder.kill();
}

#[test]
fn test_a_holder_records_its_pid_and_the_tokens_it_holds() {
    let tmp = scratch("record");
    let (dir, log) = (tmp.join("js"), tmp.join("log"));
    let mut holder = start(&dir, &log, 3, "grab:2");
    holder.ready();
    let pid = holder.child.id();
    let records: Vec<String> = std::fs::read_dir(dir.join("holders"))
        .unwrap()
        .flatten()
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect();
    assert_eq!(records.len(), 1, "{records:?}");
    let record: toml::Table = records[0].parse().unwrap();
    assert_eq!(record["version"].as_integer(), Some(1));
    assert_eq!(record["pid"].as_integer(), Some(i64::from(pid)));
    assert_eq!(record["held"].as_integer(), Some(2));
    holder.kill();
}

#[test]
fn test_the_directory_is_the_users_alone() {
    let tmp = scratch("mode");
    let (dir, log) = (tmp.join("js"), tmp.join("log"));
    let mut keeper = start(&dir, &log, 2, "keep");
    keeper.ready();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    keeper.kill();
}

#[test]
fn test_the_directory_is_under_the_runtime_directory_else_a_directory_for_the_uid() {
    assert_eq!(
        cherenkov_jobserver::location(Some(OsStr::new("/run/user/7")), Path::new("/tmp"), 7),
        Path::new("/run/user/7/cherenkov/jobserver")
    );
    assert_eq!(
        cherenkov_jobserver::location(None, Path::new("/tmp"), 7),
        Path::new("/tmp/cherenkov-7/jobserver")
    );
    assert_eq!(
        cherenkov_jobserver::location(Some(OsStr::new("")), Path::new("/tmp"), 7),
        Path::new("/tmp/cherenkov-7/jobserver"),
        "an empty runtime directory is none"
    );
}

#[test]
fn test_the_run_names_the_shared_jobserver_to_its_children_keeping_the_flags_it_had() {
    let tmp = scratch("env");
    let (dir, log) = (tmp.join("js"), tmp.join("log"));
    let fifo = format!("--jobserver-auth=fifo:{}", dir.join("fifo").display());
    let mut plain = start(&dir, &log, 2, "env");
    assert_eq!(
        plain.environment(),
        [format!("MAKEFLAGS={fifo}"), "CARGO_MAKEFLAGS=".into()]
    );
    let mut flags = start_with(&dir, &log, 2, "env", &[("MAKEFLAGS", "w -k")]);
    assert_eq!(flags.environment()[0], format!("MAKEFLAGS=w -k {fifo}"));
    // Cargo's variable is the one the crate reads first, so it carries it.
    let mut cargo = start_with(&dir, &log, 2, "env", &[("CARGO_MAKEFLAGS", "-k")]);
    assert_eq!(cargo.environment()[1], format!("CARGO_MAKEFLAGS=-k {fifo}"));
}
