//! `cherenkov run <dir>`: run every mutant of a Go package (Delve) or a Cargo
//! package or workspace (GDB) on the run layer, printing each event as it
//! is recorded (`output.rs`).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use coded_diagnostic::{Diagnostic, Report};
use presentation::Format;

use cherenkov_exec_dap::delve::{DelveConfig, DelveExecutor};
use cherenkov_exec_dap::gdb::{GdbConfig, GdbExecutor};
use cherenkov_exec_dap::isa::Isa;
use cherenkov_exec_dap::libtest::list_tests;
use cherenkov_exec_dap::progress::Compiling;
use cherenkov_exec_dap::reason::Reason;
use cherenkov_exec_dap::routing::{NoExecutor, NotRun};
use cherenkov_exec_dap::routing::{OnlyJudged, reached_by_changed};
use cherenkov_exec_dap::toolchain::{
    CargoBuild, Package, TestProgram, build_go_test_binary, build_rust_test_programs_of,
    cargo_test_env, cargo_workspace, cargo_workspace_prefix, go_test_args, package_args,
    package_of, rust_code_files_with, rust_test_args, rustup_toolchain, workspace_packages,
};
use cherenkov_exec_dap::viability::{self, RustcRejects};
use cherenkov_jobserver::{Throttle, Throttled};
use cherenkov_mutation::diff::AddedLines;
use cherenkov_mutation::execution::{Budget, Observed, RawOutcome};
use cherenkov_mutation::id::MutantId;
use cherenkov_mutation::plan::MutantPlan;
use cherenkov_mutation::types::DefaultFacts;
use cherenkov_run_application::host::Readers;
use cherenkov_run_application::layer::{Settings, Workers};
use cherenkov_run_application::verdicts::VerdictFile;
use cherenkov_run_application::workers::SESSIONS_PER_WORKER;
use cherenkov_run_domain::OperatorSet as LanguageSet;
use cherenkov_run_ports::executor::{ExecError, MutantExecutor, Recording};
use cherenkov_run_wire::output::Viability;
use cherenkov_syntax::TreeSitterSyntax;

use crate::changed_tests::{ChangedTest, changed_tests, libtest_names};
use crate::checkout::{Snapshot, written_since};
use crate::languages::{LanguagePlan, plan_by_language};
use crate::parts::{Part, Standing, combined, viability_of};
use crate::phases::Phases;
use crate::selection::Selection;
use crate::test_scope::{Reached, Scope, TestPackages, records_changed_tests_only};
use crate::unrun;
use cherenkov_cli::error::CliError;
use cherenkov_cli::notice::{Notice, Say, tenths};
use cherenkov_cli::output::{self, Listed};

pub struct Tools {
    pub dlv: Option<PathBuf>,
    pub go: Option<PathBuf>,
    pub gdb: Option<PathBuf>,
    pub cargo: Option<PathBuf>,
    /// Test programs prepared at once.
    pub jobs: Option<usize>,
    /// Arguments for cargo when it builds and checks the tests.
    pub cargo_args: Vec<String>,
    /// A unified diff: only mutants touching a line it adds are run.
    pub in_diff: Option<PathBuf>,
    /// A file the mutants that could not be run are written to.
    pub deficiency_log: Option<PathBuf>,
    /// A file the finished run's verdicts are written to, one JSON line for
    /// each mutant, sorted by id.
    pub verdict_file: Option<PathBuf>,
    /// Whether rustc is asked which function-body replacements compile.
    pub viability: bool,
    /// Which mutants are planned (test code, files, names).
    pub selection: Selection,
    /// Where the run is kept so a killed run can be resumed: a file of the
    /// SQLite store. Default: `.cherenkov/store/runs.sqlite` under the project.
    pub store: Option<PathBuf>,
    /// Keep the run in memory: it is lost with the process and cannot be
    /// resumed. Wins over `store`.
    pub ephemeral: bool,
}

impl Tools {
    /// How cargo is called when it builds or checks: the arguments (`--cargo-arg`,
    /// then `cherenkov.toml` over `.cargo/mutants.toml`) and the environment
    /// `cherenkov.toml` names.
    fn cargo_build(&self) -> CargoBuild<'_> {
        CargoBuild {
            args: &self.cargo_args,
            env: &self.selection.cargo_env,
        }
    }
}

/// The plans whose spans touch a line the unified diff in `file` adds. The
/// diff's paths are from the repository's root; `root` is where the run
/// started, which `git` places below it.
pub fn in_diff(
    plans: Vec<MutantPlan>,
    file: &Path,
    root: &Path,
) -> Result<Vec<MutantPlan>, CliError> {
    let text = std::fs::read_to_string(file).map_err(|e| unreadable(file, &e))?;
    let added = AddedLines::parse(&text);
    let below = repository_prefix(root);
    Ok(plans
        .into_iter()
        .filter(|p| added.touches_below(&below, &p.file, p.site.start.line, p.site.end.line))
        .collect())
}

/// What `plan --in-diff` lists: the mutants on the diff's own lines, and how
/// many candidates of the changed tests' expansion it leaves out.
pub struct DiffPlans {
    pub plans: Vec<MutantPlan>,
    pub own: BTreeSet<String>,
    /// The mutants of every function in the packages whose tests the diff
    /// changes: which of those functions a changed test reaches is for a
    /// run's recording to say, which a plan cannot take.
    pub candidates: u64,
}

impl DiffPlans {
    fn of(narrowed: Vec<MutantPlan>, candidates: u64) -> DiffPlans {
        DiffPlans {
            own: narrowed.iter().map(|p| p.id.0.clone()).collect(),
            plans: narrowed,
            candidates,
        }
    }
}

/// What `plan --in-diff` lists: [`in_diff`]'s plans, and the count of the
/// candidates a run would record the changed tests against (every function
/// of the packages whose tests the diff changes). Only a diff that changes a
/// Rust test needs the workspace's packages, so only then is cargo asked.
pub fn planned_in_diff(
    plans: Vec<MutantPlan>,
    file: &Path,
    root: &Path,
    tests: &TestPackages,
) -> Result<DiffPlans, CliError> {
    let text = std::fs::read_to_string(file).map_err(|e| unreadable(file, &e))?;
    let changed = tests_changed_by(&text, root);
    let narrowed = in_diff(plans.clone(), file, root)?;
    if changed.is_empty() {
        return Ok(DiffPlans::of(narrowed, 0));
    }
    let cargo = find_tool(None, "cargo")?;
    let Ok(packages) = workspace_packages(&cargo, root) else {
        return Ok(DiffPlans::of(narrowed, 0));
    };
    let canonical = root.canonicalize().map_err(|e| unreadable(root, &e))?;
    let scope = Scope::of(tests, &narrowed, &packages, &canonical)
        .with_changed_tests(&changed, &plans, &packages, &canonical);
    let candidates = scope.plans_to_run(Vec::new(), &plans).len() as u64;
    Ok(DiffPlans::of(narrowed, candidates))
}

/// `root`'s path from its git repository's root (empty at the root, or
/// outside a repository).
fn repository_prefix(root: &Path) -> PathBuf {
    std::process::Command::new("git")
        .args(["rev-parse", "--show-prefix"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .unwrap_or_default()
}

/// What every run is given: where it is, what it plans with, and how it
/// prints.
struct Asked<'a> {
    root: &'a Path,
    tools: &'a Tools,
    /// What `run.started` names: each planned language's operator sets.
    languages: &'a [LanguageSet],
    tests: &'a [String],
    format: Format,
    say: &'a Say,
}

pub fn run(
    dir: &Path,
    tools: &Tools,
    operators: Option<&str>,
    tests: &[String],
    format: Format,
    say: &Say,
) -> Result<(), CliError> {
    let root = dir.canonicalize().map_err(|e| unreadable(dir, &e))?;
    let planned = planned_languages(&root, dir, tools, operators)?;
    let label = crate::default_label(
        &planned
            .iter()
            .map(|p| (p.language.clone(), crate::set_names(&p.sets)))
            .collect::<Vec<_>>(),
    );
    let languages: Vec<LanguageSet> = planned
        .iter()
        .flat_map(|p| crate::language_sets([p.language.as_str()], &p.sets))
        .collect();
    // Under JSON, run.started names the sets.
    say.say(&Notice::Operators { label });
    // A run killed with SIGKILL could not remove its scratch space.
    cherenkov_exec_dap::support_lib::sweep_stale_scratch();
    say_skipped_tests(say, &tools.selection.skip_tests);
    let asked = Asked {
        root: &root,
        tools,
        languages: &languages,
        tests,
        format,
        say,
    };
    // One run at a time keeps a store: a second is refused before any work.
    let _held = store_file(&asked)?
        .map(|path| crate::store::lock(&path))
        .transpose()?;
    let before = Snapshot::take(&root);
    let result = run_languages(&asked, planned);
    say_checkout_writes(say, &root, before.as_ref());
    result
}

/// The languages `root` has mutants of, as `plan` finds them. A directory
/// the selection leaves no mutant of in any language is the run of the
/// language its root file names (an empty run), or refused when it has none.
fn planned_languages(
    root: &Path,
    dir: &Path,
    tools: &Tools,
    operators: Option<&str>,
) -> Result<Vec<LanguagePlan>, CliError> {
    let syntax = TreeSitterSyntax::builtin()
        .map_err(|e| CliError::syntax(&e))?
        .with_skip_calls(tools.selection.skip_calls.clone());
    let profiles = crate::with_excludes(syntax.profiles(), &tools.selection.exclude_globs);
    let mut all = plan_by_language(root, &syntax, &profiles, operators, &tools.selection)?;
    if all.iter().any(LanguagePlan::found) {
        all.retain(LanguagePlan::found);
        return Ok(all);
    }
    let own = if root.join("go.mod").is_file() {
        "go"
    } else if root.join("Cargo.toml").is_file() {
        "rust"
    } else {
        return Err(CliError::NoProject {
            dir: dir.display().to_string(),
        });
    };
    all.retain(|p| p.language == own);
    Ok(all)
}

/// Run every language of `planned` on one run: each language's programs
/// judge its own mutants. A language with plans and nothing to run them
/// (no root file of its toolchain, or no toolchain) has its mutants decided
/// unsupported.
fn run_languages(asked: &Asked, planned: Vec<LanguagePlan>) -> Result<(), CliError> {
    let budget = jobserver_budget(asked.say);
    let mut runnable = Vec::new();
    let mut unrunnable = Vec::new();
    for language in planned {
        let plans = language.project.plans;
        match (language.language.as_str(), asked.root) {
            ("go", root) if root.join("go.mod").is_file() => {
                runnable.extend(go_part(asked, plans, &budget)?);
            }
            ("rust", root) if root.join("Cargo.toml").is_file() => {
                runnable.push(rust_part(asked, plans, &budget)?);
            }
            (other, _) => unrunnable.extend(no_executor_part(asked, other, plans)?),
        }
    }
    runnable.extend(unrunnable);
    let jobs = asked
        .tools
        .jobs
        .unwrap_or_else(|| default_jobs(asked.say, &runnable));
    let plans: Vec<MutantPlan> = runnable.iter().flat_map(|p| p.plans.clone()).collect();
    let own: Vec<MutantPlan> = runnable.iter().flat_map(|p| p.own.clone()).collect();
    let viability = viability_of(&runnable);
    on_run_layer(asked, &plans, &own, &viability, combined(&runnable, jobs))
}

/// The workers `--jobs` did not name: a run with Rust programs is sized by
/// the machine; any other (Go alone, or nothing to run) is one worker, as
/// a debugger session of its own for each is not free.
fn default_jobs(say: &Say, parts: &[Part]) -> usize {
    if parts.iter().all(|p| p.language != "rust") {
        return 1;
    }
    let programs: Vec<TestProgram> = parts.iter().flat_map(|p| p.programs.clone()).collect();
    machine_jobs(say, &programs)
}

/// Say which files the run created or changed in the checkout, when any.
/// Nothing is changed or removed; outside a git repository there is nothing
/// to compare and nothing is said.
fn say_checkout_writes(say: &Say, root: &Path, before: Option<&Snapshot>) {
    let (Some(before), Some(after)) = (before, Snapshot::take(root)) else {
        return;
    };
    let written = written_since(before, &after);
    if !written.is_empty() {
        say.say(&Notice::CheckoutWritten {
            files: written.join(", "),
        });
    }
}

/// Say which tests are left out of judging, when any are.
fn say_skipped_tests(say: &Say, skipped: &[String]) {
    if !skipped.is_empty() {
        say.say(&Notice::SkippedTests {
            tests: skipped.join(", "),
        });
    }
}

/// `plans`, narrowed to the diff when one was given.
fn narrowed(plans: Vec<MutantPlan>, asked: &Asked) -> Result<Vec<MutantPlan>, CliError> {
    match &asked.tools.in_diff {
        Some(file) => in_diff(plans, file, asked.root),
        None => Ok(plans),
    }
}

/// The unrun mutants, narrowed to the diff when one was given.
fn narrowed_unrun(
    unrun: Vec<(MutantPlan, Reason)>,
    asked: &Asked,
) -> Result<Vec<(MutantPlan, Reason)>, CliError> {
    let kept: BTreeSet<MutantId> = narrowed(unrun.iter().map(|(p, _)| p.clone()).collect(), asked)?
        .into_iter()
        .map(|p| p.id)
        .collect();
    Ok(unrun
        .into_iter()
        .filter(|(p, _)| kept.contains(&p.id))
        .collect())
}

fn unreadable(path: &Path, e: &dyn std::fmt::Display) -> CliError {
    CliError::Unreadable {
        path: path.display().to_string(),
        detail: e.to_string(),
    }
}

fn toolchain(e: ExecError) -> CliError {
    CliError::toolchain(&e)
}

/// The Go package's test program, judging `plans` (narrowed to the diff when
/// one was given). None when no mutant is left of it: nothing is built.
fn go_part(
    asked: &Asked,
    plans: Vec<MutantPlan>,
    budget: &Option<Arc<Throttle>>,
) -> Result<Option<Part>, CliError> {
    let (root, tools) = (asked.root, asked.tools);
    let plans = narrowed(plans, asked)?;
    if plans.is_empty() {
        return Ok(None);
    }
    let dlv = find_tool(tools.dlv.as_deref(), "dlv")?;
    let go = find_tool(tools.go.as_deref(), "go")?;
    // The toolchain writes the test binary into a scratch directory outside
    // the project; nothing in the working tree is written.
    let path = std::env::temp_dir().join(format!("cherenkov-run-{}", std::process::id()));
    let scratch = GoScratch::create(path.clone()).map_err(|e| unreadable(&path, &e))?;
    let binary = scratch.0.join("pkg.test");
    build_go_test_binary(&go, root, &binary).map_err(toolchain)?;
    let config = DelveConfig {
        dlv,
        test_binary: binary.clone(),
        test_args: go_test_args(asked.tests, &tools.selection.skip_tests),
    };
    let budget = budget.clone();
    // Each worker has a Delve session of its own: its server listens on a
    // port Delve picks.
    let make = move || {
        let executor = DelveExecutor::new(config.clone(), Isa::amd64());
        vec![throttled(executor, &budget)]
    };
    let program = TestProgram {
        binary,
        package_dir: root.to_path_buf(),
        env: Vec::new(),
    };
    Ok(Some(Part {
        language: "go".to_string(),
        own: plans.clone(),
        plans,
        programs: vec![program],
        count: 1,
        make: Box::new(make),
        viability: Standing::not_applicable(),
        _scratch: Some(Box::new(scratch)),
    }))
}

/// `executor`, holding a token of the jobserver the run works under while it
/// works, when there is one.
fn throttled<E: MutantExecutor + Send + 'static>(
    executor: E,
    budget: &Option<Arc<Throttle>>,
) -> Box<dyn MutantExecutor + Send> {
    match budget {
        Some(throttle) => Box::new(Throttled::new(executor, throttle.clone())),
        None => Box::new(executor),
    }
}

/// The program of a language nothing can run: it decides each of `plans`
/// (narrowed to the diff) unsupported for having no executor.
fn no_executor_part(
    asked: &Asked,
    language: &str,
    plans: Vec<MutantPlan>,
) -> Result<Option<Part>, CliError> {
    let plans = narrowed(plans, asked)?;
    if plans.is_empty() {
        return Ok(None);
    }
    let named = language.to_string();
    Ok(Some(Part {
        language: language.to_string(),
        own: plans.clone(),
        plans,
        programs: Vec::new(),
        count: 1,
        make: Box::new(move || vec![Box::new(NoExecutor::new(&named)) as Box<_>]),
        viability: Standing::not_applicable(),
        _scratch: None,
    }))
}

/// The Go run's scratch directory. Removed when the run ends, however it
/// ends (a panic included); a killed run's is swept by the next run
/// (`support_lib::sweep_stale_scratch`).
struct GoScratch(PathBuf);

impl GoScratch {
    fn create(path: PathBuf) -> std::io::Result<GoScratch> {
        std::fs::create_dir_all(&path)?;
        Ok(GoScratch(path))
    }
}

impl Drop for GoScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The Rust workspace's test programs, judging `plans`.
fn rust_part(
    asked: &Asked,
    plans: Vec<MutantPlan>,
    budget: &Option<Arc<Throttle>>,
) -> Result<Part, CliError> {
    let (root, tools) = (asked.root, asked.tools);
    let gdb = find_tool(tools.gdb.as_deref(), "gdb")?;
    let cargo = find_tool(tools.cargo.as_deref(), "cargo")?;
    // The code under test is what the test run's non-test crates compile (a
    // dev-dependency's features on): test modules, inline or in their own
    // files, and integration tests are never mutated.
    let code = rust_code_files_with(&cargo, root, &tools.cargo_build(), &mut |c| {
        say_compiling(asked.say, c)
    })
    .map_err(toolchain)?;
    let canonical = root.canonicalize().map_err(|e| unreadable(root, &e))?;
    let packages = workspace_packages(&cargo, root).map_err(toolchain)?;
    let split = unrun::split(
        plans,
        &code,
        &canonical,
        &packages,
        &tools.selection.test_packages,
    );
    let every = split.runnable;
    let unrun = narrowed_unrun(split.unrun, asked)?;
    let reasons = Arc::new(unrun::reasons(&unrun));
    // Changed application code: the mutants in the diff.
    let changed_code = narrowed(every.clone(), asked)?;
    // The unrun mutants' packages have their programs built too: a run
    // needs one, and its baseline is what the unrun mutants are decided
    // beside.
    let unrun_plans: Vec<MutantPlan> = unrun.into_iter().map(|(p, _)| p).collect();
    let scope = Scope::of(
        &tools.selection.test_packages,
        &[changed_code.clone(), unrun_plans.clone()].concat(),
        &packages,
        &canonical,
    );
    // Changed tests: the mutants of what they reach, judged by them.
    let changed_tests = diff_tests(asked)?;
    let (scope, programs) = expanded(
        asked,
        &cargo,
        (&packages, &canonical),
        scope,
        (&changed_tests, &every),
    )?;
    let own = [changed_code.clone(), unrun_plans.clone()].concat();
    let plans = scope.plans_to_run(changed_code, &every);
    let prefix = cargo_workspace_prefix(&cargo, root).map_err(toolchain)?;
    let facts = timed(asked.say, "source facts", || {
        default_facts(&cargo, root, &tools.cargo_build(), &mut |c| {
            say_compiling(asked.say, c)
        })
    })?;
    let (workspace_root, _) = cargo_workspace(&cargo, root).map_err(toolchain)?;
    let (rejected, viability) = timed(asked.say, "viability check", || {
        rustc_rejects(asked, &cargo, &workspace_root, &plans, &scope)
    });
    let routed: Vec<Routed> = programs
        .iter()
        .map(|program| routed(asked, &cargo, &packages, &scope, program))
        .collect();
    let budget = budget.clone();
    let each = programs.clone();
    // One executor per test program for each worker; every worker has its
    // own GDB sessions. A program judges the mutants routed to it.
    let make = move || -> Vec<Box<dyn MutantExecutor + Send>> {
        each.iter()
            .cloned()
            .zip(&routed)
            .map(|(program, routed)| {
                // In its package's directory, as `cargo test` runs it.
                // With cargo's environment too, as `cargo test` runs it.
                let toolchain = rustup_toolchain(&program.package_dir);
                let env = cargo_test_env(&program, &cargo, toolchain.as_deref());
                let support_toolchain = toolchain.clone();
                let config = GdbConfig {
                    gdb: gdb.clone(),
                    test_binary: program.binary,
                    test_args: routed.test_args.clone(),
                    cwd: Some(program.package_dir),
                    env,
                    source_root: Some(workspace_root.clone()),
                    libtest: routed.libtest,
                };
                let executor = GdbExecutor::new(config, Isa::amd64())
                    .with_source_prefix(prefix.clone())
                    .with_scope_check(
                        workspace_root.join(&prefix),
                        cherenkov_syntax::rust_scope::unresolved_names,
                    )
                    .with_default_facts(facts.clone())
                    .with_toolchain(support_toolchain);
                let judging = OnlyJudged::new(executor, routed.judged.clone())
                    .with_changed(routed.only_changed.clone(), routed.changed.clone());
                // Outside the routing: rustc's rejection is unviable in every
                // program, also in one that is not asked to judge the mutant.
                let checked = RustcRejects::new(judging, rejected.clone());
                let executor = NotRun::new(checked, reasons.clone());
                throttled(executor, &budget)
            })
            .collect()
    };
    let plans = [plans, unrun_plans].concat();
    let count = programs.len();
    Ok(Part {
        language: "rust".to_string(),
        plans,
        own,
        programs,
        count,
        make: Box::new(make),
        viability,
        _scratch: None,
    })
}

/// The scope of a run whose diff changes `tests`, and the test programs
/// it builds. The expansion's candidates (every mutant of the functions in
/// the changed tests' packages and the workspace packages they depend on)
/// are planned only for the functions a changed test reaches, which a
/// recording of the changed tests alone says: the program is built for the
/// candidates, the recording is taken, and the scope is made again over
/// what it saw. The same recording of the same tests is taken again on a
/// resume, so it plans what the run it carries on planned.
fn expanded(
    asked: &Asked,
    cargo: &Path,
    (packages, root): (&[Package], &Path),
    base: Scope,
    (tests, every): (&[ChangedTest], &[MutantPlan]),
) -> Result<(Scope, Vec<TestProgram>), CliError> {
    let wide = base
        .clone()
        .with_changed_tests(tests, every, packages, root);
    let mut programs = timed(asked.say, "build", || {
        build_programs(cargo, asked.root, asked.tools, &wide, &mut |c| {
            say_compiling(asked.say, c)
        })
    })?;
    programs.sort();
    if tests.is_empty() {
        return Ok((wide, programs));
    }
    let reached = timed(asked.say, "changed tests", || {
        reached_by_recording(asked, cargo, packages, &wide, &programs, every)
    })?;
    let scope = base.with_changed_tests_reaching(tests, every, packages, root, &reached);
    if let Some(built) = scope.build() {
        programs.retain(|p| built.iter().any(|b| b == package_of_program(packages, p)));
    }
    Ok((scope, programs))
}

/// The name of `program`'s package.
fn package_of_program<'a>(packages: &'a [Package], program: &TestProgram) -> &'a str {
    package_of(packages, &program.package_dir).unwrap_or_default()
}

/// The first, unmutated run of the changed tests is given this long.
const CHANGED_FIRST_RUN: std::time::Duration = std::time::Duration::from_secs(120);

/// For each package of `programs` with changed tests, the candidate mutants
/// (`wide`'s, of `every`) those tests reach, as one recording of the
/// changed tests alone saw them.
fn reached_by_recording(
    asked: &Asked,
    cargo: &Path,
    packages: &[Package],
    wide: &Scope,
    programs: &[TestProgram],
    every: &[MutantPlan],
) -> Result<Reached, CliError> {
    let gdb = find_tool(asked.tools.gdb.as_deref(), "gdb")?;
    let (workspace_root, _) = cargo_workspace(cargo, asked.root).map_err(toolchain)?;
    let prefix = cargo_workspace_prefix(cargo, asked.root).map_err(toolchain)?;
    let mut reached = Reached::new();
    for program in programs {
        let package = package_of_program(packages, program);
        let only = wide.only_changed(package);
        if only.is_empty() {
            continue;
        }
        let candidates: Vec<MutantPlan> = every
            .iter()
            .filter(|p| only.contains(&p.id))
            .cloned()
            .collect();
        let env = cargo_test_env(
            program,
            cargo,
            rustup_toolchain(&program.package_dir).as_deref(),
        );
        let listed =
            list_tests(&program.binary, Some(&program.package_dir), &env).unwrap_or_default();
        let changed = libtest_names(&listed, &wide.changed_in(package));
        let config = GdbConfig {
            gdb: gdb.clone(),
            test_binary: program.binary.clone(),
            test_args: rust_test_args(&changed, &asked.tools.selection.skip_tests),
            cwd: Some(program.package_dir.clone()),
            env,
            source_root: Some(workspace_root.clone()),
            libtest: !listed.is_empty(),
        };
        let executor = GdbExecutor::new(config, Isa::amd64())
            .with_source_prefix(prefix.clone())
            .with_toolchain(rustup_toolchain(&program.package_dir));
        let found = recorded_reach(executor, &candidates, &changed);
        reached.insert(package.to_string(), found);
    }
    Ok(reached)
}

/// The `candidates` that the `changed` tests reach, by recording `program`
/// running them. A program that cannot be recorded (its tests do not pass
/// alone, or it names no tests, or the recording fails) says nothing, and
/// every candidate stays: the run judges the program and reports what is
/// wrong with it.
fn recorded_reach(
    mut program: impl MutantExecutor,
    candidates: &[MutantPlan],
    changed: &[String],
) -> BTreeSet<MutantId> {
    let all = || candidates.iter().map(|p| p.id.clone()).collect();
    if changed.is_empty() {
        return all();
    }
    let first = Budget::from_baseline(CHANGED_FIRST_RUN);
    let Ok(Observed {
        outcome: RawOutcome::Exited { code: 0, wall, .. },
        ..
    }) = program.baseline(first)
    else {
        return all();
    };
    let found = program.recording(candidates, Budget::from_baseline(wall));
    program.close_session();
    match found {
        Ok(Recording {
            driven: Some(driven),
            ..
        }) => reached_by_changed(candidates, &driven, changed),
        _ => all(),
    }
}

/// What one test program is given: the mutants it judges, those among them
/// that only the changed tests judge, those tests by libtest name, and the
/// arguments it runs with.
#[derive(Clone)]
struct Routed {
    judged: Arc<BTreeSet<MutantId>>,
    only_changed: Arc<BTreeSet<MutantId>>,
    changed: Vec<String>,
    test_args: Vec<String>,
    /// The program lists tests (libtest's): decided here, once, from the
    /// listing the routing takes.
    libtest: bool,
}

/// `program`'s routing. When nothing but changed tests judge here, the
/// program is baselined and recorded with those tests alone.
fn routed(
    asked: &Asked,
    cargo: &Path,
    packages: &[Package],
    scope: &Scope,
    program: &TestProgram,
) -> Routed {
    let package = package_of(packages, &program.package_dir).unwrap_or_default();
    let (judged, only_changed) = (scope.judged_by(package), scope.only_changed(package));
    // As the run starts it: its package's directory, cargo's environment.
    let env = cargo_test_env(
        program,
        cargo,
        rustup_toolchain(&program.package_dir).as_deref(),
    );
    let listed = list_tests(&program.binary, Some(&program.package_dir), &env).unwrap_or_default();
    let libtest = !listed.is_empty();
    let changed = libtest_names(&listed, &scope.changed_in(package));
    let skips = &asked.tools.selection.skip_tests;
    let test_args = if records_changed_tests_only(&judged, &only_changed, &changed, asked.tests) {
        rust_test_args(&changed, skips)
    } else {
        rust_test_args(asked.tests, skips)
    };
    Routed {
        judged,
        only_changed,
        changed,
        test_args,
        libtest,
    }
}

/// The tests the `--in-diff` diff changes (none without one).
fn diff_tests(asked: &Asked) -> Result<Vec<ChangedTest>, CliError> {
    let Some(file) = &asked.tools.in_diff else {
        return Ok(Vec::new());
    };
    let text = std::fs::read_to_string(file).map_err(|e| unreadable(file, &e))?;
    Ok(tests_changed_by(&text, asked.root))
}

/// The tests the unified diff `text` changes in the project at `root`.
fn tests_changed_by(text: &str, root: &Path) -> Vec<ChangedTest> {
    let below = repository_prefix(root);
    let read = |relative: &Path| std::fs::read_to_string(root.join(relative)).ok();
    changed_tests(&AddedLines::parse(text), &below, &read)
}

/// The test programs of the packages that judge the planned mutants: the
/// whole workspace's under `test_workspace`, or when a mutant is in no
/// package.
fn build_programs(
    cargo: &Path,
    root: &Path,
    tools: &Tools,
    scope: &Scope,
    compiling: &mut dyn FnMut(Compiling),
) -> Result<Vec<TestProgram>, CliError> {
    // cargo builds into the project's own target directory, as for any test run.
    match scope.build() {
        None => build_rust_test_programs_of(cargo, root, &tools.cargo_build(), &[], compiling),
        Some(packages) if packages.is_empty() => Ok(Vec::new()),
        Some(packages) => {
            build_rust_test_programs_of(cargo, root, &tools.cargo_build(), &packages, compiling)
        }
    }
    .map_err(toolchain)
}

/// `work`, and what it took on stderr.
fn timed<T>(say: &Say, phase: &str, work: impl FnOnce() -> T) -> T {
    say.say(&Notice::PhaseStarted {
        phase: phase.to_string(),
    });
    let started = std::time::Instant::now();
    let done = work();
    say.say(&Notice::Phase {
        phase: phase.to_string(),
        tenths: tenths(started.elapsed()),
    });
    done
}

/// The mutants rustc rejects, by id, with its error: asked once at the start
/// of the run for every function-body replacement, in a few compiles of a
/// scratch copy of the workspace. None when the check is off or the project
/// cannot be checked; the diagnostic says which, and so does the standing
/// returned beside the rejections, which `run.finished` carries.
fn rustc_rejects(
    asked: &Asked,
    cargo: &Path,
    workspace: &Path,
    plans: &[MutantPlan],
    scope: &Scope,
) -> (Arc<HashMap<MutantId, String>>, Standing) {
    let tools = asked.tools;
    if !tools.viability {
        asked.say.say(&Notice::ViabilityOff);
        return (Arc::default(), Standing::of(Viability::Disabled));
    }
    let candidates = viability::candidates(asked.root, plans);
    if candidates.is_empty() {
        return (Arc::default(), Standing::not_applicable());
    }
    // Only the packages the mutants are in are compiled.
    let args = [tools.cargo_args.clone(), package_args(&scope.mutated())].concat();
    let build = CargoBuild {
        args: &args,
        env: &tools.selection.cargo_env,
    };
    let mut progress = |at| say_progress(asked.say, at);
    let mut compiling = |c| say_compiling(asked.say, c);
    match viability::check(
        cargo,
        workspace,
        asked.root,
        &build,
        &candidates,
        &mut progress,
        &mut compiling,
    ) {
        Ok(found) => {
            asked.say.say(&viability_summary(candidates.len(), &found));
            (Arc::new(found.rejected), Standing::of(Viability::Ran))
        }
        Err(e) => {
            asked.say.say(&Notice::ViabilitySkipped {
                cause: Report::of(&e),
            });
            (Arc::default(), skipped(&e))
        }
    }
}

/// The standing of a check that `cause` stopped: skipped, and the code of
/// the cause, the one `cherenkov-cli-notice-viability-skipped` carries as
/// its own `cause`.
fn skipped(cause: &ExecError) -> Standing {
    Standing {
        viability: Viability::Skipped,
        reason: Some(Report::of(cause).code().to_string()),
    }
}

/// The notice that the viability check is about to run another `cargo check`.
fn say_progress(say: &Say, at: viability::Progress) {
    say.say(&Notice::ViabilityProgress {
        compile: at.compile as u64,
        batch: at.batch as u64,
        batches: at.batches as u64,
    });
}

/// The notice that cargo has finished compiling another crate.
fn say_compiling(say: &Say, at: Compiling) {
    say.say(&Notice::Compiling {
        done: at.done as u64,
        last: at.last,
    });
}

/// The notice of a finished viability check.
fn viability_summary(checked: usize, found: &viability::Checked) -> Notice {
    Notice::Viability {
        rejected: found.rejected.len() as u64,
        checked: checked as u64,
        compiles: found.compiles as u64,
        tenths: tenths(found.took),
    }
}

/// Run `plans` on the run layer with `workers`, printing its events as
/// they are recorded.
fn on_run_layer(
    asked: &Asked,
    plans: &[MutantPlan],
    own: &[MutantPlan],
    viability: &Standing,
    workers: Workers,
) -> Result<(), CliError> {
    let settings = Settings {
        root: asked.root.display().to_string(),
        operators: asked.languages.to_vec(),
        jobs: workers.jobs,
    };
    let log = match &asked.tools.deficiency_log {
        Some(path) => {
            let file = std::fs::File::create(path).map_err(|e| unreadable(path, &e))?;
            Some(Box::new(file) as Box<dyn std::io::Write + Send>)
        }
        None => None,
    };
    let readers = run_readers(asked, log, own, viability);
    let sampling = cherenkov_wiring::Sampling::production();
    let started = match store_file(asked)? {
        Some(path) => cherenkov_wiring::start_in_file(
            &path,
            plans,
            &settings,
            Some(workers),
            readers,
            sampling,
        ),
        None => cherenkov_wiring::start(
            cherenkov_run_store::memory(),
            plans,
            &settings,
            Some(workers),
            readers,
            sampling,
        ),
    }
    .map_err(|e| CliError::run(&e))?;
    // Under JSON the stream says so: the run it prints begins again with
    // `run.started`, under the id of the run that was carried on.
    if started.resumed {
        asked.say.say(&Notice::CarriedOn {
            run: started.run.to_string(),
        });
    }
    Ok(())
}

/// The readers of a run: its output through the sinks the options ask for,
/// and the verdict file if there is one.
fn run_readers(
    asked: &Asked,
    log: Option<Box<dyn std::io::Write + Send>>,
    own: &[MutantPlan],
    viability: &Standing,
) -> Readers {
    let in_diff = asked.tools.in_diff.is_some();
    let own: BTreeSet<String> = own.iter().map(|p| p.id.0.clone()).collect();
    let mut sink = output::sink(asked.format, Listed::Decided, log);
    if in_diff {
        sink = Box::new(output::InDiff::new(sink, asked.say.clone(), own.clone()));
    }
    // Why each mutant is in the run, and how the viability check went: the
    // program's to say, as it knows the diff and the check.
    let sink = Box::new(output::Origins::new(sink, in_diff.then(|| own.clone())));
    let sink = Box::new(output::ViabilityCheck::new(
        sink,
        viability.viability,
        viability.reason.clone(),
    ));
    let skipped = asked.tools.selection.skip_tests.clone();
    let sink = Box::new(output::SkippedTests::new(sink, skipped));
    let sink = Box::new(Phases::new(sink, asked.say.clone()));
    Readers::new(
        output::printing(sink, asked.say.catalog()),
        asked.tools.verdict_file.clone().map(|path| {
            let file = output::JsonVerdictFile::new(path);
            let file = if in_diff {
                file.without_expansions_not_called(own.clone())
            } else {
                file
            };
            Arc::new(file) as Arc<dyn VerdictFile>
        }),
    )
}

/// The file the run is kept in, none for a run kept in memory. Its
/// directory is made.
fn store_file(asked: &Asked) -> Result<Option<PathBuf>, CliError> {
    if asked.tools.ephemeral {
        return Ok(None);
    }
    let Some(path) = &asked.tools.store else {
        return cherenkov_run_store::in_project(asked.root)
            .map(Some)
            .map_err(|e| unreadable(&asked.root.join(".cherenkov"), &e));
    };
    if let Some(directory) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(directory).map_err(|e| unreadable(directory, &e))?;
    }
    cherenkov_run_store::ignore_store(path)
        .map_err(|e| unreadable(path.parent().unwrap_or(Path::new(".")), &e))?;
    Ok(Some(path.clone()))
}

/// What the workspace's own source says about its types' defaults: every
/// non-test source file of every member, and the members' crate names.
fn default_facts(
    cargo: &Path,
    root: &Path,
    build: &CargoBuild<'_>,
    compiling: &mut dyn FnMut(Compiling),
) -> Result<DefaultFacts, CliError> {
    let (workspace, crates) = cargo_workspace(cargo, root).map_err(toolchain)?;
    let mut facts = DefaultFacts::default();
    for name in &crates {
        facts.project_crate(name);
    }
    for file in rust_code_files_with(cargo, &workspace, build, compiling).map_err(toolchain)? {
        if let Ok(src) = std::fs::read_to_string(&file) {
            facts.merge(cherenkov_syntax::rust_types::default_facts(&src));
        }
    }
    Ok(facts)
}

/// What joining the make jobserver the environment names came to.
static JOBSERVER: OnceLock<Result<Option<Arc<Throttle>>, String>> = OnceLock::new();

/// Why the machine's shared jobserver could not be had, when it could not.
static SHARED_FAILED: OnceLock<String> = OnceLock::new();

/// The tokens of the machine's shared jobserver for a run: its cores.
fn shared_size() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// Join the make jobserver the environment names (`CARGO_MAKEFLAGS`,
/// `MAKEFLAGS`), if it names one; it may be the machine's shared one, which
/// `join_shared_jobserver` re-executed the process into. Called first in
/// `main`: the descriptors it names are taken over before the process opens
/// any of its own.
pub fn join_jobserver() {
    let joined = cherenkov_jobserver::from_env(shared_size())
        .map(|found| found.map(Arc::new))
        .map_err(|e| e.to_string());
    let _ = JOBSERVER.set(joined);
}

/// With no jobserver in the environment, replace the process with itself
/// joined to the machine's shared one (every run on the machine then shares
/// one budget, sized to its cores): returns only if that failed, which the
/// run says and goes on without a shared budget. Called as the run starts,
/// before anything is printed or opened.
pub fn join_shared_jobserver() {
    if !matches!(JOBSERVER.get(), Some(Ok(None))) {
        return;
    }
    if let Some(cause) = cherenkov_jobserver::reexec_shared() {
        let _ = SHARED_FAILED.set(cause);
    }
}

/// The jobserver joined, when there is one: the workers each run on a token
/// of it. Says when it applies, and when it names one that could not be
/// joined; with none, the workers are `--jobs` or the machine's.
fn jobserver_budget(say: &Say) -> Option<Arc<Throttle>> {
    match (JOBSERVER.get(), SHARED_FAILED.get()) {
        (Some(Ok(Some(throttle))), _) => {
            say.say(&match throttle.shared_at() {
                Some(path) => Notice::SharedJobserver {
                    path: path.display().to_string(),
                    size: shared_size() as u64,
                },
                None => Notice::Jobserver,
            });
            Some(throttle.clone())
        }
        (Some(Err(cause)), _) => {
            say.say(&Notice::JobserverUnusable {
                cause: cause.clone(),
            });
            None
        }
        (_, Some(cause)) => {
            say.say(&Notice::SharedJobserverUnusable {
                cause: cause.clone(),
            });
            None
        }
        _ => None,
    }
}

/// Workers for a machine with `cpus` and `available` bytes of memory, each
/// needing `per_worker` bytes: as many as both allow, and at least one.
fn auto_jobs(cpus: usize, available: u64, per_worker: u64) -> usize {
    let by_memory = available / per_worker.max(1);
    cpus.min(usize::try_from(by_memory).unwrap_or(usize::MAX))
        .max(1)
}

/// Workers for this machine: its cores, and its available memory over what
/// a worker's sessions need (four times the largest test binary each). Says
/// what it chose and why.
fn machine_jobs(say: &Say, programs: &[cherenkov_exec_dap::toolchain::TestProgram]) -> usize {
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let largest = programs
        .iter()
        .filter_map(|p| std::fs::metadata(&p.binary).ok())
        .map(|m| m.len())
        .max()
        .unwrap_or(0);
    let per_worker = SESSIONS_PER_WORKER as u64 * 4 * largest;
    let available = sysinfo::System::new().ok().map(|mut system| {
        system.refresh_memory();
        system.available_memory()
    });
    let Some(available) = available else {
        say.say(&Notice::Workers { cpus: cpus as u64 });
        return cpus;
    };
    let jobs = auto_jobs(cpus, available, per_worker);
    const MIB: u64 = 1 << 20;
    say.say(&Notice::WorkersSized {
        jobs: jobs as u64,
        cpus: cpus as u64,
        available_mib: available / MIB,
        per_worker_mib: per_worker / MIB,
    });
    jobs
}

/// An explicit path, else `name` on PATH, else `$HOME/go/bin/name`.
fn find_tool(explicit: Option<&Path>, name: &str) -> Result<PathBuf, CliError> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    let on_path = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(name))
            .find(|c| c.is_file())
    });
    let in_gobin = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("go/bin").join(name))
        .filter(|c| c.is_file());
    on_path.or(in_gobin).ok_or_else(|| CliError::ToolMissing {
        tool: name.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_scope::TestPackages;
    use crate::test_scope::tests::plan_in;

    #[test]
    fn test_a_viability_check_that_could_not_run_stands_skipped_with_the_code_of_its_cause() {
        use cherenkov_exec_dap::error::Toolchain;
        let cause = ExecError::of(&Toolchain::BaselineUnchecked {
            detail: "error: x".into(),
        });
        assert_eq!(
            skipped(&cause),
            Standing {
                viability: Viability::Skipped,
                reason: Some("cherenkov-exec-dap-toolchain-baseline-unchecked".to_string()),
            }
        );
    }

    #[test]
    fn test_the_viability_diagnostic_says_what_was_rejected_and_what_it_cost() {
        let found = viability::Checked {
            rejected: HashMap::from([(MutantId("a".into()), "e".into())]),
            compiles: 3,
            took: std::time::Duration::from_millis(12_340),
        };
        assert_eq!(
            viability_summary(40, &found),
            Notice::Viability {
                rejected: 1,
                checked: 40,
                compiles: 3,
                tenths: 123,
            }
        );
    }

    #[derive(Clone, Default)]
    struct Heard(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Heard {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Heard {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    fn say_into(heard: &Heard) -> Say {
        let catalog = presentation::Catalog::en_us(&[cherenkov_cli::error::EN_US]).unwrap();
        Say::to(Format::Text, Arc::new(catalog), heard.clone())
    }

    #[test]
    fn test_a_phase_says_it_started_before_its_work_runs_and_its_time_after() {
        let heard = Heard::default();
        let say = say_into(&heard);
        let during = timed(&say, "build", || heard.text());
        assert_eq!(during, "cherenkov: phase build started\n");
        let after = heard.text();
        assert!(
            after.ends_with("cherenkov: phase build: 0.0 s\n"),
            "{after}"
        );
    }

    #[test]
    fn test_a_viability_progress_is_said_as_its_notice() {
        let heard = Heard::default();
        say_progress(
            &say_into(&heard),
            viability::Progress {
                compile: 4,
                batch: 2,
                batches: 5,
            },
        );
        assert_eq!(
            heard.text(),
            "cherenkov: viability check: cargo check run 4 (batch 2 of 5)\n"
        );
    }

    #[test]
    fn test_auto_jobs_is_bound_by_memory_and_by_cores_and_is_at_least_one() {
        const GIB: u64 = 1 << 30;
        assert_eq!(auto_jobs(20, 22 * GIB, 2 * GIB), 11, "memory-bound");
        assert_eq!(auto_jobs(4, 100 * GIB, GIB), 4, "core-bound");
        assert_eq!(auto_jobs(20, GIB, 8 * GIB), 1, "never none");
    }

    /// A stand-in for cargo: logs its arguments, answers `test` with one
    /// test program.
    fn fake_cargo(tag: &str) -> (test_dir::TestDir, PathBuf, PathBuf) {
        let dir = test_dir::TestDir::new(&format!("cherenkov-run-fake-{tag}"));
        let log = dir.join("log");
        let test = r#"{"reason":"compiler-artifact","manifest_path":"/w/a/Cargo.toml","profile":{"test":true},"executable":"/t/a-1"}"#;
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\necho '{test}'\n",
            log.display()
        );
        let cargo = dir.join("cargo");
        crate::fake_tool::install(&cargo, &script);
        (dir, cargo, log)
    }

    /// A process that holds `path` open for writing until it is killed, as a
    /// sibling test thread's forked child does between `fork` and `exec`.
    fn holder_of(path: &Path) -> std::process::Child {
        let file = std::fs::File::create(path).unwrap();
        std::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::from(file))
            .spawn()
            .unwrap()
    }

    #[test]
    fn test_a_fake_cargo_is_installed_only_once_a_holder_of_its_write_descriptor_lets_go() {
        let dir = test_dir::TestDir::new("cherenkov-run-fake-race");
        let cargo = dir.join("cargo");
        let mut holder = holder_of(&cargo);
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            holder.kill().unwrap();
            holder.wait().unwrap();
        });

        crate::fake_tool::install(&cargo, "#!/bin/sh\necho ok\n");
        let ran = std::process::Command::new(&cargo).output();
        release.join().unwrap();

        assert_eq!(String::from_utf8_lossy(&ran.unwrap().stdout), "ok\n");
    }

    fn tools() -> Tools {
        Tools {
            dlv: None,
            go: None,
            gdb: None,
            cargo: None,
            jobs: None,
            cargo_args: vec!["--locked".to_string()],
            in_diff: None,
            deficiency_log: None,
            verdict_file: None,
            viability: true,
            selection: Selection::default(),
            store: None,
            ephemeral: true,
        }
    }

    fn package(name: &str) -> cherenkov_exec_dap::toolchain::Package {
        cherenkov_exec_dap::toolchain::Package {
            name: name.to_string(),
            dir: PathBuf::from(format!("/w/{name}")),
            deps: Vec::new(),
            compile_time: Vec::new(),
        }
    }

    #[test]
    fn test_a_program_runs_with_the_skipped_tests_left_out() {
        let mut tools = tools();
        tools.selection.skip_tests = vec!["bus::slow".to_string()];
        let heard = Heard::default();
        let say = say_into(&heard);
        let asked = Asked {
            root: Path::new("/w"),
            tools: &tools,
            languages: &[],
            tests: &[],
            format: Format::Text,
            say: &say,
        };
        let program = TestProgram {
            binary: PathBuf::from("/t/missing"),
            package_dir: PathBuf::from("/w/a"),
            env: Vec::new(),
        };
        let scope = Scope::of(
            &TestPackages::Mutated,
            &[],
            &[package("a")],
            Path::new("/w"),
        );
        let routed = routed(
            &asked,
            Path::new("cargo"),
            &[package("a")],
            &scope,
            &program,
        );
        assert_eq!(routed.test_args, ["--skip", "bus::slow", "--exact"]);
    }

    /// The routing of a test program whose binary is a script saying `listing`
    /// to `--list`.
    fn routed_for_listing(tag: &str, listing: &str) -> Routed {
        let dir = test_dir::TestDir::new(&format!("cherenkov-run-routed-{tag}"));
        let binary = dir.join("tests");
        crate::fake_tool::install(&binary, &format!("#!/bin/sh\nprintf '{listing}'\n"));
        let tools = tools();
        let heard = Heard::default();
        let say = say_into(&heard);
        let asked = Asked {
            root: Path::new("/w"),
            tools: &tools,
            languages: &[],
            tests: &[],
            format: Format::Text,
            say: &say,
        };
        let program = TestProgram {
            binary,
            package_dir: dir.to_path_buf(),
            env: Vec::new(),
        };
        let scope = Scope::of(
            &TestPackages::Mutated,
            &[],
            &[package("a")],
            Path::new("/w"),
        );
        routed(
            &asked,
            Path::new("cargo"),
            &[package("a")],
            &scope,
            &program,
        )
    }

    #[test]
    fn test_a_program_that_lists_its_tests_is_routed_as_libtest() {
        assert!(routed_for_listing("lists", "bus::one: test\\n").libtest);
    }

    #[test]
    fn test_a_program_that_lists_no_tests_is_not_routed_as_libtest() {
        assert!(!routed_for_listing("silent", "").libtest);
    }

    #[test]
    fn test_the_go_scratch_directory_of_a_run_that_panics_is_removed() {
        let base = test_dir::TestDir::new("cherenkov-go-scratch");
        let path = base.join("cherenkov-run-1");
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _scratch = GoScratch::create(path.clone()).unwrap();
            assert!(path.exists());
            panic!("the run fails");
        }));
        assert!(ended.is_err());
        assert!(!path.exists(), "the scratch outlived its run");
    }

    #[test]
    fn test_the_build_is_of_the_packages_that_judge_and_of_nothing_when_none_does() {
        let (_dir, cargo, log) = fake_cargo("build");
        let packages = [package("a"), package("b")];
        let plans = [plan_in("m1", "a/src/lib.rs")];
        let root = Path::new("/w");
        let scope = Scope::of(&TestPackages::Mutated, &plans, &packages, root);
        let built = build_programs(&cargo, Path::new("/"), &tools(), &scope, &mut |_| {}).unwrap();
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].binary, PathBuf::from("/t/a-1"));
        let nothing = Scope::of(&TestPackages::Mutated, &[], &packages, root);
        assert!(
            build_programs(&cargo, Path::new("/"), &tools(), &nothing, &mut |_| {})
                .unwrap()
                .is_empty()
        );
        let everything = Scope::of(&TestPackages::Workspace, &plans, &packages, root);
        assert_eq!(
            build_programs(&cargo, Path::new("/"), &tools(), &everything, &mut |_| {})
                .unwrap()
                .len(),
            1
        );
        let logged = std::fs::read_to_string(&log).unwrap();
        // Two builds, the package's and the whole, each with the metadata
        // its programs' `CARGO_PKG_*` come from.
        assert_eq!(
            logged.lines().collect::<Vec<_>>(),
            [
                "test --no-run --message-format=json --locked --package a",
                "metadata --format-version 1 --no-deps",
                "test --no-run --message-format=json --locked",
                "metadata --format-version 1 --no-deps",
            ]
        );
    }

    #[test]
    fn test_the_tests_a_diff_changes_are_found_in_the_project_s_files() {
        let root = test_dir::TestDir::new("cherenkov-diff");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/lib.rs"),
            "pub fn f() {}\n\n#[test]\nfn test_f() {\n    f();\n}\n",
        )
        .unwrap();
        let diff = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -5,1 +5,1 @@\n-    g();\n+    f();\n";
        let found = tests_changed_by(diff, &root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "test_f");
        assert_eq!(found[0].file, Path::new("src/lib.rs"));
    }
}
