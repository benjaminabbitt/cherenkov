//! A test program judges only the mutants routed to it: the others are
//! never recorded in it and never run in it.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cherenkov_exec_dap::routing::{OnlyJudged, reached_by_changed};
use cherenkov_mutation::execution::{
    Budget, Observed, Patience, RawOutcome, TestReport, TestResult, Tier,
};
use cherenkov_mutation::id::MutantId;
use cherenkov_mutation::plan::MutantPlan;
use cherenkov_run_ports::executor::{Driven, ExecError, MutantExecutor, Recording, Selection};

/// What the inner program was asked to record.
#[derive(Default, Clone)]
struct Seen(Arc<Mutex<Vec<String>>>);

struct Program(Seen, Vec<Driven>);

impl MutantExecutor for Program {
    fn run(&mut self, _: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
        Ok(Observed {
            outcome: RawOutcome::Exited {
                code: 1,
                tier: Tier::P,
                wall: Duration::ZERO,
            },
            tests: vec![TestReport {
                test: "t".to_string(),
                result: TestResult::Passed,
            }],
            output_tail: None,
        })
    }
    fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
        self.run_unused(Budget::from_baseline(Duration::ZERO))
    }
    fn driven(
        &mut self,
        plans: &[MutantPlan],
        _: Budget,
    ) -> Result<Option<Vec<Driven>>, ExecError> {
        self.0
            .0
            .lock()
            .unwrap()
            .extend(plans.iter().map(|p| p.id.0.clone()));
        if !self.1.is_empty() {
            return Ok(Some(self.1.clone()));
        }
        Ok(Some(
            plans
                .iter()
                .map(|_| Driven::Tests(vec!["t".to_string()]))
                .collect(),
        ))
    }
}

impl Program {
    fn run_unused(&mut self, _: Budget) -> Result<Observed, ExecError> {
        Ok(RawOutcome::Exited {
            code: 0,
            tier: Tier::P,
            wall: Duration::ZERO,
        }
        .into())
    }
}

fn plan_of(id: &str) -> MutantPlan {
    use cherenkov_run_ports::syntax::SyntaxPort;
    let syntax = cherenkov_syntax::TreeSitterSyntax::builtin().unwrap();
    let rust = cherenkov_mutation::syntax::LanguageId::new("rust");
    let profile = syntax
        .profiles()
        .into_iter()
        .find(|p| p.lang == rust)
        .unwrap();
    let file = syntax
        .analyze(
            &rust,
            std::path::Path::new("lib.rs"),
            Arc::from("pub fn f() -> bool { true }\n"),
        )
        .unwrap();
    let mut plan = cherenkov_mutation::plan::plan_file(
        &file,
        &profile,
        &cherenkov_mutation::operator::catalog(),
    )
    .plans
    .remove(0);
    plan.id = MutantId(id.into());
    plan
}

fn judging(ids: &[&str]) -> (OnlyJudged<Program>, Seen) {
    let seen = Seen::default();
    let judged: BTreeSet<MutantId> = ids.iter().map(|i| MutantId((*i).into())).collect();
    (
        OnlyJudged::new(Program(seen.clone(), Vec::new()), Arc::new(judged)),
        seen,
    )
}

const BUDGET: Budget = Budget {
    timeout: Duration::from_secs(1),
};

#[test]
fn test_a_program_records_only_the_mutants_routed_to_it_and_the_rest_are_not_called() {
    let (mut program, seen) = judging(&["mine"]);
    let plans = [plan_of("other"), plan_of("mine"), plan_of("other2")];
    let recording = program.recording(&plans, BUDGET).unwrap();
    assert_eq!(
        *seen.0.lock().unwrap(),
        ["mine"],
        "only its mutant recorded"
    );
    assert_eq!(
        recording.driven.unwrap(),
        [
            Driven::NotCalled,
            Driven::Tests(vec!["t".to_string()]),
            Driven::NotCalled
        ],
        "answers for every plan, in order"
    );
    assert_eq!(recording.selection, Selection::Recorded);
}

#[test]
fn test_a_program_that_cannot_record_is_left_as_it_is_with_every_test_for_every_mutant() {
    struct Blind;
    impl MutantExecutor for Blind {
        fn run(&mut self, _: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
            unreachable!()
        }
        fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
            unreachable!()
        }
    }
    let judged = Arc::new(BTreeSet::from([MutantId("mine".into())]));
    let mut program = OnlyJudged::new(Blind, judged);
    let plans = [plan_of("other"), plan_of("mine")];
    let recording: Recording = program.recording(&plans, BUDGET).unwrap();
    // The run layer's invariant: a recording without selection has no
    // answers to give; routing cannot be told through it.
    assert_eq!(recording.driven, None);
    assert!(matches!(recording.selection, Selection::EveryTest { .. }));
}

fn only_changed(
    answers: Vec<Driven>,
    ids: &[&str],
    only: &[&str],
    changed: &[&str],
) -> Vec<Driven> {
    let set =
        |l: &[&str]| -> BTreeSet<MutantId> { l.iter().map(|i| MutantId((*i).into())).collect() };
    let mut program = OnlyJudged::new(Program(Seen::default(), answers), Arc::new(set(ids)))
        .with_changed(
            Arc::new(set(only)),
            changed.iter().map(|c| (*c).to_string()).collect(),
        );
    let plans: Vec<MutantPlan> = ids.iter().map(|i| plan_of(i)).collect();
    program.recording(&plans, BUDGET).unwrap().driven.unwrap()
}

#[test]
fn test_a_mutant_only_the_changed_tests_judge_runs_the_changed_tests_that_call_it() {
    let got = only_changed(
        vec![
            Driven::Tests(vec!["a".into(), "changed".into()]),
            Driven::Tests(vec!["a".into(), "b".into()]),
            Driven::Every,
            Driven::NotCalled,
            Driven::Tests(vec!["a".into()]),
        ],
        &["m1", "m2", "m3", "m4", "app"],
        &["m1", "m2", "m3", "m4"],
        &["changed"],
    );
    assert_eq!(
        got,
        [
            Driven::Tests(vec!["changed".into()]),
            Driven::NotCalled,
            Driven::Tests(vec!["changed".into()]),
            Driven::NotCalled,
            Driven::Tests(vec!["a".into()]),
        ],
        "the mutant of changed application code keeps every test that calls it"
    );
}

#[test]
fn test_the_changed_tests_reach_a_mutant_when_one_of_them_calls_it_or_the_recording_cannot_tell() {
    let mut awaiting = plan_of("awaits");
    awaiting.original = "fetch().await".to_string();
    let plans = [
        plan_of("called"),
        plan_of("other-test"),
        plan_of("uncalled"),
        plan_of("hot"),
        awaiting,
    ];
    let driven = [
        Driven::Tests(vec!["a".into(), "changed".into()]),
        Driven::Tests(vec!["a".into()]),
        Driven::NotCalled,
        Driven::Every,
        Driven::NotCalled,
    ];
    let reached = reached_by_changed(&plans, &driven, &["changed".to_string()]);
    let ids: Vec<&str> = reached.iter().map(|i| i.0.as_str()).collect();
    assert_eq!(
        ids,
        ["awaits", "called", "hot"],
        "a mutant of code that awaits may be called off a test's stack"
    );
}

/// A program that notes what it is asked.
#[derive(Default, Clone)]
struct Calls(Arc<Mutex<Vec<String>>>);

struct Noting(Calls);

impl MutantExecutor for Noting {
    fn run(&mut self, _: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
        unreachable!()
    }
    fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
        unreachable!()
    }
    fn driven(
        &mut self,
        plans: &[MutantPlan],
        _: Budget,
    ) -> Result<Option<Vec<Driven>>, ExecError> {
        let ids: Vec<String> = plans.iter().map(|p| p.id.0.clone()).collect();
        self.0
            .0
            .lock()
            .unwrap()
            .push(format!("driven {}", ids.join(",")));
        Ok(Some(plans.iter().map(|_| Driven::Every).collect()))
    }
    fn select_tests(&mut self, tests: Option<&[String]>) {
        self.0.0.lock().unwrap().push(format!("select {tests:?}"));
    }
    fn describe(&self) -> Option<String> {
        Some("the program".to_string())
    }
    fn close_session(&mut self) {
        self.0.0.lock().unwrap().push("close".to_string());
    }
}

fn noting() -> (OnlyJudged<Noting>, Calls) {
    let calls = Calls::default();
    let judged = Arc::new(BTreeSet::from([MutantId("mine".into())]));
    (OnlyJudged::new(Noting(calls.clone()), judged), calls)
}

#[test]
fn test_driven_asks_the_program_about_its_mutants_alone_and_answers_for_all() {
    let (mut program, calls) = noting();
    let plans = [plan_of("other"), plan_of("mine")];
    let driven = program.driven(&plans, BUDGET).unwrap();
    assert_eq!(driven, Some(vec![Driven::NotCalled, Driven::Every]));
    assert_eq!(*calls.0.lock().unwrap(), ["driven mine"]);
}

#[test]
fn test_a_program_s_test_selection_description_and_session_are_its_own() {
    let (mut program, calls) = noting();
    program.select_tests(Some(&["t".to_string()]));
    program.select_tests(None);
    program.close_session();
    assert_eq!(program.describe().as_deref(), Some("the program"));
    assert_eq!(
        *calls.0.lock().unwrap(),
        ["select Some([\"t\"])", "select None", "close"]
    );
}

#[test]
fn test_a_judged_program_s_runs_and_baseline_are_forwarded_with_their_tests() {
    let judged = Arc::new(BTreeSet::from([MutantId("mine".into())]));
    let mut program = OnlyJudged::new(Program(Seen::default(), Vec::new()), judged);
    let ran = program.run(&plan_of("mine"), BUDGET).unwrap();
    assert!(matches!(ran.outcome, RawOutcome::Exited { code: 1, .. }));
    assert_eq!(ran.tests.len(), 1, "{ran:?}");
    let baseline = program.baseline(Patience::default()).unwrap();
    assert!(matches!(
        baseline.outcome,
        RawOutcome::Exited { code: 0, .. }
    ));
}

/// An executor whose canceller counts its cancels.
struct Counting(Arc<std::sync::atomic::AtomicUsize>);

struct CountsCancels(Arc<std::sync::atomic::AtomicUsize>);

impl cherenkov_run_ports::executor::Cancel for CountsCancels {
    fn cancel(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl MutantExecutor for Counting {
    fn run(&mut self, _: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
        unreachable!("never run")
    }
    fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
        unreachable!("never run")
    }
    fn canceller(&self) -> Arc<dyn cherenkov_run_ports::executor::Cancel> {
        Arc::new(CountsCancels(self.0.clone()))
    }
}

#[test]
fn test_a_program_judging_only_some_mutants_hands_back_the_inner_programs_canceller() {
    let cancels = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let program = OnlyJudged::new(Counting(cancels.clone()), Arc::default());
    program.canceller().cancel();
    assert_eq!(cancels.load(std::sync::atomic::Ordering::SeqCst), 1);
}
