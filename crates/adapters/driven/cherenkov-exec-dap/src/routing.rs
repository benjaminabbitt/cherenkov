//! Which test programs judge which mutants. A workspace's mutants are
//! judged by the tests of some of its packages (the mutated one's, as
//! cargo-mutants does by default); the program of any other package says
//! nothing of them, so it is neither recorded with them nor run with them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cherenkov_mutation::execution::{Budget, Observed, Patience, RawOutcome, Tier};
use cherenkov_mutation::id::MutantId;
use cherenkov_mutation::plan::MutantPlan;
use cherenkov_run_ports::executor::{Driven, ExecError, MutantExecutor, Recording};

use crate::reason::Reason;
use coded_diagnostic::Report;

/// A test program that judges only the mutants `judged` holds: for any
/// other, the recording says [`Driven::NotCalled`], which the run layer
/// takes to say that the program has nothing to tell of it. A program that
/// cannot record (it answers none) is left as it is: the run layer allows no
/// answers beside a selection of every test.
pub struct OnlyJudged<E> {
    inner: E,
    judged: Arc<BTreeSet<MutantId>>,
    /// Mutants only the changed tests judge, and those tests.
    only_changed: Arc<BTreeSet<MutantId>>,
    changed: Vec<String>,
}

impl<E> OnlyJudged<E> {
    pub fn new(inner: E, judged: Arc<BTreeSet<MutantId>>) -> Self {
        OnlyJudged {
            inner,
            judged,
            only_changed: Arc::default(),
            changed: Vec::new(),
        }
    }

    /// The mutants in `only` are judged by the `changed` tests alone (their
    /// libtest names in this program): each runs those of them that call
    /// it, and none when they do not.
    pub fn with_changed(mut self, only: Arc<BTreeSet<MutantId>>, changed: Vec<String>) -> Self {
        self.only_changed = only;
        self.changed = changed;
        self
    }

    /// The plans this program judges.
    fn mine(&self, plans: &[MutantPlan]) -> Vec<MutantPlan> {
        plans
            .iter()
            .filter(|p| self.judged.contains(&p.id))
            .cloned()
            .collect()
    }

    /// `found` for the judged plans, as the answer for all `plans`, in
    /// order.
    fn spread(&self, plans: &[MutantPlan], found: Vec<Driven>) -> Vec<Driven> {
        let mut found = found.into_iter();
        plans
            .iter()
            .map(|p| {
                if !self.judged.contains(&p.id) {
                    return Driven::NotCalled;
                }
                let driven = found.next().unwrap_or(Driven::Every);
                if self.only_changed.contains(&p.id) {
                    self.of_changed(driven)
                } else {
                    driven
                }
            })
            .collect()
    }

    /// `driven`, as far as the changed tests are concerned.
    fn of_changed(&self, driven: Driven) -> Driven {
        of_changed(driven, &self.changed)
    }
}

/// `driven`, as far as the `changed` tests are concerned: the changed tests
/// among those that call the function, none when they do not.
fn of_changed(driven: Driven, changed: &[String]) -> Driven {
    let tests = match driven {
        Driven::NotCalled => return Driven::NotCalled,
        Driven::Every => changed.to_vec(),
        Driven::Tests(tests) => tests.into_iter().filter(|t| changed.contains(t)).collect(),
    };
    if tests.is_empty() {
        Driven::NotCalled
    } else {
        Driven::Tests(tests)
    }
}

/// The mutants of `plans` that the `changed` tests reach, given what a
/// recording of those tests saw of each (`driven`, in order): those a
/// changed test calls, and those the recording cannot tell (called by every
/// test, or code that awaits, which may be polled off a test's stack). The
/// rest are not the changed tests' to judge.
pub fn reached_by_changed(
    plans: &[MutantPlan],
    driven: &[Driven],
    changed: &[String],
) -> BTreeSet<MutantId> {
    plans
        .iter()
        .zip(driven)
        .filter(|(plan, driven)| {
            plan.original.contains(".await")
                || of_changed((*driven).clone(), changed) != Driven::NotCalled
        })
        .map(|(plan, _)| plan.id.clone())
        .collect()
}

impl<E: MutantExecutor> MutantExecutor for OnlyJudged<E> {
    fn run(&mut self, plan: &MutantPlan, budget: Budget) -> Result<Observed, ExecError> {
        self.inner.run(plan, budget)
    }
    fn baseline(&mut self, patience: Patience) -> Result<Observed, ExecError> {
        self.inner.baseline(patience)
    }
    fn driven(
        &mut self,
        plans: &[MutantPlan],
        budget: Budget,
    ) -> Result<Option<Vec<Driven>>, ExecError> {
        let found = self.inner.driven(&self.mine(plans), budget)?;
        Ok(found.map(|found| self.spread(plans, found)))
    }
    fn recording(&mut self, plans: &[MutantPlan], budget: Budget) -> Result<Recording, ExecError> {
        let mut recording = self.inner.recording(&self.mine(plans), budget)?;
        recording.driven = recording
            .driven
            .take()
            .map(|found| self.spread(plans, found));
        Ok(recording)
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
    fn canceller(&self) -> std::sync::Arc<dyn cherenkov_run_ports::executor::Cancel> {
        self.inner.canceller()
    }
}

/// An executor that calls a mutant unsupported, without running it, for the
/// reason `unrun` holds of it: its file is not compiled in this build (a cfg
/// or a cargo feature is off), or its code runs inside rustc where no test
/// program observes it. The recording leaves such a mutant out of the inner
/// executor and says [`Driven::Every`] of it, so the run layer asks for its
/// outcome, which is this one.
pub struct NotRun<E> {
    inner: E,
    unrun: Arc<BTreeMap<MutantId, Reason>>,
}

impl<E> NotRun<E> {
    pub fn new(inner: E, unrun: Arc<BTreeMap<MutantId, Reason>>) -> Self {
        NotRun { inner, unrun }
    }

    /// The plans that are to be run.
    fn built(&self, plans: &[MutantPlan]) -> Vec<MutantPlan> {
        plans
            .iter()
            .filter(|p| !self.unrun.contains_key(&p.id))
            .cloned()
            .collect()
    }

    /// `found` for the built plans, as the answer for all `plans`, in order.
    fn spread(&self, plans: &[MutantPlan], found: Vec<Driven>) -> Vec<Driven> {
        let mut found = found.into_iter();
        plans
            .iter()
            .map(|p| {
                if self.unrun.contains_key(&p.id) {
                    Driven::Every
                } else {
                    found.next().unwrap_or(Driven::Every)
                }
            })
            .collect()
    }
}

impl<E: MutantExecutor> MutantExecutor for NotRun<E> {
    fn run(&mut self, plan: &MutantPlan, budget: Budget) -> Result<Observed, ExecError> {
        if let Some(reason) = self.unrun.get(&plan.id) {
            return Ok(Observed::bare(RawOutcome::Unsupported {
                why: Report::of(reason),
            }));
        }
        self.inner.run(plan, budget)
    }
    fn baseline(&mut self, patience: Patience) -> Result<Observed, ExecError> {
        self.inner.baseline(patience)
    }
    fn driven(
        &mut self,
        plans: &[MutantPlan],
        budget: Budget,
    ) -> Result<Option<Vec<Driven>>, ExecError> {
        let found = self.inner.driven(&self.built(plans), budget)?;
        Ok(found.map(|found| self.spread(plans, found)))
    }
    fn recording(&mut self, plans: &[MutantPlan], budget: Budget) -> Result<Recording, ExecError> {
        let mut recording = self.inner.recording(&self.built(plans), budget)?;
        recording.driven = recording
            .driven
            .take()
            .map(|found| self.spread(plans, found));
        Ok(recording)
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
    fn canceller(&self) -> std::sync::Arc<dyn cherenkov_run_ports::executor::Cancel> {
        self.inner.canceller()
    }
}

/// The program of a language no executor of the run can run: it passes a
/// baseline of nothing, records nothing, and calls each mutant it is given
/// unsupported for having no executor. The run layer gives it the mutants
/// of that language alone.
pub struct NoExecutor {
    language: String,
}

impl NoExecutor {
    pub fn new(language: &str) -> Self {
        NoExecutor {
            language: language.to_string(),
        }
    }
}

impl MutantExecutor for NoExecutor {
    fn run(&mut self, _: &MutantPlan, _: Budget) -> Result<Observed, ExecError> {
        Ok(Observed::bare(RawOutcome::Unsupported {
            why: Report::of(&Reason::NoExecutor {
                language: self.language.clone(),
            }),
        }))
    }
    fn baseline(&mut self, _: Patience) -> Result<Observed, ExecError> {
        Ok(Observed::bare(RawOutcome::Exited {
            code: 0,
            tier: Tier::P,
            wall: std::time::Duration::ZERO,
        }))
    }
    fn describe(&self) -> Option<String> {
        Some(format!("no executor for {}", self.language))
    }
}
