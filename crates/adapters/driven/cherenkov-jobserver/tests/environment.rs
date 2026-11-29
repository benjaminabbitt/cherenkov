//! The jobserver a process is started under: the test binary runs itself as
//! a child with the jobserver in its environment (`from_env` is called once,
//! early, by the process that was given it), as the real run is.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const CHILD: &str = "CHERENKOV_JOBSERVER_TEST_CHILD";

/// The most holds taken at once, over `threads` threads.
fn most_at_once(throttle: &Arc<cherenkov_jobserver::Throttle>, threads: usize) -> usize {
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let (throttle, now, most) = (throttle.clone(), now.clone(), most.clone());
            std::thread::spawn(move || {
                let _held = throttle.hold();
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(150));
                now.fetch_sub(1, Ordering::SeqCst);
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    most.load(Ordering::SeqCst)
}

/// What the child does: join the jobserver its environment names and say
/// how many workers ran at once (`none` and `unusable` otherwise).
#[test]
fn child_reports_the_workers_at_once() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let said = match cherenkov_jobserver::from_env(1) {
        Ok(Some(throttle)) => format!("most={}", most_at_once(&Arc::new(throttle), 6)),
        Ok(None) => "none".to_string(),
        Err(_) => "unusable".to_string(),
    };
    // On stderr, which libtest never prefixes with its own `test ... ` line
    // (it does on stdout when it runs one test thread).
    eprintln!("SAID {said}");
}

/// What a child says when it is started with `configure`d.
fn child_says(configure: impl FnOnce(&mut Command)) -> String {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "child_reports_the_workers_at_once",
            "--exact",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env_remove("CARGO_MAKEFLAGS")
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS");
    configure(&mut command);
    let out = command.output().unwrap();
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .find_map(|l| l.strip_prefix("SAID ").map(String::from))
        .unwrap_or_else(|| panic!("the child said nothing: {out:?}"))
}

#[test]
fn test_a_child_of_a_jobserver_runs_the_implicit_token_and_the_tokens_given_at_once() {
    let client = jobserver::Client::new(2).unwrap();
    let said = child_says(|c| client.configure(c));
    assert_eq!(said, "most=3");
    assert_eq!(client.available().unwrap(), 2, "every token given back");
}

#[test]
fn test_no_jobserver_in_the_environment_is_none() {
    assert_eq!(child_says(|_| ()), "none");
    assert_eq!(
        child_says(|c| {
            c.env("MAKEFLAGS", "w -j4");
        }),
        "none"
    );
}

#[test]
fn test_a_jobserver_the_process_was_not_given_is_unusable() {
    let closed = child_says(|c| {
        c.env("MAKEFLAGS", "w --jobserver-auth=-2,-2");
    });
    assert_eq!(closed, "unusable");
    let unopened = child_says(|c| {
        c.env("CARGO_MAKEFLAGS", "--jobserver-auth=998,999");
    });
    assert_eq!(unopened, "unusable");
}

#[test]
fn test_a_fifo_jobserver_is_used() {
    let dir = std::env::temp_dir().join(format!("cherenkov-jobserver-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    // A fifo jobserver starts with the tokens written to it.
    let mut open = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .unwrap();
    std::io::Write::write_all(&mut open, b"++").unwrap();
    let said = child_says(|c| {
        c.env(
            "MAKEFLAGS",
            format!("--jobserver-auth=fifo:{}", fifo.display()),
        );
    });
    assert_eq!(said, "most=3");
    remove(&dir);
}

fn remove(dir: &Path) {
    std::fs::remove_dir_all(dir).unwrap();
}
