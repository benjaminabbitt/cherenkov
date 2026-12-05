//! An executor under a jobserver: each call that runs the program holds a
//! token, the calls that do not run it pass straight through.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cherenkov_jobserver::{Throttle, Throttled};
use cherenkov_mutation::edit::Edit;
use cherenkov_mutation::execution::{Budget, Observed, Patience, RawOutcome, Tier};
use cherenkov_mutation::id::MutantId;
use cherenkov_mutation::plan::{Action, MutantPlan, Requires};
use cherenkov_mutation::syntax::{Pos, Span};
use cherenkov_run_ports::executor::{
    Cancel, Driven, ExecError, MutantExecutor, Recording, Selection,
};

/// What the fake executors of a test saw, together.
#[derive(Default)]
struct Seen {
    in_flight: AtomicUsize,
    most: AtomicUsize,
    selected: Mutex<Vec<Option<Vec<String>>>>,
    closed: AtomicUsize,
    cancelled: AtomicUsize,
}

struct Fake(Arc<Seen>);

impl Fake {
    /// A call that takes a while, as running a program does.
    fn working(&self) {
        let now = self.0.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.0.most.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

fn exited(code: i32) -> Observed {
    RawOutcome::Exited {
        code,
        tier: Tier::P,
        wall: Duration::ZERO,
    }
    .into()
}

struct Cancelling(Arc<Seen>);

impl Cancel for Cancelling {
    fn cancel(&self) {
        self.0.cancelled.fetch_add(1, Ordering::SeqCst);
    }
}

impl MutantExecutor for Fake {
    fn run(&mut self, _: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
        self.working();
        Ok(exited(3))
    }
    fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
        self.working();
        Ok(exited(4))
    }
    fn driven(&mut self, _: &[MutantPlan], _: Budget) -> Result<Option<Vec<Driven>>, ExecError> {
        self.working();
        Ok(Some(vec![Driven::Tests(vec!["a::b".into()])]))
    }
    fn recording(&mut self, _: &[MutantPlan], _: Budget) -> Result<Recording, ExecError> {
        self.working();
        Ok(Recording {
            tests: Some(7),
            selection: Selection::Recorded,
            driven: None,
        })
    }
    fn select_tests(&mut self, tests: Option<&[String]>) {
        self.0
            .selected
            .lock()
            .unwrap()
            .push(tests.map(<[String]>::to_vec));
    }
    fn describe(&self) -> Option<String> {
        Some("the fake program".into())
    }
    fn close_session(&mut self) {
        self.0.closed.fetch_add(1, Ordering::SeqCst);
    }
    fn canceller(&self) -> Arc<dyn Cancel> {
        Arc::new(Cancelling(self.0.clone()))
    }
}

fn plan() -> MutantPlan {
    let at = Pos {
        byte: 0,
        line: 1,
        col: 1,
    };
    MutantPlan {
        id: MutantId("0000000000000001".into()),
        operator: "stmt",
        mutation: None,
        file: PathBuf::from("lib.rs"),
        function: Some("f".into()),
        stop_at: at,
        action: Action::EvalReturn {
            value_text: "true".into(),
        },
        edit: Edit::DeleteStatement,
        site: Span { start: at, end: at },
        requires: Requires::empty(),
        operands: Vec::new(),
        operand_texts: Vec::new(),
        original: "x".into(),
        mutated: None,
    }
}

fn budget() -> Budget {
    Budget {
        timeout: Duration::from_secs(1),
    }
}

/// Two throttled executors, each calling `call` once at the same time, on a
/// jobserver with no token to spare (the process's own is the only one):
/// the most calls in flight together.
fn most_together(call: fn(&mut Throttled<Fake>)) -> usize {
    let throttle = Arc::new(Throttle::new(jobserver::Client::new(0).unwrap()).unwrap());
    let seen = Arc::new(Seen::default());
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let mut executor = Throttled::new(Fake(seen.clone()), throttle.clone());
            std::thread::spawn(move || call(&mut executor))
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    seen.most.load(Ordering::SeqCst)
}

#[test]
fn test_running_a_mutant_holds_a_token_for_the_call() {
    assert_eq!(
        most_together(|e| {
            e.run(&plan(), budget()).unwrap();
        }),
        1
    );
}

#[test]
fn test_the_baseline_holds_a_token_for_the_call() {
    assert_eq!(
        most_together(|e| {
            e.baseline(Patience::default()).unwrap();
        }),
        1
    );
}

#[test]
fn test_the_driven_run_holds_a_token_for_the_call() {
    assert_eq!(
        most_together(|e| {
            e.driven(&[], budget()).unwrap();
        }),
        1
    );
}

#[test]
fn test_the_recording_holds_a_token_for_the_call() {
    assert_eq!(
        most_together(|e| {
            e.recording(&[], budget()).unwrap();
        }),
        1
    );
}

fn throttled() -> (Throttled<Fake>, Arc<Seen>, Arc<Throttle>) {
    let throttle = Arc::new(Throttle::new(jobserver::Client::new(0).unwrap()).unwrap());
    let seen = Arc::new(Seen::default());
    (
        Throttled::new(Fake(seen.clone()), throttle.clone()),
        seen,
        throttle,
    )
}

#[test]
fn test_the_calls_that_run_the_program_return_what_it_returned() {
    let (mut executor, _, _) = throttled();
    let code = |observed: Observed| match observed.outcome {
        RawOutcome::Exited { code, .. } => code,
        other => panic!("{other:?}"),
    };
    assert_eq!(code(executor.run(&plan(), budget()).unwrap()), 3);
    assert_eq!(code(executor.baseline(Patience::default()).unwrap()), 4);
    assert_eq!(
        executor.driven(&[], budget()).unwrap(),
        Some(vec![Driven::Tests(vec!["a::b".into()])])
    );
    let recording = executor.recording(&[], budget()).unwrap();
    assert_eq!(recording.tests, Some(7));
    assert_eq!(recording.selection, Selection::Recorded);
}

#[test]
fn test_the_calls_that_do_not_run_the_program_pass_through_without_a_token() {
    let (mut executor, seen, throttle) = throttled();
    // Every token is held elsewhere: a call that waited for one would hang.
    let _only_token = throttle.hold();
    executor.select_tests(Some(&["a::b".to_string()]));
    executor.select_tests(None);
    executor.close_session();
    executor.canceller().cancel();
    assert_eq!(
        *seen.selected.lock().unwrap(),
        [Some(vec!["a::b".to_string()]), None]
    );
    assert_eq!(executor.describe().as_deref(), Some("the fake program"));
    assert_eq!(seen.closed.load(Ordering::SeqCst), 1);
    assert_eq!(seen.cancelled.load(Ordering::SeqCst), 1);
}
