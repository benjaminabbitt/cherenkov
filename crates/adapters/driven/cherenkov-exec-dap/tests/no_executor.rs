//! A language with mutants planned and nothing that can run them: its
//! program passes a baseline of nothing and decides each mutant unsupported
//! for having no executor, never running anything.

use std::time::Duration;

use cherenkov_exec_dap::routing::NoExecutor;
use cherenkov_mutation::execution::{Budget, Patience, RawOutcome};
use cherenkov_mutation::plan::MutantPlan;
use cherenkov_run_ports::executor::{MutantExecutor, Selection};
use coded_diagnostic::Diagnostic;

const BUDGET: Budget = Budget {
    timeout: Duration::from_secs(1),
};

fn any_plan() -> MutantPlan {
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
            std::sync::Arc::from("pub fn f() -> bool { true }\n"),
        )
        .unwrap();
    cherenkov_mutation::plan::plan_file(&file, &profile, &cherenkov_mutation::operator::catalog())
        .plans
        .remove(0)
}

#[test]
fn test_a_mutant_of_a_language_with_no_executor_is_unsupported_for_it() {
    let mut program = NoExecutor::new("python");
    let observed = program.run(&any_plan(), BUDGET).unwrap();
    let RawOutcome::Unsupported { why } = observed.outcome else {
        panic!("expected unsupported, got {:?}", observed.outcome);
    };
    assert_eq!(why.code(), "cherenkov-exec-dap-no-executor");
    assert!(
        why.args()
            .iter()
            .any(|(name, arg)| *name == "language" && format!("{arg:?}").contains("python")),
        "{:?}",
        why.args()
    );
}

#[test]
fn test_the_program_of_a_language_with_no_executor_passes_its_baseline_and_names_the_language() {
    let mut program = NoExecutor::new("python");
    let baseline = program.baseline(Patience::default()).unwrap();
    assert!(matches!(
        baseline.outcome,
        RawOutcome::Exited { code: 0, .. }
    ));
    assert_eq!(
        program.describe().as_deref(),
        Some("no executor for python")
    );
    let recording = program.recording(&[any_plan()], BUDGET).unwrap();
    assert!(matches!(recording.selection, Selection::EveryTest { .. }));
    assert_eq!(recording.driven, None);
}
