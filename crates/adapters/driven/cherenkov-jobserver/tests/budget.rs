//! The budget a jobserver gives a run's workers, held against `jobserver`
//! (cargo's implementation of the protocol): a real jobserver made in this
//! process, and the environment a child would be given for it.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use cherenkov_jobserver::{Throttle, from_env};

/// A jobserver of `tokens` tokens, and the variables that name it.
fn jobserver_of(tokens: usize) -> (jobserver::Client, HashMap<String, String>) {
    let client = jobserver::Client::new(tokens).unwrap();
    let mut command = Command::new("true");
    client.configure(&mut command);
    let env = command
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
        .collect();
    (client, env)
}

fn throttle_over(env: &HashMap<String, String>) -> Arc<Throttle> {
    let found = from_env(|name| env.get(name).cloned());
    Arc::new(found.unwrap().expect("a jobserver is named"))
}

/// The most holds taken at once when `threads` threads each hold for a
/// while.
fn most_at_once(throttle: &Arc<Throttle>, threads: usize) -> usize {
    let now = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let (throttle, now, most) = (throttle.clone(), now.clone(), most.clone());
            std::thread::spawn(move || {
                let held = throttle.hold();
                let at_once = now.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(at_once, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(150));
                now.fetch_sub(1, Ordering::SeqCst);
                drop(held);
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    most.load(Ordering::SeqCst)
}

#[test]
fn test_workers_at_once_are_the_implicit_token_and_the_tokens_the_jobserver_gives() {
    let (_client, env) = jobserver_of(2);
    let throttle = throttle_over(&env);
    assert_eq!(most_at_once(&throttle, 6), 3);
}

#[test]
fn test_a_jobserver_without_spare_tokens_runs_one_worker_at_a_time() {
    let (_client, env) = jobserver_of(0);
    let throttle = throttle_over(&env);
    assert_eq!(most_at_once(&throttle, 4), 1);
}

#[test]
fn test_every_token_taken_is_given_back_when_its_hold_ends() {
    let (client, env) = jobserver_of(3);
    let throttle = throttle_over(&env);
    most_at_once(&throttle, 8);
    assert_eq!(client.available().unwrap(), 3);
}

#[test]
fn test_a_hold_waits_for_a_token_another_client_gives_back() {
    let (client, env) = jobserver_of(1);
    let throttle = throttle_over(&env);
    let _implicit = throttle.hold();
    let taken = client.acquire().unwrap();
    let started = Arc::new(Barrier::new(2));
    let waiting = {
        let (throttle, started) = (throttle.clone(), started.clone());
        std::thread::spawn(move || {
            started.wait();
            let _held = throttle.hold();
        })
    };
    started.wait();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!waiting.is_finished(), "a hold went on with no token");
    drop(taken);
    waiting.join().unwrap();
}

#[test]
fn test_no_jobserver_in_the_environment_is_none() {
    assert!(from_env(|_| None).unwrap().is_none());
    let plain = |_: &str| Some("w -j4".to_string());
    assert!(from_env(plain).unwrap().is_none());
}

#[test]
fn test_a_jobserver_the_process_was_not_given_is_an_error_naming_it() {
    let closed = |_: &str| Some("w --jobserver-auth=-2,-2".to_string());
    assert!(from_env(closed).is_err());
    let unopened = |_: &str| Some("--jobserver-auth=998,999".to_string());
    assert!(from_env(unopened).is_err());
}

#[test]
fn test_cargos_variable_is_read_before_make_s() {
    let (_client, env) = jobserver_of(1);
    let flags = env.get("CARGO_MAKEFLAGS").or(env.get("MAKEFLAGS")).unwrap();
    let both = |name: &str| match name {
        "CARGO_MAKEFLAGS" => Some(flags.clone()),
        "MAKEFLAGS" => Some("--jobserver-auth=-2,-2".to_string()),
        _ => None,
    };
    assert!(from_env(both).unwrap().is_some());
}

#[test]
fn test_a_fifo_jobserver_is_used() {
    let dir = std::env::temp_dir().join(format!("cherenkov-jobserver-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("fifo");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success());
    let flags = format!("--jobserver-auth=fifo:{}", fifo.display());
    let throttle = from_env(|_| Some(flags.clone())).unwrap().unwrap();
    // A fifo jobserver starts with the tokens written to it.
    let mut writer = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .unwrap();
    std::io::Write::write_all(&mut writer, b"++").unwrap();
    assert_eq!(most_at_once(&Arc::new(throttle), 5), 3);
    std::fs::remove_dir_all(dir).unwrap();
}
