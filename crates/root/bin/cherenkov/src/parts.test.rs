use super::*;
use cherenkov_mutation::execution::{Budget, Observed, Patience};
use cherenkov_mutation::id::MutantId;
use cherenkov_run_ports::executor::ExecError;

use crate::test_scope::tests::plan_in;

struct Idle;

impl MutantExecutor for Idle {
    fn run(&mut self, _: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
        unreachable!("the parts are only assembled")
    }
    fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
        unreachable!("the parts are only assembled")
    }
}

fn part(language: &str, ids: &[&str], programs: usize) -> Part {
    let plans: Vec<MutantPlan> = ids.iter().map(|id| plan_in(id, "f")).collect();
    Part {
        language: language.to_string(),
        own: plans.clone(),
        plans,
        programs: Vec::new(),
        count: programs,
        make: Box::new(move || {
            (0..programs)
                .map(|_| Box::new(Idle) as Box<dyn MutantExecutor + Send>)
                .collect()
        }),
        viability: Standing::not_applicable(),
        _scratch: None,
    }
}

fn ids(judges: &Judges) -> Vec<String> {
    match judges {
        Judges::Only(ids) => ids.iter().map(|MutantId(id)| id.clone()).collect(),
        Judges::Every => vec!["every".to_string()],
    }
}

#[test]
fn test_every_worker_holds_every_languages_programs_in_the_order_of_the_parts() {
    let parts = [part("go", &["g1"], 1), part("rust", &["r1", "r2"], 3)];
    let workers = combined(&parts, 3);
    assert_eq!(workers.sets.len(), 3);
    assert!(workers.sets.iter().all(|set| set.len() == 4));
    assert_eq!(workers.jobs, 3);
}

#[test]
fn test_each_program_judges_the_plans_of_its_own_language_only() {
    let parts = [part("go", &["g1"], 1), part("rust", &["r1", "r2"], 2)];
    let judged: Vec<Vec<String>> = combined(&parts, 1).judges.iter().map(ids).collect();
    assert_eq!(
        judged,
        [vec!["g1"], vec!["r1", "r2"], vec!["r1", "r2"]]
            .map(|ids| ids.into_iter().map(String::from).collect::<Vec<_>>())
    );
}

fn skipped_rust() -> Part {
    Part {
        viability: Standing {
            viability: Viability::Skipped,
            reason: Some("a-code".to_string()),
        },
        ..part("rust", &["r1"], 1)
    }
}

#[test]
fn test_the_run_s_viability_is_its_rust_part_s_beside_a_go_part() {
    let parts = [part("go", &["g1"], 1), skipped_rust()];
    assert_eq!(
        viability_of(&parts),
        Standing {
            viability: Viability::Skipped,
            reason: Some("a-code".to_string())
        }
    );
}

#[test]
fn test_the_run_s_viability_is_not_applicable_with_no_rust_part() {
    let parts = [part("go", &["g1"], 1), part("python", &["p1"], 1)];
    assert_eq!(viability_of(&parts), Standing::not_applicable());
    assert_eq!(viability_of(&[]), Standing::not_applicable());
}
