//! The budget a jobserver gives a run's workers, held against `jobserver`
//! (cargo's implementation of the protocol): a real jobserver made in this
//! process, and the environment a child would be given for it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use cherenkov_jobserver::Throttle;

/// A jobserver of `tokens` tokens, joined.
fn jobserver_of(tokens: usize) -> (jobserver::Client, Arc<Throttle>) {
    let client = jobserver::Client::new(tokens).unwrap();
    let throttle = Arc::new(Throttle::new(client.clone()).unwrap());
    (client, throttle)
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
    let (_client, throttle) = jobserver_of(2);
    assert_eq!(most_at_once(&throttle, 6), 3);
}

#[test]
fn test_a_jobserver_without_spare_tokens_runs_one_worker_at_a_time() {
    let (_client, throttle) = jobserver_of(0);
    assert_eq!(most_at_once(&throttle, 4), 1);
}

#[test]
fn test_every_token_taken_is_given_back_when_its_hold_ends() {
    let (client, throttle) = jobserver_of(3);
    most_at_once(&throttle, 8);
    // The helper thread ends with the budget, returning what it still held.
    drop(throttle);
    assert_eq!(client.available().unwrap(), 3);
}

#[test]
fn test_a_hold_waits_for_a_token_another_client_gives_back() {
    let (client, throttle) = jobserver_of(1);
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

/// A token the jobserver gives after the worker that asked for it has
/// gone on with another (the implicit token, released meanwhile) is not
/// kept: it goes back to the jobserver while the budget is still joined.
#[test]
fn test_a_jobserver_token_arriving_after_its_asker_was_served_goes_straight_back() {
    let (client, throttle) = jobserver_of(1);
    let implicit = throttle.hold();
    // The jobserver's one token is out, so the asker's request stays open.
    let taken = client.acquire().unwrap();
    let served = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let asker = {
        let (throttle, served, release) = (throttle.clone(), served.clone(), release.clone());
        std::thread::spawn(move || {
            let _held = throttle.hold();
            served.wait();
            release.wait();
        })
    };
    std::thread::sleep(Duration::from_millis(200));
    // The asker goes on with the implicit token; its request is still open.
    drop(implicit);
    served.wait();
    drop(taken);
    let mut back = false;
    for _ in 0..100 {
        if client.available().unwrap() == 1 {
            back = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    release.wait();
    asker.join().unwrap();
    assert!(
        back,
        "the late token was kept by a budget with no worker wanting it"
    );
}
