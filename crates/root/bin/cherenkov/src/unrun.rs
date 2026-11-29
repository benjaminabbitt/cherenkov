//! The planned mutants no test program can observe, which are decided
//! unsupported without being run (`routing::NotRun`): those in a file the
//! tests' build does not compile (a cfg or a cargo feature is off, `not-in-build`),
//! and those of code that runs inside rustc (`compile-time-code`): a build
//! script always, and a proc-macro crate unless its own tests are among the
//! tests that judge, since a program of another package never runs that code
//! (it expands into the other crates at their compile time).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cherenkov_exec_dap::reason::Reason;
use cherenkov_exec_dap::toolchain::{Package, package_of};
use cherenkov_mutation::id::MutantId;
use cherenkov_mutation::plan::MutantPlan;

use crate::test_scope::TestPackages;

/// The plans of a run, by whether a test program can observe them.
pub struct Split {
    pub runnable: Vec<MutantPlan>,
    pub unrun: Vec<(MutantPlan, Reason)>,
}

/// Why each of `unrun` is, by its id.
pub fn reasons(unrun: &[(MutantPlan, Reason)]) -> BTreeMap<MutantId, Reason> {
    unrun
        .iter()
        .map(|(p, r)| (p.id.clone(), r.clone()))
        .collect()
}

/// `plans` split into those a test program can observe and those it cannot.
/// `code` is the sorted files the build compiles; the plans' files are
/// relative to `root`, which is canonical.
pub fn split(
    plans: Vec<MutantPlan>,
    code: &[PathBuf],
    root: &Path,
    packages: &[Package],
    tests: &TestPackages,
) -> Split {
    let mut split = Split {
        runnable: Vec::new(),
        unrun: Vec::new(),
    };
    for plan in plans {
        let file = root.join(&plan.file);
        match reason_for(&file, code, packages, tests) {
            Some(reason) => split.unrun.push((plan, reason)),
            None => split.runnable.push(plan),
        }
    }
    split
}

/// Why no test program observes the mutants of `file`, if none does.
fn reason_for(
    file: &Path,
    code: &[PathBuf],
    packages: &[Package],
    tests: &TestPackages,
) -> Option<Reason> {
    if runs_in_rustc(file, packages, tests) {
        return Some(Reason::CompileTimeCode);
    }
    code.binary_search(&file.to_path_buf())
        .is_err()
        .then_some(Reason::NotInBuild)
}

/// Whether `file` is code that runs inside rustc and no test of the run
/// observes: a build script, or a proc-macro crate's source when the crate's
/// own tests do not judge.
fn runs_in_rustc(file: &Path, packages: &[Package], tests: &TestPackages) -> bool {
    let Some(name) = package_of(packages, file) else {
        return false;
    };
    let Some(package) = packages.iter().find(|p| p.name == name) else {
        return false;
    };
    package.compile_time.iter().any(|path| {
        let build_script = file == path;
        build_script || (file.starts_with(path) && !tests.includes(name))
    })
}

#[cfg(test)]
#[path = "unrun.test.rs"]
mod tests;
