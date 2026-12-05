//! A run's events as the command prints them: one JSON document per line
//! (`output-events.md`), or text for a person, each as it is recorded.
//!
//! Text puts what a reader acts on on stdout, one line per mutant
//! (`<id> <file:line:col> <fn> <op> <verdict> [tier]`) with its details
//! indented beneath it, or, for a plan, one line per planned mutant
//! (`<id> <listing>`); progress (each program prepared, the run's counts)
//! goes to stderr.

use std::collections::BTreeSet;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use crate::notice::{Notice, Say};
use crate::render::documents;
use angzarr_embedded::ProjectorHandler;
use angzarr_embedded::angzarr_router::error::CodedError;
use angzarr_embedded::angzarr_router::hpb::{ProjectRequest, ProjectResponse};
use cherenkov_run_application::host::Output;
use cherenkov_run_application::verdicts::VerdictFile;
use cherenkov_run_wire::names;
use cherenkov_run_wire::output::VerdictLine;
use cherenkov_run_wire::output::{
    Decided, Document, Finished, OperatorSet, Origin, Prepared, Started, Viability, document::Event,
};
use cherenkov_run_wire::{KilledBy, PlannedMutant};
use cherenkov_run_wire::{RunStatus, Selection, Verdict};
use cli_support::Exit;
use coded_diagnostic::Report;
use presentation::{Catalog, Format};

/// Where a run's documents go, each as soon as it is recorded.
pub trait Sink: Send {
    fn document(&mut self, doc: &Document);
}

/// A sink writing each document as one line of JSON, flushed.
pub struct JsonLines<W: Write + Send>(pub W);

impl<W: Write + Send> Sink for JsonLines<W> {
    fn document(&mut self, doc: &Document) {
        if let Ok(line) = serde_json::to_string(doc) {
            let _ = writeln!(self.0, "{line}");
        }
        let _ = self.0.flush();
    }
}

/// The output projector's name.
pub const OUTPUT: &str = "output";

/// The projector that prints a run: each event of the run's stream the bus
/// hands it, as the documents it renders to, to its sink. It reads nothing
/// else: the run records each decision whole.
struct Printing {
    sink: Mutex<Box<dyn Sink>>,
    catalog: Arc<Catalog>,
}

impl ProjectorHandler for Printing {
    fn name(&self) -> &str {
        OUTPUT
    }

    async fn dispatch(&self, request: &ProjectRequest) -> Result<ProjectResponse, CodedError> {
        let Some(book) = &request.events else {
            return Ok(ProjectResponse::default());
        };
        let Some(run) = book.cover.as_ref().and_then(|cover| cover.root.as_ref()) else {
            return Ok(ProjectResponse::default());
        };
        let mut sink = self.sink.lock().unwrap_or_else(PoisonError::into_inner);
        for doc in book
            .pages
            .iter()
            .flat_map(|page| documents(run, page, &self.catalog))
        {
            sink.document(&doc);
        }
        Ok(ProjectResponse::default())
    }
}

/// The verdict file: one JSON line for each mutant (the generated serde of
/// `VerdictLine`), written whole beside the file and renamed over it, so a
/// reader never sees half a file.
pub struct JsonVerdictFile {
    path: PathBuf,
    /// An `--in-diff` run's file: the ids of the diff's own mutants. A mutant
    /// no test called is left out unless its id is here (it is an
    /// expansion's, not changed code no test reaches).
    own: Option<BTreeSet<String>>,
}

impl JsonVerdictFile {
    pub fn new(path: PathBuf) -> JsonVerdictFile {
        JsonVerdictFile { path, own: None }
    }

    /// The file of an `--in-diff` run: no line for a mutant that was not
    /// called unless it is one of `own`, the mutants on the diff's own lines.
    pub fn without_expansions_not_called(mut self, own: BTreeSet<String>) -> JsonVerdictFile {
        self.own = Some(own);
        self
    }

    /// Why the mutant of `line` is in the run: the diff's own lines, or the
    /// changed tests' expansion, for an `--in-diff` run; the selection
    /// otherwise.
    fn origin_of(&self, line: &VerdictLine) -> Origin {
        origin(self.own.as_ref(), &line.id)
    }

    /// Whether the file has a line for `line`.
    fn lists(&self, line: &VerdictLine) -> bool {
        match &self.own {
            Some(own) if line.verdict() == Verdict::NotCalled => own.contains(&line.id),
            _ => true,
        }
    }

    fn unwritable(&self, reason: &dyn std::fmt::Display) -> Report {
        Report::new("cherenkov-cli-unreadable")
            .arg("path", self.path.display().to_string())
            .arg("detail", reason.to_string())
    }
}

impl VerdictFile for JsonVerdictFile {
    fn write(&self, lines: &[VerdictLine]) -> Result<(), Report> {
        let mut text = String::new();
        for line in lines.iter().filter(|l| self.lists(l)) {
            let line = VerdictLine {
                origin: self.origin_of(line).into(),
                ..line.clone()
            };
            text.push_str(&serde_json::to_string(&line).map_err(|e| self.unwritable(&e))?);
            text.push('\n');
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| self.unwritable(&e))?;
        }
        let beside = self.path.with_extension("jsonl.tmp");
        std::fs::write(&beside, text).map_err(|e| self.unwritable(&e))?;
        std::fs::rename(&beside, &self.path).map_err(|e| self.unwritable(&e))
    }
}

/// The output of a run that prints to `sink`, a reason in `catalog`'s words.
pub fn printing(sink: Box<dyn Sink>, catalog: Arc<Catalog>) -> Output {
    Box::new(Printing {
        sink: Mutex::new(sink),
        catalog,
    })
}

/// Which mutants text lists on stdout: the planned ones (a plan) or the
/// decided ones (a run).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    Planned,
    Decided,
}

/// The sink a command prints its run with, on the process's streams. With a
/// `log`, every mutant that could not be run is also written to it, one
/// JSON document a line.
pub fn sink(format: Format, listed: Listed, log: Option<Box<dyn Write + Send>>) -> Box<dyn Sink> {
    let printer: Box<dyn Sink> = match format {
        Format::Json => Box::new(JsonLines(std::io::stdout())),
        Format::Text => Box::new(Text::new(
            std::io::stdout(),
            std::io::stderr(),
            listed,
            std::io::stdout().is_terminal(),
        )),
    };
    Box::new(Deficiencies::new(BoxedSink(printer), log))
}

/// A boxed sink, which is itself a sink.
struct BoxedSink(Box<dyn Sink>);

impl Sink for BoxedSink {
    fn document(&mut self, doc: &Document) {
        self.0.document(doc);
    }
}

/// The exit code a run that finished with `status` ends the process with:
/// the exit-code convention's, success or "tried, and something broke".
pub fn exit_code(status: RunStatus) -> i32 {
    let exit = match status {
        RunStatus::Unspecified | RunStatus::Complete => Exit::OK,
        RunStatus::Failed | RunStatus::Abandoned => Exit::FAILED,
    };
    i32::from(exit.code(false))
}

/// The sink of an `--in-diff` run: the mutants no test called that the
/// changed tests' expansion added (many, since the changed tests are matched
/// against everything they can reach) are not listed, one `mutant.decided`
/// each; `run.finished` still counts them. A not-called mutant on the diff's
/// own lines (`own`) is changed code no test reaches, and is listed. A text
/// run says so, and who judged the mutants of changed tests, after its
/// summary.
pub struct InDiff {
    inner: Box<dyn Sink>,
    say: Say,
    own: BTreeSet<String>,
    skipped: u64,
}

impl InDiff {
    /// The sink of an `--in-diff` run, its note said through `say`; `own`
    /// holds the ids of the mutants on the diff's own lines.
    pub fn new(inner: Box<dyn Sink>, say: Say, own: BTreeSet<String>) -> Self {
        InDiff {
            inner,
            say,
            own,
            skipped: 0,
        }
    }
}

impl InDiff {
    /// Whether `d` is a not-called mutant that is not on the diff's own lines.
    fn is_expansions_not_called(&self, d: &Decided) -> bool {
        d.verdict() == Verdict::NotCalled
            && d.mutant.as_ref().is_none_or(|m| !self.own.contains(&m.id))
    }
}

impl Sink for InDiff {
    fn document(&mut self, doc: &Document) {
        match &doc.event {
            Some(Event::Decided(d)) if self.is_expansions_not_called(d) => self.skipped += 1,
            Some(Event::Finished(_)) => {
                self.inner.document(doc);
                self.say.say(&Notice::InDiff {
                    skipped: self.skipped,
                });
            }
            _ => self.inner.document(doc),
        }
    }
}

/// Why the mutant `id` is in a run: with no diff (`own` is none) its
/// selection put it there; with one, a mutant of the diff's own lines
/// (`own`) is `diff-line` and every other is the changed tests' expansion.
fn origin(own: Option<&BTreeSet<String>>, id: &str) -> Origin {
    match own {
        None => Origin::Selection,
        Some(own) if own.contains(id) => Origin::DiffLine,
        Some(_) => Origin::ChangedTest,
    }
}

/// The sink that says, in each `mutant.planned` and `mutant.decided`, why
/// the mutant is in the run. The run layer does not know: a mutant's stream
/// is shared by every run that plans it, and the diff is the program's
/// argument, so the program that prints the run says it. Every other
/// document goes on unchanged.
pub struct Origins {
    inner: Box<dyn Sink>,
    own: Option<BTreeSet<String>>,
}

impl Origins {
    /// The sink of a run whose mutants are those of `own`, the ids on the
    /// diff's own lines, when the run has a diff, and the selection's
    /// otherwise.
    pub fn new(inner: Box<dyn Sink>, own: Option<BTreeSet<String>>) -> Self {
        Origins { inner, own }
    }

    fn origin_of(&self, id: Option<&PlannedMutant>) -> i32 {
        origin(self.own.as_ref(), id.map_or("", |m| m.id.as_str())).into()
    }
}

impl Sink for Origins {
    fn document(&mut self, doc: &Document) {
        let event = match &doc.event {
            Some(Event::Planned(p)) => Event::Planned(cherenkov_run_wire::output::Planned {
                origin: self.origin_of(p.mutant.as_ref()),
                ..p.clone()
            }),
            Some(Event::Decided(d)) => Event::Decided(Decided {
                origin: self.origin_of(d.mutant.as_ref()),
                ..d.clone()
            }),
            _ => return self.inner.document(doc),
        };
        self.inner.document(&Document { event: Some(event) });
    }
}

/// The sink that says, in `run.finished`, whether the viability check (rustc
/// asked which mutants cannot compile) ran, and the code of what stopped it
/// when it was skipped. Only the program knows: a skipped check is a notice,
/// not an event of the run. Every other document goes on unchanged.
pub struct ViabilityCheck {
    inner: Box<dyn Sink>,
    viability: Viability,
    reason: Option<String>,
}

impl ViabilityCheck {
    pub fn new(inner: Box<dyn Sink>, viability: Viability, reason: Option<String>) -> Self {
        ViabilityCheck {
            inner,
            viability,
            reason,
        }
    }
}

impl Sink for ViabilityCheck {
    fn document(&mut self, doc: &Document) {
        match &doc.event {
            Some(Event::Finished(f)) => self.inner.document(&Document {
                event: Some(Event::Finished(Finished {
                    viability: self.viability.into(),
                    viability_reason: self.reason.clone(),
                    ..f.clone()
                })),
            }),
            _ => self.inner.document(doc),
        }
    }
}

/// The sink that names, in `run.started`, the tests the run leaves out of
/// judging (`--skip-test`). The run layer never learns them: they are an
/// argument of the program that prints, not part of a run's recorded
/// events. Every other document goes on unchanged.
pub struct SkippedTests {
    inner: Box<dyn Sink>,
    skipped: Vec<String>,
}

impl SkippedTests {
    pub fn new(inner: Box<dyn Sink>, skipped: Vec<String>) -> Self {
        SkippedTests { inner, skipped }
    }
}

impl Sink for SkippedTests {
    fn document(&mut self, doc: &Document) {
        match &doc.event {
            Some(Event::Started(started)) => self.inner.document(&Document {
                event: Some(Event::Started(Started {
                    skipped_tests: self.skipped.clone(),
                    ..started.clone()
                })),
            }),
            _ => self.inner.document(doc),
        }
    }
}

/// Accepts and logs what could not be run: counts each `unsupported`
/// mutant's `reason_code`, writes it to the log, and adds the counts to the
/// run's `run.finished` as `deficiencies`, with the exit code its status
/// says. Every document goes on unchanged but that one.
pub struct Deficiencies<W: Write + Send> {
    inner: Box<dyn Sink>,
    log: Option<W>,
    counts: std::collections::BTreeMap<String, u32>,
}

impl<W: Write + Send> Deficiencies<W> {
    pub fn new(inner: impl Sink + 'static, log: Option<W>) -> Self {
        Deficiencies {
            inner: Box::new(inner),
            log,
            counts: Default::default(),
        }
    }
}

impl<W: Write + Send> Sink for Deficiencies<W> {
    fn document(&mut self, doc: &Document) {
        match &doc.event {
            Some(Event::Decided(d)) if d.verdict() == Verdict::Unsupported => {
                let code = d.reason_code.as_deref().unwrap_or("other");
                *self.counts.entry(code.to_string()).or_default() += 1;
                if let (Some(log), Ok(line)) = (&mut self.log, serde_json::to_string(doc)) {
                    let _ = writeln!(log, "{line}");
                    let _ = log.flush();
                }
                self.inner.document(doc);
            }
            Some(Event::Finished(f)) => {
                let finished = Finished {
                    exit: exit_code(f.status()),
                    deficiencies: self.counts.clone().into_iter().collect(),
                    ..f.clone()
                };
                self.inner.document(&Document {
                    event: Some(Event::Finished(finished)),
                });
            }
            _ => self.inner.document(doc),
        }
    }
}

/// Text for a person: [`render`] each document, written and flushed at once.
/// A run also prints one `.` on stderr for each mutant it decides (any
/// verdict), flushed as it is decided so that a watcher of a log sees the
/// run move; the line of dots ends before anything else is said on stderr.
/// The mutant's own line on stdout is the run's result and stays. When stdout
/// is a terminal the dots are not printed: both streams share the screen,
/// and the result lines are the progress.
pub struct Text<O: Write + Send, E: Write + Send> {
    out: O,
    err: E,
    listed: Listed,
    results_on_screen: bool,
    started: Option<Started>,
    /// A line of dots is open on stderr.
    dotting: bool,
}

impl<O: Write + Send, E: Write + Send> Text<O, E> {
    /// `results_on_screen`: stdout is a terminal, so the result lines are the
    /// progress and no dots are printed.
    pub fn new(out: O, err: E, listed: Listed, results_on_screen: bool) -> Self {
        Text {
            out,
            err,
            listed,
            results_on_screen,
            started: None,
            dotting: false,
        }
    }

    /// One dot for a mutant decided, flushed.
    fn dot(&mut self) {
        let _ = self.err.write_all(b".");
        let _ = self.err.flush();
        self.dotting = true;
    }

    /// End the line of dots, if one is open.
    fn end_dots(&mut self) {
        if std::mem::take(&mut self.dotting) {
            let _ = writeln!(self.err);
        }
    }
}

/// A run that ends without a finish (an error, a cancel) leaves its line of
/// dots open; dropping the sink ends it, before the error is printed after.
impl<O: Write + Send, E: Write + Send> Drop for Text<O, E> {
    fn drop(&mut self) {
        self.end_dots();
        let _ = self.err.flush();
    }
}

impl<O: Write + Send, E: Write + Send> Sink for Text<O, E> {
    fn document(&mut self, doc: &Document) {
        if let Some(Event::Started(started)) = &doc.event {
            self.started = Some(started.clone());
        }
        let (out, err) = render(doc, self.listed, self.started.as_ref());
        for line in out {
            let _ = writeln!(self.out, "{line}");
        }
        if self.listed == Listed::Decided
            && !self.results_on_screen
            && matches!(doc.event, Some(Event::Decided(_)))
        {
            self.dot();
        }
        for line in err {
            self.end_dots();
            let _ = writeln!(self.err, "{line}");
        }
        let _ = self.out.flush();
        let _ = self.err.flush();
    }
}

/// `doc`'s text: the lines for stdout and the lines for stderr. `started`
/// is the run's `run.started`, for the summary at its finish.
pub fn render(
    doc: &Document,
    listed: Listed,
    started: Option<&Started>,
) -> (Vec<String>, Vec<String>) {
    match &doc.event {
        Some(Event::Planned(p)) if listed == Listed::Planned => {
            let mutant = p.mutant.clone().unwrap_or_default();
            (
                vec![format!(
                    "{} {}{}",
                    site(&mutant),
                    mutant.description,
                    origin_note(p.origin())
                )],
                Vec::new(),
            )
        }
        Some(Event::Decided(d)) => (decided(d), Vec::new()),
        Some(Event::Prepared(p)) => (Vec::new(), vec![prepared(p)]),
        Some(Event::Finished(f)) => (Vec::new(), vec![finished(f, started)]),
        _ => (Vec::new(), Vec::new()),
    }
}

/// `<id> <file:line:col> <fn> <op>`: where a mutant is and what it is.
fn site(m: &PlannedMutant) -> String {
    format!(
        "{} {}:{}:{} {} {}",
        m.id,
        m.file,
        m.line,
        m.column,
        m.function.as_deref().unwrap_or("-"),
        m.operator,
    )
}

/// ` (diff-line)` or ` (changed-test)`: what an `--in-diff` run says of why
/// a mutant is in it. A selection is the run's default and goes unsaid.
fn origin_note(origin: Origin) -> String {
    match origin {
        Origin::DiffLine | Origin::ChangedTest => format!(" ({})", names::origin(origin.into())),
        Origin::Unspecified | Origin::Selection => String::new(),
    }
}

/// A decided mutant's line and its details: what it changed, who killed
/// it or ran it unnoticed, why it was not run, and how long it took.
fn decided(d: &Decided) -> Vec<String> {
    let mutant = d.mutant.clone().unwrap_or_default();
    let tier = d
        .tier
        .map(|t| format!(" {}", names::tier(t)))
        .unwrap_or_default();
    let mut lines = vec![format!(
        "{} {}{tier}{}",
        site(&mutant),
        names::verdict(d.verdict),
        origin_note(d.origin())
    )];
    if let (Some(original), Some(mutated)) = (
        Some(mutant.original.as_str()).filter(|s| !s.contains('\n')),
        mutant.mutated.as_deref().filter(|s| !s.contains('\n')),
    ) {
        lines.push(match mutated.is_empty() {
            true => format!("  `{original}` deleted"),
            false => format!("  `{original}` becomes `{mutated}`"),
        });
    }
    for killer in d.killers.iter().flat_map(|k| &k.killed_by) {
        lines.push(format!("  killed by {}", killer_line(killer)));
    }
    if let Some(executors) = &d.executors {
        let tests = &executors.executed_by;
        // A program that ran every test makes the list a part of them; an
        // empty list is every test too, as a decision before the flag read.
        lines.push(match d.every_test || tests.is_empty() {
            true => "  executed by every test, unnoticed".to_string(),
            false => format!("  executed by {}, unnoticed", tests.join(", ")),
        });
    }
    if let Some(reason) = &d.reason {
        lines.push(format!("  reason: {}", reason.replace('\n', "\n    ")));
    }
    lines.push(format!("  took {} ms", d.took_ms));
    lines
}

/// `test at location: got X, expected Y`, or `test at location: message`
/// (its first line).
fn killer_line(k: &KilledBy) -> String {
    let at = k
        .location
        .as_ref()
        .map(|l| format!(" at {l}"))
        .unwrap_or_default();
    match (&k.got, &k.expected) {
        (Some(got), Some(expected)) => format!("{}{at}: got {got}, expected {expected}", k.test),
        _ => format!(
            "{}{at}: {}",
            k.test,
            k.message.lines().next().unwrap_or_default()
        ),
    }
}

/// `cherenkov: <program>: prepared in N ms, baseline M ms; T tests, <selection>`.
fn prepared(p: &Prepared) -> String {
    let tests = match p.tests {
        Some(n) => format!("{n} tests"),
        None => "tests not listed".to_string(),
    };
    let selection = match p.selection() {
        Selection::Recorded => "each mutant runs the tests that call it".to_string(),
        Selection::RecordedWithFailures => {
            let failed = p.failures.iter().flat_map(|f| &f.failed_tests);
            format!(
                "each mutant runs the tests that call it; these failed recording and run every mutant: {}",
                failed.cloned().collect::<Vec<_>>().join(", ")
            )
        }
        _ => format!(
            "every mutant runs every test: {}",
            p.reason.as_deref().unwrap_or_default()
        ),
    };
    format!(
        "cherenkov: {}: prepared in {} ms, baseline {} ms; {tests}; {selection}",
        p.program, p.prepared_ms, p.baseline_ms,
    )
}

/// `<language>: N mutants; <verdict> n, ...`.
fn finished(f: &Finished, started: Option<&Started>) -> String {
    let counts: Vec<String> = f
        .counts
        .iter()
        .map(|(verdict, n)| format!("{verdict} {n}"))
        .collect();
    let accepted: Vec<String> = f
        .deficiencies
        .iter()
        .map(|(code, n)| format!("{code} {n}"))
        .collect();
    let accepted = match accepted.is_empty() {
        true => String::new(),
        false => format!("; not run, accepted: {}", accepted.join(", ")),
    };
    let (language, mutants) = started.map_or((String::new(), 0), |s| {
        (languages_of(&s.operators), s.mutants)
    });
    format!(
        "{language}: {mutants} mutants; {}{accepted}{}",
        counts.join(", "),
        viability_note(f)
    )
}

/// `; viability check skipped: <code>` or `; viability check disabled`: a
/// check that did not run, which a reader of the counts would not know.
fn viability_note(f: &Finished) -> String {
    match f.viability() {
        Viability::Skipped => format!(
            "; viability check skipped: {}",
            f.viability_reason.as_deref().unwrap_or("unknown")
        ),
        Viability::Disabled => "; viability check disabled".to_string(),
        Viability::Unspecified | Viability::Ran | Viability::NotApplicable => String::new(),
    }
}

/// The languages of a run's operator sets, each once, comma-joined.
fn languages_of(operators: &[OperatorSet]) -> String {
    let mut languages: Vec<&str> = Vec::new();
    for entry in operators {
        if !languages.contains(&entry.language.as_str()) {
            languages.push(&entry.language);
        }
    }
    languages.join(",")
}

#[cfg(test)]
#[path = "output.test.rs"]
mod tests;
