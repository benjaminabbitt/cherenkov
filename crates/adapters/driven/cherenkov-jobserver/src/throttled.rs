//! An executor that holds a token while it works.

use std::sync::Arc;

use cherenkov_mutation::execution::{Budget, Observed, Patience};
use cherenkov_mutation::plan::MutantPlan;
use cherenkov_run_ports::executor::{Cancel, Driven, ExecError, MutantExecutor, Recording};

use crate::Throttle;

/// `inner`, holding a token of the jobserver for each call that runs the
/// program (a mutant, the baseline, the recording), never while idle: the
/// workers of a run, and of every run under the jobserver, are as many at
/// once as tokens.
pub struct Throttled<E> {
    inner: E,
    throttle: Arc<Throttle>,
}

impl<E> Throttled<E> {
    pub fn new(inner: E, throttle: Arc<Throttle>) -> Self {
        Throttled { inner, throttle }
    }
}

impl<E: MutantExecutor> MutantExecutor for Throttled<E> {
    fn run(&mut self, plan: &MutantPlan, budget: Budget) -> Result<Observed, ExecError> {
        let _held = self.throttle.hold();
        self.inner.run(plan, budget)
    }
    fn baseline(&mut self, patience: Patience) -> Result<Observed, ExecError> {
        let _held = self.throttle.hold();
        self.inner.baseline(patience)
    }
    fn driven(
        &mut self,
        plans: &[MutantPlan],
        budget: Budget,
    ) -> Result<Option<Vec<Driven>>, ExecError> {
        let _held = self.throttle.hold();
        self.inner.driven(plans, budget)
    }
    fn recording(&mut self, plans: &[MutantPlan], budget: Budget) -> Result<Recording, ExecError> {
        let _held = self.throttle.hold();
        self.inner.recording(plans, budget)
    }
    fn select_tests(&mut self, tests: Option<&[String]>) {
        self.inner.select_tests(tests);
    }
    fn describe(&self) -> Option<String> {
        self.inner.describe()
    }
    fn close_session(&mut self) {
        self.inner.close_session();
    }
    fn canceller(&self) -> Arc<dyn Cancel> {
        self.inner.canceller()
    }
}
