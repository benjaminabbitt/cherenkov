use std::collections::BTreeMap;

use cherenkov_run_wire::output::{Executors, FailedTests, Killers, OperatorSet, Origin, Viability};
use cherenkov_run_wire::{RunStatus, Tier};

use super::*;
use crate::notice::Say;

/// A planned mutant, as `mutant.decided` documents hold it.
fn planned(original: &str, mutated: &str) -> PlannedMutant {
    PlannedMutant {
        id: "0123456789abcdef".to_string(),
        file: "src/lib.rs".to_string(),
        line: 4,
        column: 5,
        end_line: 4,
        end_column: 6,
        function: Some("total".to_string()),
        operator: "aor".to_string(),
        description: "in-place \"a - b\"".to_string(),
        original: original.to_string(),
        mutated: Some(mutated.to_string()),
    }
}

/// A decided mutant of `verdict`, the rest as `fields` says.
fn mutant(verdict: Verdict, fields: impl FnOnce(&mut Decided)) -> Document {
    let mut decided = Decided {
        run: None,
        at: None,
        mutant: Some(planned("+", "-")),
        verdict: verdict.into(),
        tier: None,
        took_ms: 31,
        tests_run: vec!["test_total".to_string()],
        killers: None,
        executors: None,
        reason: None,
        reason_code: None,
        every_test: false,
        origin: Origin::Selection.into(),
    };
    fields(&mut decided);
    Document {
        event: Some(Event::Decided(decided)),
    }
}

fn out(doc: &Document) -> Vec<String> {
    render(doc, Listed::Decided, None).0
}

#[test]
fn test_a_killed_mutant_is_its_line_then_what_it_changed_who_killed_it_and_its_time() {
    let doc = mutant(Verdict::Killed, |d| {
        d.tier = Some(Tier::P.into());
        d.killers = Some(Killers {
            killed_by: vec![KilledBy {
                test: "test_total".to_string(),
                location: Some("tests/calc.rs:5:5".to_string()),
                message: "assertion failed".to_string(),
                got: Some("-1".to_string()),
                expected: Some("5".to_string()),
            }],
            complete: true,
        });
    });
    assert_eq!(
        out(&doc),
        [
            "0123456789abcdef src/lib.rs:4:5 total aor killed p",
            "  `+` becomes `-`",
            "  killed by test_total at tests/calc.rs:5:5: got -1, expected 5",
            "  took 31 ms",
        ]
    );
}

#[test]
fn test_a_survivor_names_the_tests_that_ran_it_unnoticed() {
    let doc = mutant(Verdict::Survived, |d| {
        d.tier = Some(Tier::P.into());
        d.executors = Some(Executors {
            executed_by: vec!["test_total".to_string()],
        });
    });
    assert_eq!(out(&doc)[2], "  executed by test_total, unnoticed");
    let every = mutant(Verdict::Survived, |d| {
        d.executors = Some(Executors::default())
    });
    assert_eq!(out(&every)[2], "  executed by every test, unnoticed");
}

#[test]
fn test_a_survivor_flagged_every_test_says_every_test_though_other_programs_named_some() {
    let doc = mutant(Verdict::Survived, |d| {
        d.every_test = true;
        d.executors = Some(Executors {
            executed_by: vec!["test_total".to_string()],
        });
    });
    assert_eq!(out(&doc)[2], "  executed by every test, unnoticed");
}

#[test]
fn test_a_deletion_reads_as_one() {
    let doc = mutant(Verdict::Survived, |d| {
        d.mutant = Some(planned("log(s);", ""))
    });
    assert_eq!(out(&doc)[1], "  `log(s);` deleted");
}

#[test]
fn test_a_mutant_not_run_says_why_and_a_multi_line_change_is_left_to_json() {
    let doc = mutant(Verdict::Unsupported, |d| {
        d.reason = Some("no rule\nfor this".to_string());
        d.mutant = Some(planned("{\n    a + b\n}", "0"));
    });
    assert_eq!(
        out(&doc),
        [
            "0123456789abcdef src/lib.rs:4:5 total aor unsupported",
            "  reason: no rule\n    for this",
            "  took 31 ms",
        ]
    );
}

#[test]
fn test_a_plan_lists_each_planned_mutant_and_a_run_does_not() {
    let doc = Document {
        event: Some(Event::Planned(cherenkov_run_wire::output::Planned {
            run: None,
            at: None,
            mutant: Some(planned("+", "-")),
            origin: Origin::Selection.into(),
        })),
    };
    assert_eq!(
        render(&doc, Listed::Planned, None).0,
        ["0123456789abcdef src/lib.rs:4:5 total aor in-place \"a - b\""]
    );
    assert!(render(&doc, Listed::Decided, None).0.is_empty());
}

fn started(language: &str, mutants: u32) -> Started {
    Started {
        run: None,
        at: None,
        root: "/p".to_string(),
        operators: vec![OperatorSet {
            language: language.to_string(),
            set: "breadth".to_string(),
        }],
        jobs: 1,
        fast: false,
        mutants,
        skipped_tests: Vec::new(),
    }
}

fn finished(counts: &[(&str, u32)], deficiencies: &[(&str, u32)]) -> Finished {
    let map = |pairs: &[(&str, u32)]| -> BTreeMap<String, u32> {
        pairs.iter().map(|&(k, n)| (k.to_string(), n)).collect()
    };
    Finished {
        run: None,
        at: None,
        counts: map(counts).into_iter().collect(),
        took_ms: 1,
        exit: 0,
        status: RunStatus::Complete.into(),
        deficiencies: map(deficiencies).into_iter().collect(),
        viability: Viability::Ran.into(),
        viability_reason: None,
    }
}

#[test]
fn test_progress_goes_to_stderr() {
    let prepared = Document {
        event: Some(Event::Prepared(Prepared {
            run: None,
            at: None,
            program: "target/debug/deps/calc-1".to_string(),
            baseline_ms: 40,
            prepared_ms: 90,
            tests: Some(3),
            selection: Selection::RecordedWithFailures.into(),
            failures: Some(FailedTests {
                failed_tests: vec!["test_flaky".to_string()],
            }),
            reason: None,
        })),
    };
    let (out, err) = render(&prepared, Listed::Decided, None);
    assert!(out.is_empty());
    assert_eq!(
        err,
        [
            "cherenkov: target/debug/deps/calc-1: prepared in 90 ms, baseline 40 ms; 3 tests; \
          each mutant runs the tests that call it; these failed recording and run every mutant: test_flaky"
        ]
    );
    let done = Document {
        event: Some(Event::Finished(finished(
            &[("killed", 2), ("not-called", 1)],
            &[],
        ))),
    };
    assert_eq!(
        render(&done, Listed::Decided, Some(&started("rust", 3))).1,
        ["rust: 3 mutants; killed 2, not-called 1"]
    );
}

#[test]
fn test_text_writes_each_document_as_it_comes() {
    let mut text = Text::new(Vec::new(), Vec::new(), Listed::Decided, false);
    text.document(&mutant(Verdict::Killed, |d| d.tier = Some(Tier::P.into())));
    let written = String::from_utf8(text.out.clone()).unwrap();
    assert!(written.starts_with("0123456789abcdef "), "{written}");
}

/// Documents recorded by a sink.
#[derive(Default, Clone)]
struct Kept(std::sync::Arc<std::sync::Mutex<Vec<Document>>>);

impl Sink for Kept {
    fn document(&mut self, doc: &Document) {
        self.0.lock().unwrap().push(doc.clone());
    }
}

/// A log that can be read after the sink is dropped.
#[derive(Default, Clone)]
struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A mutant of `verdict` not run, for `reason` and its code.
fn refused(verdict: Verdict, reason: &str, code: &str) -> Document {
    mutant(verdict, |d| {
        d.reason = Some(reason.to_string());
        d.reason_code = Some(code.to_string());
    })
}

#[test]
fn test_the_run_s_finish_counts_the_mutants_it_could_not_run_by_reason() {
    let log = Log::default();
    let kept = Kept::default();
    {
        let mut sink = Deficiencies::new(kept.clone(), Some(log.clone()));
        let reason =
            "the evaluator cannot apply the mutant: Can not force return from an inlined function.";
        sink.document(&refused(Verdict::Unsupported, reason, "inlined"));
        sink.document(&refused(Verdict::Unsupported, "x", "inlined"));
        sink.document(&refused(Verdict::Unsupported, "y", "other"));
        sink.document(&mutant(Verdict::Killed, |_| {}));
        sink.document(&refused(Verdict::Unviable, "z", "no-default"));
        sink.document(&Document {
            event: Some(Event::Finished(finished(&[("unsupported", 3)], &[]))),
        });
    }
    let docs = kept.0.lock().unwrap();
    let Some(Event::Finished(finished)) = &docs.last().unwrap().event else {
        panic!("{docs:?}");
    };
    assert_eq!(
        finished.deficiencies,
        [("inlined".to_string(), 2), ("other".to_string(), 1)].into()
    );
    assert_eq!(docs.len(), 6, "every document goes on");
    // The log has one line for each mutant not run, with its reason.
    let lines: Vec<serde_json::Value> = String::from_utf8(log.0.lock().unwrap().clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["reason_code"], "inlined");
    assert_eq!(lines[0]["file"], "src/lib.rs");
    assert_eq!(lines[0]["line"], 4);
    assert_eq!(lines[0]["column"], 5);
    assert_eq!(lines[0]["mutated"], "-");
    assert!(lines[0]["reason"].as_str().unwrap().contains("inlined"));
}

#[test]
fn test_the_finish_says_the_exit_code_its_status_maps_to() {
    for (status, exit) in [(RunStatus::Complete, 0), (RunStatus::Failed, 32)] {
        let kept = Kept::default();
        let mut sink = Deficiencies::new(kept.clone(), None::<Log>);
        let mut done = finished(&[], &[]);
        done.status = status.into();
        sink.document(&Document {
            event: Some(Event::Finished(done)),
        });
        let docs = kept.0.lock().unwrap();
        let Some(Event::Finished(told)) = &docs[0].event else {
            panic!("{docs:?}");
        };
        assert_eq!(told.exit, exit, "{status:?}");
        assert_eq!(exit_code(status), exit);
    }
}

#[test]
fn test_the_text_summary_names_the_reasons_accepted() {
    let doc = Document {
        event: Some(Event::Finished(finished(
            &[("killed", 4), ("unsupported", 3)],
            &[("inlined", 2), ("other", 1)],
        ))),
    };
    let (_, err) = render(&doc, Listed::Decided, Some(&started("rust", 7)));
    assert_eq!(
        err,
        ["rust: 7 mutants; killed 4, unsupported 3; not run, accepted: inlined 2, other 1"]
    );
}

mod printing {
    use std::sync::{Arc, Mutex};

    use angzarr_embedded::angzarr_router::hpb::ProjectRequest;
    use angzarr_embedded::markup::pack_message;
    use angzarr_embedded::v1::{Cover, EventBook, EventPage, Uuid, event_page};
    use cherenkov_run_domain::{ProgramFailed, RUN_DOMAIN, RunStarted};

    use super::*;

    fn page(sequence: u64, event: angzarr_embedded::Any) -> EventPage {
        EventPage {
            sequence,
            body: Some(event_page::Body::Event(event)),
            meta: None,
        }
    }

    fn request(root: Option<Uuid>, pages: Vec<EventPage>) -> ProjectRequest {
        ProjectRequest {
            events: Some(EventBook {
                cover: Some(Cover {
                    domain: RUN_DOMAIN.to_string(),
                    root,
                    edition: None,
                }),
                pages,
                next_sequence: 0,
                snapshot: None,
            }),
        }
    }

    fn started() -> angzarr_embedded::Any {
        pack_message(&RunStarted::default())
    }

    fn failed() -> angzarr_embedded::Any {
        pack_message(&ProgramFailed {
            program: None,
            reason: "no debugger".to_string(),
            why: None,
            output_tail: None,
        })
    }

    #[tokio::test]
    async fn test_each_page_handed_is_printed_as_its_documents_in_order() {
        let kept = Kept::default();
        let output = printing(Box::new(kept.clone()), crate::error::test_catalog());
        let run = Uuid::from_bytes([3; 16]);
        output
            .dispatch(&request(
                Some(run.clone()),
                vec![page(0, started()), page(1, failed())],
            ))
            .await
            .unwrap();
        let docs = kept.0.lock().unwrap();
        let events: Vec<&str> = docs
            .iter()
            .map(|d| match d.event {
                Some(Event::Started(_)) => "started",
                Some(Event::Failed(_)) => "failed",
                _ => "other",
            })
            .collect();
        assert_eq!(events, ["started", "failed"]);
        // Each names the run it was handed under.
        let Some(Event::Started(first)) = &docs[0].event else {
            panic!("{docs:?}");
        };
        assert_eq!(first.run, Some(run));
    }

    #[tokio::test]
    async fn test_a_stream_with_no_root_or_a_book_with_no_cover_prints_nothing() {
        let kept = Kept::default();
        let output = printing(Box::new(kept.clone()), crate::error::test_catalog());
        output
            .dispatch(&request(None, vec![page(0, started())]))
            .await
            .unwrap();
        output
            .dispatch(&ProjectRequest { events: None })
            .await
            .unwrap();
        assert!(kept.0.lock().unwrap().is_empty());
    }

    #[test]
    fn test_the_output_is_named() {
        let output = printing(Box::new(Kept::default()), crate::error::test_catalog());
        assert_eq!(output.name(), OUTPUT);
    }

    /// Documents kept by a sink that can be shared.
    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<Vec<Document>>>);

    impl Sink for Kept {
        fn document(&mut self, doc: &Document) {
            self.0.lock().unwrap().push(doc.clone());
        }
    }
}

mod verdict_file {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use cherenkov_run_application::verdicts::VerdictFile;
    use cherenkov_run_wire::output::VerdictLine;
    use coded_diagnostic::Diagnostic;

    use super::*;

    /// A directory of this test's own, gone with it.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let dir =
                std::env::temp_dir().join(format!("cherenkov-verdicts-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn line(id: &str, verdict: Verdict) -> VerdictLine {
        VerdictLine {
            id: id.to_string(),
            verdict: verdict.into(),
            file: "src/lib.rs".to_string(),
            line: 4,
            column: 5,
            function: None,
            operator: "aor".to_string(),
            original: "+".to_string(),
            mutated: Some("-".to_string()),
            killed_by: vec!["t".to_string()],
            origin: Origin::Unspecified.into(),
        }
    }

    #[test]
    fn test_the_file_holds_one_json_line_for_each_mutant_and_replaces_what_was_there() {
        let scratch = Scratch::new();
        let path = scratch.0.join(".cherenkov").join("verdicts.jsonl");
        let file = JsonVerdictFile::new(path.clone());
        file.write(&[line("a", Verdict::Killed), line("b", Verdict::Survived)])
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with(r#"{"id":"a","verdict":"killed","file":"src/lib.rs""#));
        assert!(lines[1].contains(r#""verdict":"survived""#));
        assert!(text.ends_with('\n'));
        // Written again, it is replaced, and the same lines are the same bytes.
        file.write(&[line("a", Verdict::Killed)]).unwrap();
        let again = std::fs::read_to_string(&path).unwrap();
        assert_eq!(again.lines().count(), 1);
        file.write(&[line("a", Verdict::Killed)]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), again);
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(left.len(), 1, "no temporary file is left behind");
    }

    #[test]
    fn test_a_file_that_cannot_be_written_is_a_report_naming_the_path() {
        let scratch = Scratch::new();
        let blocker = scratch.0.join("file");
        std::fs::write(&blocker, "x").unwrap();
        // Its parent is a file.
        let file = JsonVerdictFile::new(blocker.join("verdicts.jsonl"));
        let error = file.write(&[]).unwrap_err();
        assert_eq!(error.code(), "cherenkov-cli-unreadable");
        assert!(error.to_string().contains("verdicts.jsonl"), "{error}");
    }
}

/// A sink that keeps what it is given.
#[derive(Clone, Default)]
struct Gathered(std::sync::Arc<Mutex<Vec<Document>>>);

impl Sink for Gathered {
    fn document(&mut self, doc: &Document) {
        self.0.lock().unwrap().push(doc.clone());
    }
}

#[derive(Clone, Default)]
struct Note(std::sync::Arc<Mutex<Vec<u8>>>);

impl Write for Note {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Notices said in `format` into `note`.
fn says(format: Format, note: &Note) -> Say {
    let catalog = presentation::Catalog::en_us(&[crate::error::EN_US]).unwrap();
    Say::to(format, std::sync::Arc::new(catalog), note.clone())
}

/// A decided mutant of `verdict` with the id `id`.
fn mutant_named(verdict: Verdict, id: &str) -> Document {
    mutant(verdict, |d| d.mutant.as_mut().unwrap().id = id.to_string())
}

/// The ids of the diff's own mutants.
fn own(ids: &[&str]) -> std::collections::BTreeSet<String> {
    ids.iter().map(|s| (*s).to_string()).collect()
}

/// Four mutants (`k` killed, `x` not called by an expansion, `m` not called
/// on the diff's own lines, `s` survived), then the run's end.
fn feed(sink: &mut dyn Sink) {
    sink.document(&mutant_named(Verdict::Killed, "k"));
    sink.document(&mutant_named(Verdict::NotCalled, "x"));
    sink.document(&mutant_named(Verdict::NotCalled, "m"));
    sink.document(&mutant_named(Verdict::Survived, "s"));
    sink.document(&Document {
        event: Some(Event::Finished(finished(
            &[("killed", 1), ("not-called", 2), ("survived", 1)],
            &[],
        ))),
    });
}

fn ids_of(kept: &Gathered) -> Vec<String> {
    kept.0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|d| match &d.event {
            Some(Event::Decided(d)) => Some(d.mutant.as_ref().unwrap().id.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn test_an_in_diff_run_lists_the_not_called_mutant_of_the_diffs_own_lines_and_not_the_expansions() {
    let kept = Gathered::default();
    let mut sink = InDiff::new(
        Box::new(kept.clone()),
        says(Format::Json, &Note::default()),
        own(&["k", "m", "s"]),
    );
    feed(&mut sink);
    assert_eq!(ids_of(&kept), ["k", "m", "s"]);
    let docs = kept.0.lock().unwrap();
    let Some(Event::Finished(done)) = &docs.last().unwrap().event else {
        panic!("no run.finished");
    };
    assert_eq!(done.counts.get("not-called"), Some(&2));
}

#[test]
fn test_a_text_in_diff_run_says_who_judged_changed_test_mutants_and_how_many_were_not_listed() {
    let note = Note::default();
    let mut sink = InDiff::new(
        Box::new(Gathered::default()),
        says(Format::Text, &note),
        own(&["m"]),
    );
    feed(&mut sink);
    let text = String::from_utf8(note.0.lock().unwrap().clone()).unwrap();
    assert!(
        text.contains("1 not-called mutants of the changed tests' expansion not listed"),
        "{text}"
    );
    assert!(
        text.contains("changed-test mutants are judged by the changed tests alone"),
        "{text}"
    );
}

#[test]
fn test_a_json_in_diff_run_writes_no_note() {
    let note = Note::default();
    let mut sink = InDiff::new(
        Box::new(Gathered::default()),
        says(Format::Json, &note),
        own(&[]),
    );
    feed(&mut sink);
    assert!(note.0.lock().unwrap().is_empty());
}

/// A directory of one test's verdict files.
fn verdict_file_dir() -> test_dir::TestDir {
    test_dir::TestDir::new("cherenkov-vf")
}

#[test]
fn test_the_verdict_file_directory_of_a_test_that_panics_is_removed() {
    let mut path = None;
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dir = verdict_file_dir();
        path = Some(dir.to_path_buf());
        panic!("the test fails");
    }));
    assert!(ended.is_err());
    assert!(!path.unwrap().exists(), "the directory outlived its test");
}

#[test]
fn test_the_verdict_file_of_an_in_diff_run_keeps_the_diffs_own_not_called_line_and_drops_the_expansions()
 {
    let dir = verdict_file_dir();
    let line = |id: &str, verdict: Verdict| VerdictLine {
        id: id.to_string(),
        verdict: verdict.into(),
        ..VerdictLine::default()
    };
    let lines = [
        line("a", Verdict::Killed),
        line("b", Verdict::NotCalled),
        line("c", Verdict::NotCalled),
        line("d", Verdict::Survived),
    ];
    let all = dir.join("all.jsonl");
    JsonVerdictFile::new(all.clone()).write(&lines).unwrap();
    assert_eq!(std::fs::read_to_string(&all).unwrap().lines().count(), 4);
    let some = dir.join("some.jsonl");
    JsonVerdictFile::new(some.clone())
        .without_expansions_not_called(own(&["a", "c", "d"]))
        .write(&lines)
        .unwrap();
    let text = std::fs::read_to_string(&some).unwrap();
    assert_eq!(text.lines().count(), 3, "{text}");
    assert!(!text.contains("\"b\""), "{text}");
    assert!(text.contains("\"c\""), "{text}");
}

fn started_with(skipped: &[&str]) -> Document {
    Document {
        event: Some(Event::Started(Started {
            root: "/w".into(),
            skipped_tests: skipped.iter().map(|s| (*s).to_string()).collect(),
            ..Started::default()
        })),
    }
}

fn started_skips(kept: &Gathered) -> Vec<Vec<String>> {
    kept.0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|d| match &d.event {
            Some(Event::Started(s)) => Some(s.skipped_tests.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn test_run_started_carries_the_tests_left_out_of_judging() {
    let kept = Gathered::default();
    let mut sink = SkippedTests::new(
        Box::new(kept.clone()),
        vec!["bus::slow".into(), "bus::tail".into()],
    );
    sink.document(&started_with(&[]));
    sink.document(&mutant(Verdict::Killed, |_| {}));
    assert_eq!(started_skips(&kept), [["bus::slow", "bus::tail"]]);
    assert_eq!(kept.0.lock().unwrap().len(), 2, "other documents pass on");
}

#[test]
fn test_run_started_carries_an_empty_list_when_no_test_is_left_out() {
    let kept = Gathered::default();
    let mut sink = SkippedTests::new(Box::new(kept.clone()), Vec::new());
    sink.document(&started_with(&[]));
    assert_eq!(started_skips(&kept), [Vec::<String>::new()]);
}

#[test]
fn test_run_started_under_json_says_skipped_tests() {
    let kept = Gathered::default();
    let mut sink = SkippedTests::new(Box::new(kept.clone()), vec!["a".into()]);
    sink.document(&started_with(&[]));
    let text = serde_json::to_string(&kept.0.lock().unwrap()[0]).unwrap();
    assert!(text.contains(r#""skipped_tests":["a"]"#), "{text}");
}

/// The origin of the decided or planned document `doc`.
fn origin_of(doc: &Document) -> Origin {
    match &doc.event {
        Some(Event::Decided(d)) => d.origin(),
        Some(Event::Planned(p)) => p.origin(),
        other => panic!("no mutant document: {other:?}"),
    }
}

fn planned_named(id: &str) -> Document {
    let mut mutant = planned("+", "-");
    mutant.id = id.to_string();
    Document {
        event: Some(Event::Planned(cherenkov_run_wire::output::Planned {
            mutant: Some(mutant),
            ..Default::default()
        })),
    }
}

fn origins_of(kept: &Gathered) -> Vec<Origin> {
    kept.0.lock().unwrap().iter().map(origin_of).collect()
}

#[test]
fn test_a_diff_run_marks_a_mutant_of_a_changed_line_diff_line_and_any_other_changed_test() {
    let kept = Gathered::default();
    let mut sink = Origins::new(Box::new(kept.clone()), Some(own(&["a", "b"])));
    sink.document(&mutant_named(Verdict::Killed, "a"));
    sink.document(&mutant_named(Verdict::NotCalled, "x"));
    sink.document(&planned_named("b"));
    sink.document(&planned_named("y"));
    assert_eq!(
        origins_of(&kept),
        [
            Origin::DiffLine,
            Origin::ChangedTest,
            Origin::DiffLine,
            Origin::ChangedTest
        ]
    );
}

#[test]
fn test_a_run_with_no_diff_marks_every_mutant_selection_and_passes_other_documents_on() {
    let kept = Gathered::default();
    let mut sink = Origins::new(Box::new(kept.clone()), None);
    sink.document(&started_with(&[]));
    sink.document(&mutant_named(Verdict::Survived, "a"));
    sink.document(&planned_named("b"));
    let docs = kept.0.lock().unwrap();
    assert_eq!(docs.len(), 3);
    assert_eq!(origin_of(&docs[1]), Origin::Selection);
    assert_eq!(origin_of(&docs[2]), Origin::Selection);
}

#[test]
fn test_the_origin_is_in_the_json_of_a_decided_mutant() {
    let kept = Gathered::default();
    let mut sink = Origins::new(Box::new(kept.clone()), Some(own(&[])));
    sink.document(&mutant_named(Verdict::Killed, "a"));
    let text = serde_json::to_string(&kept.0.lock().unwrap()[0]).unwrap();
    assert!(text.contains(r#""origin":"changed-test""#), "{text}");
}

fn finished_doc(counts: &[(&str, u32)]) -> Document {
    Document {
        event: Some(Event::Finished(finished(counts, &[]))),
    }
}

fn viability_of(kept: &Gathered) -> Vec<(Viability, Option<String>)> {
    kept.0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|d| match &d.event {
            Some(Event::Finished(f)) => Some((f.viability(), f.viability_reason.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn test_run_finished_says_whether_the_viability_check_ran_and_why_not_when_it_did_not() {
    let kept = Gathered::default();
    let mut sink = ViabilityCheck::new(
        Box::new(kept.clone()),
        Viability::Skipped,
        Some("cherenkov-exec-dap-toolchain-baseline-unchecked".to_string()),
    );
    sink.document(&mutant_named(Verdict::Killed, "a"));
    sink.document(&finished_doc(&[("killed", 1)]));
    assert_eq!(
        viability_of(&kept),
        [(
            Viability::Skipped,
            Some("cherenkov-exec-dap-toolchain-baseline-unchecked".to_string())
        )]
    );
    assert_eq!(kept.0.lock().unwrap().len(), 2);
}

#[test]
fn test_run_finished_of_a_check_that_ran_has_no_reason() {
    let kept = Gathered::default();
    let mut sink = ViabilityCheck::new(Box::new(kept.clone()), Viability::Ran, None);
    sink.document(&finished_doc(&[]));
    assert_eq!(viability_of(&kept), [(Viability::Ran, None)]);
    let text = serde_json::to_string(&kept.0.lock().unwrap()[0]).unwrap();
    assert!(
        text.contains(r#""viability":"ran","viability_reason":null"#),
        "{text}"
    );
}

#[test]
fn test_the_text_line_of_a_mutant_names_an_origin_only_when_the_diff_gave_it() {
    let line =
        |origin: Origin| out(&mutant(Verdict::Survived, |d| d.origin = origin.into()))[0].clone();
    assert_eq!(
        line(Origin::Selection),
        "0123456789abcdef src/lib.rs:4:5 total aor survived"
    );
    assert_eq!(
        line(Origin::DiffLine),
        "0123456789abcdef src/lib.rs:4:5 total aor survived (diff-line)"
    );
    assert_eq!(
        line(Origin::ChangedTest),
        "0123456789abcdef src/lib.rs:4:5 total aor survived (changed-test)"
    );
}

#[test]
fn test_the_plan_listing_of_a_mutant_names_an_origin_only_when_the_diff_gave_it() {
    let mut doc = planned_named("0123456789abcdef");
    let Some(Event::Planned(p)) = &mut doc.event else {
        unreachable!()
    };
    p.origin = Origin::ChangedTest.into();
    assert_eq!(
        render(&doc, Listed::Planned, None).0,
        ["0123456789abcdef src/lib.rs:4:5 total aor in-place \"a - b\" (changed-test)"]
    );
}

#[test]
fn test_the_text_summary_says_a_viability_check_that_did_not_run() {
    let summary = |viability: Viability, reason: Option<&str>| {
        let f = Finished {
            viability: viability.into(),
            viability_reason: reason.map(String::from),
            ..finished(&[("killed", 1)], &[])
        };
        render(
            &Document {
                event: Some(Event::Finished(f)),
            },
            Listed::Decided,
            Some(&started("rust", 1)),
        )
        .1
        .remove(0)
    };
    assert_eq!(summary(Viability::Ran, None), "rust: 1 mutants; killed 1");
    assert_eq!(
        summary(Viability::Skipped, Some("some-code")),
        "rust: 1 mutants; killed 1; viability check skipped: some-code"
    );
    assert_eq!(
        summary(Viability::Disabled, None),
        "rust: 1 mutants; killed 1; viability check disabled"
    );
}

#[test]
fn test_the_verdict_file_gives_each_line_its_origin() {
    let dir = verdict_file_dir();
    let line = |id: &str| VerdictLine {
        id: id.to_string(),
        verdict: Verdict::Killed.into(),
        ..VerdictLine::default()
    };
    let lines = [line("a"), line("b")];
    let by_selection = dir.join("selection.jsonl");
    JsonVerdictFile::new(by_selection.clone())
        .write(&lines)
        .unwrap();
    let text = std::fs::read_to_string(&by_selection).unwrap();
    assert_eq!(text.matches(r#""origin":"selection""#).count(), 2, "{text}");
    let by_diff = dir.join("diff.jsonl");
    JsonVerdictFile::new(by_diff.clone())
        .without_expansions_not_called(own(&["a"]))
        .write(&lines)
        .unwrap();
    let rows: Vec<String> = std::fs::read_to_string(&by_diff)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert!(rows[0].contains(r#""origin":"diff-line""#), "{rows:?}");
    assert!(rows[1].contains(r#""origin":"changed-test""#), "{rows:?}");
}

/// A stream that keeps what was written and how many bytes had been written
/// at each flush: what a watcher of the stream could have seen, and when.
#[derive(Default, Clone)]
struct Watched(std::sync::Arc<std::sync::Mutex<(Vec<u8>, Vec<usize>)>>);

impl Write for Watched {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let mut seen = self.0.lock().unwrap();
        let written = seen.0.len();
        seen.1.push(written);
        Ok(())
    }
}

impl Watched {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().0.clone()).unwrap()
    }
    fn seen_at_flushes(&self) -> Vec<usize> {
        self.0.lock().unwrap().1.clone()
    }
}

#[test]
fn test_each_mutant_a_run_decides_is_one_dot_on_stderr_flushed_as_it_is_decided() {
    let err = Watched::default();
    let mut text = Text::new(Vec::new(), err.clone(), Listed::Decided, false);
    for verdict in [Verdict::Killed, Verdict::Survived, Verdict::NotCalled] {
        text.document(&mutant(verdict, |_| {}));
    }
    assert_eq!(err.text(), "...");
    // Each dot was out of the buffer before the next mutant was decided.
    let after_each_dot: Vec<usize> = err
        .seen_at_flushes()
        .into_iter()
        .filter(|n| *n > 0)
        .collect();
    assert_eq!(after_each_dot.first(), Some(&1));
    assert!(after_each_dot.contains(&2) && after_each_dot.contains(&3));
}

#[test]
fn test_the_dots_end_their_line_before_anything_else_is_said_on_stderr() {
    let err = Watched::default();
    let mut text = Text::new(Vec::new(), err.clone(), Listed::Decided, false);
    text.document(&mutant(Verdict::Killed, |_| {}));
    text.document(&mutant(Verdict::Survived, |_| {}));
    text.document(&Document {
        event: Some(Event::Finished(finished(
            &[("killed", 1), ("survived", 1)],
            &[],
        ))),
    });
    let said = err.text();
    assert!(said.starts_with("..\n"), "{said:?}");
    assert!(said.lines().count() == 2, "{said:?}");
}

#[test]
fn test_a_plan_prints_no_dots_and_a_mutant_keeps_its_line_on_stdout() {
    let (out, err) = (Watched::default(), Watched::default());
    let mut plan = Text::new(out.clone(), err.clone(), Listed::Planned, false);
    plan.document(&mutant(Verdict::Killed, |_| {}));
    assert_eq!(err.text(), "");
    let (out, err) = (Watched::default(), Watched::default());
    let mut run = Text::new(out.clone(), err.clone(), Listed::Decided, false);
    run.document(&mutant(Verdict::Killed, |_| {}));
    assert!(
        out.text().starts_with("0123456789abcdef "),
        "{}",
        out.text()
    );
    assert_eq!(err.text(), ".");
}

#[test]
fn test_no_dots_are_printed_when_stdout_is_a_terminal() {
    let (out, err) = (Watched::default(), Watched::default());
    let mut run = Text::new(out.clone(), err.clone(), Listed::Decided, true);
    run.document(&mutant(Verdict::Killed, |_| {}));
    assert!(
        out.text().starts_with("0123456789abcdef "),
        "{}",
        out.text()
    );
    assert_eq!(err.text(), "");
}

#[test]
fn test_a_run_dropped_with_dots_open_ends_their_line() {
    let err = Watched::default();
    let mut text = Text::new(Vec::new(), err.clone(), Listed::Decided, false);
    text.document(&mutant(Verdict::Killed, |_| {}));
    text.document(&mutant(Verdict::Survived, |_| {}));
    drop(text);
    assert_eq!(err.text(), "..\n");
}
