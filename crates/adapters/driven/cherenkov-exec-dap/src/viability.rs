//! Whether a mutant's source compiles, decided by rustc and never by a table
//! of types: the replacement is applied to a scratch copy of the workspace
//! and `cargo check` says. Many mutants share one compile: those that do not
//! overlap are applied together, rustc's errors are attributed to the mutant
//! whose text they lie in, the blamed are set aside and the rest checked
//! again, and an error that is nobody's bisects the batch down to its cause.
//! Only a compile that fails is believed once the unmutated crate is known
//! to pass. cargo-mutants' `--check` decides the same way (a mutant whose
//! `cargo check` fails is unviable); this is written from its documented
//! behaviour, not from its code.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::error::Toolchain;
pub use crate::manifest_paths::absolutise_paths;
use crate::progress::{Compiling, NOTICE_INTERVAL, output_streaming};
use crate::reason::Reason;
use crate::toolchain::CargoBuild;
use cherenkov_mutation::execution::{Budget, Observed, Patience, RawOutcome};
use cherenkov_mutation::id::MutantId;
use cherenkov_mutation::plan::MutantPlan;
use cherenkov_run_ports::executor::{Driven, ExecError, MutantExecutor, Recording};
use coded_diagnostic::Report;
use serde_json::Value;

/// A mutant to check: its text replaces `start..end` of `file` (relative to
/// the project's root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: MutantId,
    pub file: PathBuf,
    pub start: usize,
    pub end: usize,
    pub with: String,
}

/// The plans to check: those that replace a function's body and whose
/// original text is still where the plan found it in the file under `root`.
pub fn candidates(root: &Path, plans: &[MutantPlan]) -> Vec<Candidate> {
    let mut sources: HashMap<&Path, Option<String>> = HashMap::new();
    let mut found = Vec::new();
    for plan in plans.iter().filter(|p| p.operator == "fn-value") {
        let Some(with) = &plan.mutated else { continue };
        let source = sources
            .entry(plan.file.as_path())
            .or_insert_with(|| std::fs::read_to_string(root.join(&plan.file)).ok());
        let (start, end) = (plan.site.start.byte, plan.site.end.byte);
        if source.as_deref().and_then(|s| s.get(start..end)) == Some(plan.original.as_str()) {
            found.push(Candidate {
                id: plan.id.clone(),
                file: plan.file.clone(),
                start,
                end,
                with: with.clone(),
            });
        }
    }
    found
}

/// `source` with each edit `(start, end, text)` applied, the edits sorted
/// and not overlapping; and where each edit's text lies in the result.
pub fn apply_edits(source: &str, edits: &[(usize, usize, &str)]) -> (String, Vec<Range<usize>>) {
    let mut text = String::with_capacity(source.len());
    let mut at = Vec::with_capacity(edits.len());
    let mut done = 0;
    for &(start, end, with) in edits {
        text.push_str(&source[done..start]);
        at.push(text.len()..text.len() + with.len());
        text.push_str(with);
        done = end;
    }
    text.push_str(&source[done..]);
    (text, at)
}

/// The candidates (by index) in as few batches as hold them with none
/// overlapping another in its batch.
pub fn batches(candidates: &[Candidate]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by_key(|&i| (&candidates[i].file, candidates[i].start));
    // Each batch: the members and, per file, where the last one ends.
    let mut all: Vec<(Vec<usize>, HashMap<&Path, usize>)> = Vec::new();
    for i in order {
        let c = &candidates[i];
        let free = |ends: &HashMap<&Path, usize>| {
            ends.get(c.file.as_path()).is_none_or(|&end| end <= c.start)
        };
        let at = all.iter().position(|(_, ends)| free(ends));
        let (members, ends) = match at {
            Some(at) => &mut all[at],
            None => {
                all.push((Vec::new(), HashMap::new()));
                all.last_mut().expect("just pushed")
            }
        };
        members.push(i);
        ends.insert(c.file.as_path(), c.end);
    }
    all.into_iter()
        .map(|(mut members, _)| {
            members.sort_unstable();
            members
        })
        .collect()
}

/// One error of rustc: its words and where it points (the primary span and
/// the call sites of the macros that made it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag {
    pub message: String,
    pub spans: Vec<(PathBuf, Range<usize>)>,
}

/// The errors in `cargo check --message-format=json`'s output.
pub fn diagnostics(stdout: &str) -> Vec<Diag> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|m| m["reason"] == "compiler-message" && m["message"]["level"] == "error")
        .filter_map(|m| diag_of(&m["message"]))
        .collect()
}

fn diag_of(message: &Value) -> Option<Diag> {
    let primary = message["spans"]
        .as_array()?
        .iter()
        .find(|s| s["is_primary"] == true)?;
    let code = message["code"]["code"]
        .as_str()
        .map(|c| format!("[{c}]"))
        .unwrap_or_default();
    Some(Diag {
        message: format!("error{code}: {}", message["message"].as_str()?),
        spans: span_chain(primary),
    })
}

/// A span, then the call site that expanded it, and so on outwards.
fn span_chain(span: &Value) -> Vec<(PathBuf, Range<usize>)> {
    let mut chain = Vec::new();
    let mut at = Some(span);
    while let Some(s) = at {
        let place = (
            s["file_name"].as_str(),
            s["byte_start"].as_u64(),
            s["byte_end"].as_u64(),
        );
        if let (Some(file), Some(start), Some(end)) = place {
            chain.push((PathBuf::from(file), start as usize..end as usize));
        }
        at = Some(&s["expansion"]["span"]).filter(|s| s.is_object());
    }
    chain
}

/// Whose errors a compile reported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blamed {
    /// The mutants (by index) an error lies inside the text of, and the
    /// first error of each.
    pub by_mutant: Vec<(usize, String)>,
    /// The first error that lies inside no mutant's text.
    pub elsewhere: Option<String>,
}

impl Blamed {
    fn is_clean(&self) -> bool {
        self.by_mutant.is_empty() && self.elsewhere.is_none()
    }
}

/// Each error assigned to the mutant whose text (`regions`, per mutant, in
/// the file as rustc names it) holds one of the places it points at whole:
/// an error that reaches outside a mutant's text is nobody's.
pub fn blame(diags: &[Diag], regions: &[(PathBuf, Range<usize>)]) -> Blamed {
    let mut blamed = Blamed::default();
    for diag in diags {
        let owner = regions.iter().position(|(file, text)| {
            diag.spans
                .iter()
                .any(|(f, s)| f == file && text.start <= s.start && s.end <= text.end)
        });
        match owner {
            Some(i) if !blamed.by_mutant.iter().any(|(m, _)| *m == i) => {
                blamed.by_mutant.push((i, diag.message.clone()));
            }
            Some(_) => {}
            None => {
                blamed.elsewhere.get_or_insert_with(|| diag.message.clone());
            }
        }
    }
    blamed
}

/// `blamed`, whose mutants are positions in `subset`, as the subset's members.
pub fn in_members(blamed: Blamed, subset: &[usize]) -> Blamed {
    Blamed {
        by_mutant: blamed
            .by_mutant
            .into_iter()
            .map(|(position, why)| (subset[position], why))
            .collect(),
        elsewhere: blamed.elsewhere,
    }
}

/// Which of `n` mutants do not compile, and why, by `check`ing subsets: a
/// subset's blamed mutants are set aside and the rest checked again; errors
/// that are nobody's split the subset, and a mutant that breaks the crate
/// alone is rejected whatever the error says.
pub fn settle(
    n: usize,
    check: &mut dyn FnMut(&[usize]) -> Result<Blamed, ExecError>,
) -> Result<Vec<(usize, String)>, ExecError> {
    let mut rejected = Vec::new();
    let mut work = if n == 0 {
        vec![]
    } else {
        vec![(0..n).collect::<Vec<_>>()]
    };
    while let Some(subset) = work.pop() {
        settle_one(subset, check, &mut rejected, &mut work)?;
    }
    rejected.sort();
    Ok(rejected)
}

fn settle_one(
    mut subset: Vec<usize>,
    check: &mut dyn FnMut(&[usize]) -> Result<Blamed, ExecError>,
    rejected: &mut Vec<(usize, String)>,
    work: &mut Vec<Vec<usize>>,
) -> Result<(), ExecError> {
    while !subset.is_empty() {
        let blamed = check(&subset)?;
        if blamed.is_clean() {
            return Ok(());
        }
        if blamed.by_mutant.is_empty() {
            let why = blamed.elsewhere.unwrap_or_default();
            if let [only] = subset[..] {
                rejected.push((only, why));
            } else {
                let second = subset.split_off(subset.len() / 2);
                work.push(second);
                work.push(subset);
            }
            return Ok(());
        }
        if let Some((stray, _)) = blamed.by_mutant.iter().find(|(m, _)| !subset.contains(m)) {
            return Err(ExecError::of(&Toolchain::BlameOutsideSubset {
                mutant: *stray,
            }));
        }
        subset.retain(|i| !blamed.by_mutant.iter().any(|(m, _)| m == i));
        rejected.extend(blamed.by_mutant);
    }
    Ok(())
}

/// What a check found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checked {
    /// The mutants rustc rejects, with the first error it gives.
    pub rejected: HashMap<MutantId, String>,
    /// How many `cargo check` runs it took.
    pub compiles: usize,
    pub took: Duration,
}

/// Where the scratch copy of a workspace and its build live: in its target
/// directory. Only the build (`target`) is kept between runs, so that a
/// second run starts from the first's dependencies; the copy of the
/// project's files (`tree`) is removed when a check ends (see [`TreeGuard`]).
fn scratch_dir(workspace: &Path) -> PathBuf {
    scratch_dir_in(
        std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from),
        workspace,
    )
}

/// [`scratch_dir`] for a given `CARGO_TARGET_DIR`. A target directory the
/// caller shares between projects is shared by their checks too, so each
/// workspace's scratch copy is named for the workspace: a copy is only
/// kept in step with the project, and another project's files left in
/// it would be compiled with this one's. The name is the workspace's path
/// with `_` as the escape (`_` is `_u`, `/` is `_s`, `\` is `_b`, `:` is
/// `_c`), so that no two workspaces share one. It holds no `%`: the linker
/// is given a procedural macro library's path, and cannot open one with a
/// `%` in it, which no check of a project with such a dependency survives.
pub fn scratch_dir_in(shared_target: Option<PathBuf>, workspace: &Path) -> PathBuf {
    match shared_target {
        Some(target) => target
            .join("cherenkov-viability")
            .join(escaped(&workspace.to_string_lossy())),
        None => workspace.join("target").join("cherenkov-viability"),
    }
}

/// `path` as one directory name, one-to-one.
fn escaped(path: &str) -> String {
    path.chars()
        .map(|c| match c {
            '_' => "_u".to_string(),
            '/' => "_s".to_string(),
            '\\' => "_b".to_string(),
            ':' => "_c".to_string(),
            other => other.to_string(),
        })
        .collect()
}

/// Removes the scratch copy of the project's files when a check ends, by
/// return, error or panic: a copy left in the project's target directory
/// holds its source files (Go, for one) where the project's own tools walk.
struct TreeGuard(PathBuf);

impl Drop for TreeGuard {
    fn drop(&mut self) {
        // Nothing to report to: the next check syncs over whatever remains.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Make `to` match `from`, leaving out `.git` and `skip`: copy what differs
/// and remove what `from` no longer has (or never copies), so a file deleted
/// or a module renamed in the project is not compiled from the scratch copy.
/// Removal acts only under `to`, and removes a link, never what it points at.
/// A `to` that is, or contains, `from` is refused before anything is touched:
/// pruning it would delete the project's own `.git` and skipped paths.
fn sync_tree(from: &Path, to: &Path, skip: &[PathBuf]) -> std::io::Result<()> {
    if resolved(from).starts_with(resolved(to)) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is, or contains, {}", to.display(), from.display()),
        ));
    }
    sync_dir(from, to, skip)
}

/// `path` with links and `..` resolved as far as it exists, and the rest
/// (not yet created) normalised lexically, so that every spelling of one
/// directory compares equal.
pub(crate) fn resolved(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut at = path.to_path_buf();
    let mut base = loop {
        if let Ok(real) = at.canonicalize() {
            break real;
        }
        match (at.file_name().map(|n| n.to_owned()), at.parent()) {
            (Some(name), Some(parent)) => {
                missing.push(name);
                at = parent.to_path_buf();
            }
            _ => break at,
        }
    };
    base.extend(missing.iter().rev());
    base
}

fn sync_dir(from: &Path, to: &Path, skip: &[PathBuf]) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    prune_extras(from, to, skip)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        if is_left_out(&path, skip) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue; // a dangling link
        };
        let dest = to.join(entry.file_name());
        if meta.is_dir() {
            sync_dir(&path, &dest, skip)?;
        } else if std::fs::read(&dest).ok() != std::fs::read(&path).ok() {
            std::fs::copy(&path, &dest)?;
        }
    }
    Ok(())
}

fn is_left_out(path: &Path, skip: &[PathBuf]) -> bool {
    path.file_name().is_some_and(|n| n == ".git") || skip.contains(&path.to_path_buf())
}

/// Remove from the directory `to` every entry that `from` does not provide
/// as the same kind (a copied file or a synced directory).
fn prune_extras(from: &Path, to: &Path, skip: &[PathBuf]) -> std::io::Result<()> {
    for entry in std::fs::read_dir(to)? {
        let entry = entry?;
        let source = from.join(entry.file_name());
        let provided = if is_left_out(&source, skip) {
            None
        } else {
            std::fs::metadata(&source).ok()
        };
        let is_dir = entry.file_type()?.is_dir();
        if provided.is_none_or(|m| m.is_dir() != is_dir) {
            remove_within(to, &entry.path())?;
        }
    }
    Ok(())
}

/// Remove `path`, a link as itself, only when it is strictly inside `root`.
fn remove_within(root: &Path, path: &Path) -> std::io::Result<()> {
    let inside = path.starts_with(root)
        && path != root
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir);
    if !inside {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} is not inside {}", path.display(), root.display()),
        ));
    }
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Mutants written into the scratch workspace.
struct Applied {
    /// Each mutant's text, as rustc will name its place.
    regions: Vec<(PathBuf, Range<usize>)>,
    /// The files written (relative to the project's root) and what to put
    /// back in them.
    written: Vec<(PathBuf, String)>,
}

/// Where the check is, said before each `cargo check` it runs: the run's
/// number (the baseline's included) and the batch of candidates it serves.
/// How many runs there will be is not known in advance (a failing batch is
/// bisected); the batches are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub compile: usize,
    pub batch: usize,
    pub batches: usize,
}

/// A scratch workspace to compile mutants in.
struct Rustc<'a> {
    cargo: &'a Path,
    /// The project's own root, whose files the mutants edit.
    root: &'a Path,
    tree: PathBuf,
    /// The project's root as the workspace's root sees it.
    below: PathBuf,
    target: PathBuf,
    build: &'a CargoBuild<'a>,
    baseline_passes: bool,
    compiles: usize,
    /// The batch being settled, from one, and how many there are.
    batch: (usize, usize),
    progress: &'a mut dyn FnMut(Progress),
    compiling: &'a mut dyn FnMut(Compiling),
}

impl Rustc<'_> {
    fn cargo_check(&mut self) -> Result<(bool, String, String), ExecError> {
        self.compiles += 1;
        (self.progress)(Progress {
            compile: self.compiles,
            batch: self.batch.0,
            batches: self.batch.1,
        });
        let flags = self
            .build
            .var("RUSTFLAGS")
            .map(String::from)
            .or_else(|| std::env::var("RUSTFLAGS").ok())
            .unwrap_or_default();
        let out = output_streaming(
            Command::new(self.cargo)
                .args([
                    "check",
                    "--all-targets",
                    "--offline",
                    "--message-format=json",
                ])
                .args(self.build.args)
                .envs(self.build.env.iter().cloned())
                .env("CARGO_TARGET_DIR", &self.target)
                // A lint that denies warnings makes no mutant unviable.
                .env("RUSTFLAGS", format!("{flags} --cap-lints=warn"))
                .current_dir(self.tree.join(&self.below)),
            NOTICE_INTERVAL,
            &mut *self.compiling,
        )
        .map_err(|e| {
            ExecError::of(&Toolchain::Spawn {
                tool: self.cargo.display().to_string(),
                detail: e.to_string(),
            })
        })?;
        Ok((
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ))
    }

    /// The scratch copy of the project's `file`.
    fn copy_of(&self, file: &Path) -> PathBuf {
        self.tree.join(&self.below).join(file)
    }

    /// Compile with `subset` applied; who the errors are.
    fn blame(&mut self, subset: &[&Candidate]) -> Result<Blamed, ExecError> {
        let Applied { regions, written } = self.apply(subset)?;
        let result = self.cargo_check();
        for (file, original) in &written {
            std::fs::write(self.copy_of(file), original).map_err(io_error)?;
        }
        let (passes, stdout, stderr) = result?;
        if passes {
            return Ok(Blamed::default());
        }
        self.require_baseline()?;
        let mut blamed = blame(&diagnostics(&stdout), &regions);
        if blamed.is_clean() {
            blamed.elsewhere = Some(last_line(&stderr));
        }
        Ok(blamed)
    }

    /// Write the subset's mutated files; the mutants' text as rustc will
    /// name its place, and the originals to put back.
    fn apply(&self, subset: &[&Candidate]) -> Result<Applied, ExecError> {
        let mut regions = vec![(PathBuf::new(), 0..0); subset.len()];
        let mut written = Vec::new();
        let mut files: Vec<&Path> = subset.iter().map(|c| c.file.as_path()).collect();
        files.sort_unstable();
        files.dedup();
        for file in files {
            let mut here: Vec<usize> = (0..subset.len())
                .filter(|&i| subset[i].file == file)
                .collect();
            here.sort_by_key(|&i| subset[i].start);
            let original = std::fs::read_to_string(self.root.join(file)).map_err(io_error)?;
            let edits: Vec<(usize, usize, &str)> = here
                .iter()
                .map(|&i| (subset[i].start, subset[i].end, subset[i].with.as_str()))
                .collect();
            let (text, at) = apply_edits(&original, &edits);
            std::fs::write(self.copy_of(file), text).map_err(io_error)?;
            for (&i, range) in here.iter().zip(at) {
                regions[i] = (self.below.join(file), range);
            }
            written.push((file.to_path_buf(), original));
        }
        Ok(Applied { regions, written })
    }

    /// Believe a failing compile only if the unmutated crate passes.
    fn require_baseline(&mut self) -> Result<(), ExecError> {
        if self.baseline_passes {
            return Ok(());
        }
        let (passes, _, stderr) = self.cargo_check()?;
        if !passes {
            return Err(ExecError::of(&Toolchain::BaselineUnchecked {
                detail: last_line(&stderr),
            }));
        }
        self.baseline_passes = true;
        Ok(())
    }
}

fn io_error(e: std::io::Error) -> ExecError {
    ExecError::of(&Toolchain::Viability {
        detail: e.to_string(),
    })
}

fn last_line(text: &str) -> String {
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("cargo check failed")
        .trim()
        .to_string()
}

/// Which of `candidates` rustc rejects, checking them in a scratch copy of
/// `workspace` (the project's `root` is inside it) with `cargo check` and
/// `build` (its arguments and environment), telling `progress` before each `cargo check`. An error for
/// a project that cannot be checked at all.
pub fn check(
    cargo: &Path,
    workspace: &Path,
    root: &Path,
    build: &CargoBuild<'_>,
    candidates: &[Candidate],
    progress: &mut dyn FnMut(Progress),
    compiling: &mut dyn FnMut(Compiling),
) -> Result<Checked, ExecError> {
    let started = Instant::now();
    let scratch = scratch_dir(workspace);
    let skip = [workspace.join("target"), scratch.clone()];
    let tree = scratch.join("tree");
    let _tree_guard = TreeGuard(tree.clone());
    sync_tree(workspace, &tree, &skip).map_err(io_error)?;
    crate::manifest_paths::absolutise_tree(workspace, &tree).map_err(io_error)?;
    let mut rustc = Rustc {
        cargo,
        root,
        tree,
        below: root.strip_prefix(workspace).unwrap_or(Path::new("")).into(),
        target: scratch.join("target"),
        build,
        baseline_passes: false,
        compiles: 0,
        batch: (0, 0),
        progress,
        compiling,
    };
    let mut rejected = HashMap::new();
    let all = batches(candidates);
    for (at, batch) in all.iter().enumerate() {
        rustc.batch = (at + 1, all.len());
        let members: Vec<&Candidate> = batch.iter().map(|&i| &candidates[i]).collect();
        let found = settle(members.len(), &mut |subset| {
            let chosen: Vec<&Candidate> = subset.iter().map(|&i| members[i]).collect();
            rustc
                .blame(&chosen)
                .map(|blamed| in_members(blamed, subset))
        })?;
        for (i, why) in found {
            rejected.insert(members[i].id.clone(), why);
        }
    }
    Ok(Checked {
        rejected,
        compiles: rustc.compiles,
        took: started.elapsed(),
    })
}

/// An executor that calls a mutant unviable, without running it, when rustc
/// rejects its source.
pub struct RustcRejects<E> {
    inner: E,
    rejected: Arc<HashMap<MutantId, String>>,
}

impl<E> RustcRejects<E> {
    pub fn new(inner: E, rejected: Arc<HashMap<MutantId, String>>) -> Self {
        RustcRejects { inner, rejected }
    }

    /// The outcome of a mutant rustc rejects: no program can be built from
    /// its source, so no debugger runs it.
    fn unviable(&self, plan: &MutantPlan) -> Option<RawOutcome> {
        self.rejected
            .get(&plan.id)
            .map(|detail| RawOutcome::Unviable {
                why: Report::of(&Reason::RustcRejects {
                    detail: detail.clone(),
                }),
            })
    }

    /// The plans rustc accepts: the only ones a recording can be asked about.
    fn accepted(&self, plans: &[MutantPlan]) -> Vec<MutantPlan> {
        plans
            .iter()
            .filter(|p| !self.rejected.contains_key(&p.id))
            .cloned()
            .collect()
    }

    /// `found` for the accepted plans, as the answer for all `plans`, in
    /// order. A mutant rustc rejects is unviable whether or not a test calls
    /// its function, so it is [`Driven::Every`]: the run layer then asks for
    /// its outcome, which is that.
    fn spread(&self, plans: &[MutantPlan], found: Vec<Driven>) -> Vec<Driven> {
        let mut found = found.into_iter();
        plans
            .iter()
            .map(|p| {
                if self.rejected.contains_key(&p.id) {
                    Driven::Every
                } else {
                    found.next().unwrap_or(Driven::Every)
                }
            })
            .collect()
    }
}

impl<E: MutantExecutor> MutantExecutor for RustcRejects<E> {
    fn run(&mut self, plan: &MutantPlan, budget: Budget) -> Result<Observed, ExecError> {
        match self.unviable(plan) {
            Some(raw) => Ok(Observed::bare(raw)),
            None => self.inner.run(plan, budget),
        }
    }
    fn baseline(&mut self, patience: Patience) -> Result<Observed, ExecError> {
        self.inner.baseline(patience)
    }
    fn driven(
        &mut self,
        plans: &[MutantPlan],
        budget: Budget,
    ) -> Result<Option<Vec<Driven>>, ExecError> {
        let found = self.inner.driven(&self.accepted(plans), budget)?;
        Ok(found.map(|found| self.spread(plans, found)))
    }
    fn recording(&mut self, plans: &[MutantPlan], budget: Budget) -> Result<Recording, ExecError> {
        let mut recording = self.inner.recording(&self.accepted(plans), budget)?;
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

#[cfg(test)]
mod sync_tests {
    use super::{remove_within, sync_tree};
    use std::path::Path;
    use test_dir::TestDir;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn test_a_file_deleted_from_the_project_is_gone_from_the_scratch_copy_after_the_next_sync() {
        let dir = TestDir::new("cherenkov-sync-prune");
        let (from, to) = (dir.join("project"), dir.join("scratch/tree"));
        write(&from.join("src/lib.rs"), "mod gone;");
        write(&from.join("src/gone.rs"), "pub fn f() {}");
        sync_tree(&from, &to, &[]).unwrap();
        assert!(to.join("src/gone.rs").exists());
        std::fs::remove_file(from.join("src/gone.rs")).unwrap();
        write(&from.join("src/lib.rs"), "");
        sync_tree(&from, &to, &[]).unwrap();
        assert!(!to.join("src/gone.rs").exists());
        assert_eq!(std::fs::read_to_string(to.join("src/lib.rs")).unwrap(), "");
    }

    #[test]
    fn test_a_directory_removed_or_renamed_in_the_project_is_gone_from_the_scratch_copy() {
        let dir = TestDir::new("cherenkov-sync-prune-dir");
        let (from, to) = (dir.join("project"), dir.join("scratch/tree"));
        write(&from.join("old/mod.rs"), "");
        sync_tree(&from, &to, &[]).unwrap();
        std::fs::rename(from.join("old"), from.join("new")).unwrap();
        sync_tree(&from, &to, &[]).unwrap();
        assert!(!to.join("old").exists());
        assert!(to.join("new/mod.rs").exists());
    }

    #[test]
    fn test_a_path_that_changed_between_file_and_directory_is_synced() {
        let dir = TestDir::new("cherenkov-sync-prune-kind");
        let (from, to) = (dir.join("project"), dir.join("scratch/tree"));
        write(&from.join("a"), "file");
        write(&from.join("b/x"), "");
        sync_tree(&from, &to, &[]).unwrap();
        std::fs::remove_file(from.join("a")).unwrap();
        write(&from.join("a/y"), "");
        std::fs::remove_dir_all(from.join("b")).unwrap();
        write(&from.join("b"), "file");
        sync_tree(&from, &to, &[]).unwrap();
        assert!(to.join("a/y").is_file());
        assert!(to.join("b").is_file());
    }

    #[test]
    fn test_skipped_paths_and_git_never_reach_the_scratch_copy_and_stale_ones_are_removed() {
        let dir = TestDir::new("cherenkov-sync-prune-skip");
        let (from, to) = (dir.join("project"), dir.join("scratch/tree"));
        write(&from.join("src/lib.rs"), "");
        write(&from.join("target/out"), "");
        write(&to.join("target/stale"), "");
        write(&to.join(".git/stale"), "");
        sync_tree(&from, &to, &[from.join("target")]).unwrap();
        assert!(!to.join("target").exists());
        assert!(!to.join(".git").exists());
        assert!(to.join("src/lib.rs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn test_pruning_a_link_removes_the_link_and_never_what_it_points_at() {
        let dir = TestDir::new("cherenkov-sync-prune-link");
        let (from, to) = (dir.join("project"), dir.join("scratch/tree"));
        write(&from.join("keep"), "");
        write(&dir.join("outside/precious"), "x");
        write(&to.join("keep"), "");
        std::fs::create_dir_all(&to).unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), to.join("link")).unwrap();
        sync_tree(&from, &to, &[]).unwrap();
        assert!(std::fs::symlink_metadata(to.join("link")).is_err());
        assert!(dir.join("outside/precious").exists());
    }

    #[test]
    fn test_removal_refuses_a_path_outside_the_scratch_root() {
        let dir = TestDir::new("cherenkov-sync-prune-guard");
        let (root, other) = (dir.join("scratch/tree"), dir.join("project"));
        write(&other.join("src/lib.rs"), "");
        write(&root.join("x"), "");
        assert!(remove_within(&root, &other.join("src/lib.rs")).is_err());
        assert!(remove_within(&root, &root.join("../../project/src/lib.rs")).is_err());
        assert!(remove_within(&root, &root).is_err());
        assert!(other.join("src/lib.rs").exists());
        remove_within(&root, &root.join("x")).unwrap();
        assert!(!root.join("x").exists());
    }

    fn project_with_git_and_target(dir: &TestDir) -> std::path::PathBuf {
        let from = dir.join("project");
        write(&from.join("src/lib.rs"), "");
        write(&from.join(".git/HEAD"), "ref");
        write(&from.join("target/out"), "built");
        from
    }

    fn assert_project_intact(from: &Path) {
        assert!(from.join(".git/HEAD").exists());
        assert!(from.join("target/out").exists());
        assert!(from.join("src/lib.rs").exists());
    }

    #[test]
    fn test_a_sync_into_the_project_itself_is_refused_and_removes_nothing() {
        let dir = TestDir::new("cherenkov-sync-self");
        let from = project_with_git_and_target(&dir);
        let skip = [from.join("target")];
        assert!(sync_tree(&from, &from, &skip).is_err());
        assert!(sync_tree(&from, &from.join("."), &skip).is_err());
        assert_project_intact(&from);
    }

    #[test]
    fn test_a_sync_into_a_parent_of_the_project_is_refused_and_removes_nothing() {
        let dir = TestDir::new("cherenkov-sync-parent");
        let from = project_with_git_and_target(&dir);
        write(&dir.join("sibling/file"), "");
        let skip = [from.join("target")];
        assert!(sync_tree(&from, &dir, &skip).is_err());
        assert!(sync_tree(&from, &from.join("src/.."), &skip).is_err());
        assert_project_intact(&from);
        assert!(dir.join("sibling/file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn test_a_sync_into_a_symlinked_alias_of_the_project_is_refused() {
        let dir = TestDir::new("cherenkov-sync-alias");
        let from = project_with_git_and_target(&dir);
        let alias = dir.join("alias");
        std::os::unix::fs::symlink(&from, &alias).unwrap();
        let skip = [from.join("target")];
        assert!(sync_tree(&from, &alias, &skip).is_err());
        assert!(sync_tree(&from, &alias.join("target/scratch"), &skip).is_ok());
        assert_project_intact(&from);
    }

    #[test]
    fn test_a_sync_into_a_directory_inside_the_project_s_skipped_target_still_works() {
        let dir = TestDir::new("cherenkov-sync-nested");
        let from = project_with_git_and_target(&dir);
        let to = from.join("target/cherenkov-viability/tree");
        let skip = [from.join("target")];
        sync_tree(&from, &to, &skip).unwrap();
        assert!(to.join("src/lib.rs").exists());
        assert!(!to.join(".git").exists());
        assert!(!to.join("target").exists());
        assert_project_intact(&from);
    }
}
