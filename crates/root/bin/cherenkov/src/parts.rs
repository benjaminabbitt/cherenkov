//! The run's languages joined into one set of workers: each language's test
//! programs, in the order of the languages' names (Go before Rust, then the
//! languages nothing can run), the same programs for every worker, and each
//! program judging the mutants of its own language alone.

use std::any::Any;
use std::collections::BTreeSet;
use std::sync::Arc;

use cherenkov_exec_dap::toolchain::TestProgram;
use cherenkov_mutation::plan::MutantPlan;
use cherenkov_run_application::layer::{Judges, Workers};
use cherenkov_run_ports::executor::MutantExecutor;

/// The executors of one worker for one language: one for each of its
/// programs.
pub(crate) type Executors = Vec<Box<dyn MutantExecutor + Send>>;

/// One language's share of a run.
pub(crate) struct Part {
    pub language: String,
    /// What the run is planned with of this language.
    pub plans: Vec<MutantPlan>,
    /// The mutants the diff names, when one was given (all of the language's
    /// otherwise).
    pub own: Vec<MutantPlan>,
    /// The test programs, which a worker is sized by.
    pub programs: Vec<TestProgram>,
    /// How many programs a worker holds for it.
    pub count: usize,
    /// One worker's executors for the language: each worker has sessions of
    /// its own.
    pub make: Box<dyn Fn() -> Executors>,
    /// What the programs need until the run ends (a scratch directory).
    pub _scratch: Option<Box<dyn Any>>,
}

impl Part {
    /// The mutants every program of the language judges.
    fn judges(&self) -> Judges {
        let ids: BTreeSet<_> = self.plans.iter().map(|p| p.id.clone()).collect();
        Judges::Only(Arc::new(ids))
    }
}

/// `jobs` workers (at least one), each holding every part's programs in the
/// parts' order, the programs of a part judging that part's plans.
pub(crate) fn combined(parts: &[Part], jobs: usize) -> Workers {
    let sets = (0..jobs.max(1))
        .map(|_| parts.iter().flat_map(|part| (part.make)()).collect())
        .collect();
    let judges = parts
        .iter()
        .flat_map(|part| std::iter::repeat_n(part.judges(), part.count))
        .collect();
    Workers::new(sets, jobs).judging(judges)
}

#[cfg(test)]
#[path = "parts.test.rs"]
mod tests;
