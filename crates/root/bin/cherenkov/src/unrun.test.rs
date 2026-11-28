use super::*;
use crate::test_scope::tests::plan_in;
use cherenkov_exec_dap::toolchain::Package;

fn package(name: &str, compile_time: &[&str]) -> Package {
    Package {
        name: name.to_string(),
        dir: PathBuf::from(format!("/w/{name}")),
        deps: Vec::new(),
        compile_time: compile_time.iter().map(PathBuf::from).collect(),
    }
}

fn packages() -> Vec<Package> {
    vec![
        package("app", &["/w/app/build.rs"]),
        package("derive", &["/w/derive/src"]),
    ]
}

fn compiled() -> Vec<PathBuf> {
    ["/w/app/src/lib.rs", "/w/derive/src/lib.rs"]
        .map(PathBuf::from)
        .to_vec()
}

fn split_of(files: &[&str], tests: &TestPackages) -> (Vec<String>, Vec<(String, Reason)>) {
    let plans: Vec<MutantPlan> = files.iter().map(|f| plan_in(f, f)).collect();
    let split = split(plans, &compiled(), Path::new("/w"), &packages(), tests);
    (
        split.runnable.iter().map(|p| p.id.0.clone()).collect(),
        split.unrun.into_iter().map(|(p, r)| (p.id.0, r)).collect(),
    )
}

#[test]
fn test_a_mutant_of_a_compiled_file_is_runnable() {
    let (runnable, unrun) = split_of(&["app/src/lib.rs"], &TestPackages::Mutated);
    assert_eq!(runnable, ["app/src/lib.rs"]);
    assert!(unrun.is_empty());
}

#[test]
fn test_a_mutant_of_a_file_the_build_does_not_compile_is_not_in_the_build() {
    let (runnable, unrun) = split_of(&["app/src/form.rs"], &TestPackages::Mutated);
    assert!(runnable.is_empty());
    assert_eq!(unrun, [("app/src/form.rs".to_string(), Reason::NotInBuild)]);
}

#[test]
fn test_a_build_script_s_mutant_is_compile_time_code_whatever_tests_run_and_even_if_not_compiled() {
    for tests in [TestPackages::Workspace, TestPackages::Mutated] {
        let (_, unrun) = split_of(&["app/build.rs"], &tests);
        assert_eq!(
            unrun,
            [("app/build.rs".to_string(), Reason::CompileTimeCode)]
        );
    }
}

#[test]
fn test_a_proc_macro_crate_s_mutant_is_judged_when_its_own_tests_are_in_the_run() {
    let named = TestPackages::Named(vec!["derive".to_string()]);
    for tests in [TestPackages::Mutated, TestPackages::Workspace, named] {
        let (runnable, unrun) = split_of(&["derive/src/lib.rs"], &tests);
        assert_eq!(runnable, ["derive/src/lib.rs"], "{tests:?}");
        assert!(unrun.is_empty());
    }
}

#[test]
fn test_a_proc_macro_crate_s_mutant_is_compile_time_code_when_its_own_tests_are_not_in_the_run() {
    let tests = TestPackages::Named(vec!["app".to_string()]);
    let (runnable, unrun) = split_of(&["derive/src/lib.rs"], &tests);
    assert!(runnable.is_empty());
    assert_eq!(
        unrun,
        [("derive/src/lib.rs".to_string(), Reason::CompileTimeCode)]
    );
}

#[test]
fn test_the_unrun_mutants_are_a_map_of_their_reasons() {
    let tests = TestPackages::Named(vec!["app".to_string()]);
    let plans = ["derive/src/lib.rs", "app/src/form.rs"].map(|f| plan_in(f, f));
    let split = split(
        plans.to_vec(),
        &compiled(),
        Path::new("/w"),
        &packages(),
        &tests,
    );
    let map = reasons(&split.unrun);
    assert_eq!(
        map[&MutantId("derive/src/lib.rs".into())],
        Reason::CompileTimeCode
    );
    assert_eq!(map[&MutantId("app/src/form.rs".into())], Reason::NotInBuild);
}
