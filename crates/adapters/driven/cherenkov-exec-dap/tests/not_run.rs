//! A mutant in a file the build does not compile (a cfg or a cargo feature
//! is off) is decided unsupported, never run and never recorded in a program.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cherenkov_exec_dap::reason::Reason;
use cherenkov_exec_dap::routing::NotRun;
use cherenkov_mutation::execution::{Budget, Observed, Patience, RawOutcome, Tier};
use cherenkov_mutation::id::MutantId;
use cherenkov_mutation::plan::MutantPlan;
use cherenkov_run_ports::executor::{Driven, ExecError, MutantExecutor};
use coded_diagnostic::Diagnostic;

#[derive(Default, Clone)]
struct Seen(Arc<Mutex<Vec<String>>>);

struct Program(Seen);

impl MutantExecutor for Program {
    fn run(&mut self, plan: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
        self.0.0.lock().unwrap().push(format!("run {}", plan.id.0));
        Ok(RawOutcome::Exited {
            code: 0,
            tier: Tier::P,
            wall: Duration::ZERO,
        }
        .into())
    }
    fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
        Ok(RawOutcome::Exited {
            code: 0,
            tier: Tier::P,
            wall: Duration::ZERO,
        }
        .into())
    }
    fn driven(
        &mut self,
        plans: &[MutantPlan],
        _: Budget,
    ) -> Result<Option<Vec<Driven>>, ExecError> {
        let mut seen = self.0.0.lock().unwrap();
        seen.extend(plans.iter().map(|p| format!("drive {}", p.id.0)));
        Ok(Some(plans.iter().map(|_| Driven::Every).collect()))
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

fn without(ids: &[&str]) -> (NotRun<Program>, Seen) {
    let seen = Seen::default();
    let unbuilt: BTreeMap<MutantId, Reason> = ids
        .iter()
        .map(|i| (MutantId((*i).into()), Reason::NotInBuild))
        .collect();
    (NotRun::new(Program(seen.clone()), Arc::new(unbuilt)), seen)
}

const BUDGET: Budget = Budget {
    timeout: Duration::from_secs(1),
};

#[test]
fn test_a_mutant_not_in_the_build_is_unsupported_for_not_being_compiled_and_never_run() {
    let (mut program, seen) = without(&["off"]);
    let observed = program.run(&plan_of("off"), BUDGET).unwrap();
    let RawOutcome::Unsupported { why } = observed.outcome else {
        panic!("expected unsupported, got {:?}", observed.outcome);
    };
    assert_eq!(why.code(), "cherenkov-exec-dap-not-in-build");
    assert!(seen.0.lock().unwrap().is_empty());
}

#[test]
fn test_a_mutant_of_code_run_at_compile_time_is_unsupported_for_that_and_never_run() {
    let reasons = BTreeMap::from([(MutantId("macro".into()), Reason::CompileTimeCode)]);
    let seen = Seen::default();
    let mut program = NotRun::new(Program(seen.clone()), Arc::new(reasons));
    let observed = program.run(&plan_of("macro"), BUDGET).unwrap();
    let RawOutcome::Unsupported { why } = observed.outcome else {
        panic!("expected unsupported, got {:?}", observed.outcome);
    };
    assert_eq!(why.code(), "cherenkov-exec-dap-compile-time-code");
    assert!(seen.0.lock().unwrap().is_empty());
}

#[test]
fn test_a_mutant_in_the_build_is_run_as_ever() {
    let (mut program, seen) = without(&["off"]);
    program.run(&plan_of("on"), BUDGET).unwrap();
    assert_eq!(*seen.0.lock().unwrap(), ["run on"]);
}

#[test]
fn test_a_recording_leaves_the_unbuilt_out_and_has_them_called_so_they_are_decided_by_the_run() {
    let (mut program, seen) = without(&["off"]);
    let plans = [plan_of("a"), plan_of("off"), plan_of("b")];
    let driven = program.driven(&plans, BUDGET).unwrap().unwrap();
    assert_eq!(*seen.0.lock().unwrap(), ["drive a", "drive b"]);
    assert_eq!(driven, [Driven::Every, Driven::Every, Driven::Every]);
}

#[test]
fn test_a_recording_a_program_cannot_make_stays_none() {
    struct Blind;
    impl MutantExecutor for Blind {
        fn run(&mut self, _: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
            unreachable!()
        }
        fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
            unreachable!()
        }
    }
    let mut program = NotRun::new(Blind, Arc::default());
    assert_eq!(program.driven(&[plan_of("a")], BUDGET).unwrap(), None);
}
