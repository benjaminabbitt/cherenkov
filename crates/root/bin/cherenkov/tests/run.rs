//! `cherenkov run` on the fixtures under GDB and Delve gives the
//! hand-labelled verdicts, as JSON Lines events or as text, in completion
//! order. Slow; run with `just test-slow`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cli_support::Exit;

use serde_json::Value;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures")
}

fn dlv() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap()).join("go/bin/dlv")
}

/// `cherenkov run dir args`, which must succeed. The run is kept in memory
/// unless `args` name a `--store`: the tests that run one fixture at once
/// must not share its store.
fn run(dir: &Path, args: &[&str]) -> Output {
    let kept = match args.contains(&"--store") {
        true => None,
        false => Some("--ephemeral"),
    };
    let out = Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .arg("run")
        .arg(dir)
        .args(args)
        .args(kept)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// `stdout` read by `jq` one line at a time: each line must be one JSON
/// document. Returns what `filter` makes of the documents, one per line.
fn jq_lines(stdout: &[u8], filter: &str) -> Vec<String> {
    use std::io::Write;
    let mut jq = Command::new("jq")
        .args(["-R", "-r", &format!("fromjson | {filter}")])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("jq on PATH");
    jq.stdin.take().unwrap().write_all(stdout).unwrap();
    let out = jq.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "a line is not one JSON document: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

/// Every event of a JSON run's stdout.
fn documents(stdout: &[u8]) -> Vec<Value> {
    String::from_utf8(stdout.to_vec())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{l}: {e}")))
        .collect()
}

/// The decided mutants of a JSON run that a test called, in the
/// hand-labelled verdict files' `site verdict [tier]` form, sorted.
fn decided_lines(stdout: &[u8]) -> Vec<String> {
    let mut lines = jq_lines(
        stdout,
        r#"select(.event == "mutant.decided" and .verdict != "not-called")
           | "\(.file):\(.line):\(.column) \(.function // "-") \(.operator) \(.verdict)\(if .tier then " " + .tier else "" end)""#,
    );
    lines.sort();
    lines
}

/// The decided mutants of a text run that a test called, without their
/// ids, sorted.
fn text_lines(stdout: &[u8]) -> Vec<String> {
    let mut lines: Vec<String> = String::from_utf8(stdout.to_vec())
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with(' ') && !l.ends_with(" not-called"))
        .map(|l| l.split_once(' ').unwrap().1.to_string())
        .collect();
    lines.sort();
    lines
}

fn sorted_lines(path: PathBuf) -> Vec<String> {
    let mut lines: Vec<String> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    lines.sort();
    lines
}

/// The decided mutants of a JSON run.
fn decided(stdout: &[u8]) -> Vec<Value> {
    documents(stdout)
        .into_iter()
        .filter(|d| d["event"] == "mutant.decided")
        .collect()
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_gives_the_rust_fixture_s_hand_labelled_verdicts_as_json_lines() {
    let out = run(&fixtures().join("rust"), &["--operators", "breadth"]);
    assert_eq!(
        decided_lines(&out.stdout),
        sorted_lines(fixtures().join("rust/expected-verdicts.txt"))
    );
    let events = jq_lines(&out.stdout, ".event");
    assert_eq!(events.first().map(String::as_str), Some("run.started"));
    assert_eq!(events.last().map(String::as_str), Some("run.finished"));
    let finished = documents(&out.stdout).pop().unwrap();
    assert_eq!(
        (finished["status"].clone(), finished["exit"].clone()),
        ("complete".into(), 0.into())
    );
}

/// A mutant's verdict is a fact about the mutant, not about how busy the
/// machine was: the same corpus run twice decides every mutant the same way,
/// each by the same tier. Slow (two runs of the fixture), outside `just
/// check`; run it under load to mean something (`just test-determinism`).
#[test]
#[ignore = "slow: needs gdb and cargo; two runs of the rust fixture"]
fn test_run_twice_decides_every_mutant_of_the_rust_fixture_the_same_way() {
    let first = run(&fixtures().join("rust"), &["--operators", "breadth"]);
    let second = run(&fixtures().join("rust"), &["--operators", "breadth"]);
    let (a, b) = (decided_lines(&first.stdout), decided_lines(&second.stdout));
    assert!(!a.is_empty(), "the fixture decided no mutant");
    let differing: Vec<String> = a
        .iter()
        .filter(|l| !b.contains(l))
        .map(|l| format!("first only: {l}"))
        .chain(
            b.iter()
                .filter(|l| !a.contains(l))
                .map(|l| format!("second only: {l}")),
        )
        .collect();
    assert!(
        differing.is_empty(),
        "verdicts differ between identical runs:\n{}",
        differing.join("\n")
    );
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_as_text_gives_the_rust_fixture_s_hand_labelled_verdicts() {
    let out = run(
        &fixtures().join("rust"),
        &["--operators", "breadth", "--format", "text"],
    );
    assert_eq!(
        text_lines(&out.stdout),
        sorted_lines(fixtures().join("rust/expected-verdicts.txt"))
    );
}

#[test]
#[ignore = "slow: needs dlv and go"]
fn test_run_gives_the_go_fixture_s_hand_labelled_verdicts_as_json_lines() {
    let out = run(&fixtures().join("go"), &["--dlv", dlv().to_str().unwrap()]);
    assert_eq!(
        decided_lines(&out.stdout),
        sorted_lines(fixtures().join("go/expected-verdicts.txt"))
    );
}

#[test]
fn test_run_of_a_language_with_no_executor_decides_each_mutant_unsupported_for_it() {
    let out = Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .args(["run", fixtures().join("python").to_str().unwrap()])
        .args(["--format", "json", "--ephemeral"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let decided = decided(&out.stdout);
    assert_eq!(decided.len(), 12, "every planned mutant is decided");
    for mutant in decided {
        assert_eq!(mutant["verdict"], "unsupported", "{mutant}");
        assert_eq!(mutant["reason_code"], "no-executor", "{mutant}");
    }
}

#[test]
fn test_run_of_a_directory_with_no_mutants_and_no_project_file_is_refused_with_a_message() {
    let empty = test_dir::TestDir::new("cherenkov-run-empty");
    let out = Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .args(["run", empty.to_str().unwrap(), "--format", "text"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(i32::from(Exit::REFUSED.code(false))),
        "declined"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no go.mod or Cargo.toml"), "{stderr}");
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_with_a_selected_test_runs_only_that_test() {
    // Only test_total runs: total's mutants are killed as before; every
    // other function's mutants are not called (the selected test never
    // calls them), never "survived", which would blame the test.
    let out = run(
        &fixtures().join("rust"),
        &["--operators", "breadth", "--test", "test_total"],
    );
    let called: Vec<(String, String)> = decided(&out.stdout)
        .iter()
        .filter(|d| d["verdict"] != "not-called")
        .map(|d| {
            (
                d["function"].as_str().unwrap().to_string(),
                d["verdict"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(called.iter().all(|(f, _)| f == "total"), "{called:?}");
    let mut total: Vec<&str> = called.iter().map(|(_, v)| v.as_str()).collect();
    total.sort();
    assert_eq!(total, ["killed", "killed", "survived"]);
}

/// `first`'s body-default mutant of the Rust fixture, in a JSON run.
fn first_body_default(stdout: &[u8]) -> Value {
    decided(stdout)
        .into_iter()
        .find(|d| d["function"] == "first" && d["operator"] == "body-default")
        .expect("the fixture plans first's body-default mutant")
}

/// The tests that killed `mutant`, by name.
fn killers(mutant: &Value) -> Vec<String> {
    mutant["killed_by"]
        .as_array()
        .map(|all| {
            all.iter()
                .map(|k| k["test"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_with_a_skipped_test_never_lets_that_test_judge_a_mutant() {
    // test_first alone kills first's body-default mutant (trustless-cattle).
    let dir = fixtures().join("rust");
    let judged = run(&dir, &["--format", "json", "--operators", "breadth"]);
    let by = first_body_default(&judged.stdout);
    assert_eq!(by["verdict"], "killed", "the companion run: {by}");
    assert_eq!(killers(&by), ["test_first"], "the companion run: {by}");

    let out = run(
        &dir,
        &[
            "--format",
            "json",
            "--operators",
            "breadth",
            "--skip-test",
            "test_first",
        ],
    );
    let started = documents(&out.stdout)
        .into_iter()
        .find(|d| d["event"] == "run.started")
        .expect("run.started");
    assert_eq!(started["skipped_tests"], serde_json::json!(["test_first"]));
    let skipped = first_body_default(&out.stdout);
    assert!(
        !killers(&skipped).contains(&"test_first".to_string()),
        "the skipped test judged: {skipped}"
    );
    assert_ne!(skipped["verdict"], "killed", "{skipped}");
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_reports_what_killed_each_mutant() {
    // total's aor mutant (`a + b` -> `a - b`) gives -1 where test_total
    // expects 5: the report shows the change, the test, the assertion's
    // place, and both values. total has another aor mutant (`a * b`), and
    // decisions are printed in completion order (docs/output-events.md), so
    // the one meant is picked by what it changes, never by its place.
    let dir = fixtures().join("rust");
    let out = run(&dir, &["--test", "test_total"]);
    let aors: Vec<Value> = decided(&out.stdout)
        .into_iter()
        .filter(|d| d["function"] == "total" && d["operator"] == "aor")
        .collect();
    assert!(
        aors.iter().any(|d| d["mutated"] == "*"),
        "the sibling the order could put first: {aors:?}"
    );
    let aor = aors.into_iter().find(|d| d["mutated"] == "-").unwrap();
    assert_eq!(
        (aor["original"].clone(), aor["mutated"].clone()),
        ("+".into(), "-".into())
    );
    assert_eq!(aor["killed_by"][0]["test"], "test_total");
    assert_eq!(aor["killed_by"][0]["location"], "tests/calc.rs:5:5");
    assert_eq!(
        (
            aor["killed_by"][0]["got"].clone(),
            aor["killed_by"][0]["expected"].clone()
        ),
        ("-1".into(), "5".into())
    );
    let text = run(&dir, &["--test", "test_total", "--format", "text"]);
    let stdout = String::from_utf8(text.stdout).unwrap();
    assert!(
        stdout.contains("\n  killed by test_total at tests/calc.rs:5:5: got -1, expected 5\n"),
        "{stdout}"
    );
}

#[test]
#[ignore = "slow: needs dlv and go"]
fn test_run_reports_what_killed_a_go_mutant() {
    // Total's aor mutant (`a + b` -> `a - b`) fails TestTotal, whose
    // `t.Fatal("Total")` is at calc_test.go:7: Go has no got/expected.
    let out = run(&fixtures().join("go"), &["--dlv", dlv().to_str().unwrap()]);
    let aor = decided(&out.stdout)
        .into_iter()
        .find(|d| d["function"] == "Total" && d["operator"] == "aor")
        .unwrap();
    assert_eq!(aor["verdict"], "killed");
    assert_eq!(aor["killed_by"][0]["test"], "TestTotal");
    assert_eq!(aor["killed_by"][0]["location"], "calc_test.go:7");
    assert_eq!(aor["killed_by"][0]["message"], "Total");
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_mutates_only_code_the_tests_call_never_the_tests() {
    // `called` is driven by the test; `never_called` is not; the test file
    // (a `#[cfg(test)]` module in its own file) and its helper are tests.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/rust-driven");
    let out = run(&dir, &[]);
    let decided = decided(&out.stdout);
    let called: Vec<&Value> = decided
        .iter()
        .filter(|d| d["verdict"] != "not-called")
        .collect();
    assert!(!called.is_empty());
    assert!(
        decided.iter().all(|d| d["file"] == "src/lib.rs"),
        "{decided:?}"
    );
    assert!(
        called.iter().all(|d| matches!(
            d["function"].as_str(),
            Some("called" | "compute" | "table" | "bump")
        )),
        "{called:?}"
    );
    // `compute` runs once, for the test that checks nothing; the test that
    // checks reads the kept value. Every test counts as calling it, so its
    // mutants are killed, never "survived".
    let compute: Vec<&Value> = called
        .iter()
        .copied()
        .filter(|d| d["function"] == "compute")
        .collect();
    assert!(
        !compute.is_empty() && compute.iter().all(|d| d["verdict"] == "killed"),
        "{compute:?}"
    );
    assert!(decided.iter().any(|d| d["verdict"] == "not-called"));
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_reports_how_long_each_mutant_and_each_program_took() {
    // Where a run's time goes (killed, survived, unreached, timed out) is
    // measured per mutant, and per test program: its baseline, and
    // recording which tests call what.
    let out = run(&fixtures().join("rust"), &[]);
    let docs = documents(&out.stdout);
    assert!(
        docs.iter()
            .filter(|d| d["event"] == "mutant.decided")
            .all(|d| d["took_ms"].is_u64())
    );
    let prepared: Vec<&Value> = docs
        .iter()
        .filter(|d| d["event"] == "program.prepared")
        .collect();
    assert!(!prepared.is_empty());
    for p in &prepared {
        assert!(
            p["prepared_ms"].is_u64() && p["baseline_ms"].is_u64(),
            "{p}"
        );
        assert!(p["tests"].is_u64(), "counted: {p}");
        assert_eq!(p["selection"], "recorded", "{p}");
    }
    // The fixture's library has no tests; its integration tests have.
    assert!(
        prepared.iter().any(|p| p["tests"].as_u64() > Some(0)),
        "{prepared:?}"
    );
    // As text, each mutant's time is beneath its line.
    let text = run(&fixtures().join("rust"), &["--format", "text"]);
    let stdout = String::from_utf8(text.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with(' ') {
            continue;
        }
        let details = lines[i + 1..].iter().take_while(|l| l.starts_with(' '));
        assert!(
            details
                .into_iter()
                .any(|l| l.starts_with("  took ") && l.ends_with(" ms")),
            "no time for {line}"
        );
    }
    let stderr = String::from_utf8_lossy(&text.stderr);
    assert!(
        stderr
            .lines()
            .any(|l| l.contains(": prepared in ") && l.contains(" ms, baseline ")),
        "{stderr}"
    );
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_decides_mutants_no_test_executes_without_running_them() {
    // `bump`'s test never takes the branch: the `+=` there is never
    // executed. The recording sees that, so no run is spent learning it.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/rust-driven");
    let out = run(&dir, &["--operators", "cargo-mutants"]);
    let decided = decided(&out.stdout);
    let unreached: Vec<&Value> = decided
        .iter()
        .filter(|d| d["verdict"] == "not-reached")
        .collect();
    assert!(unreached.is_empty(), "{unreached:?}");
    let finished = documents(&out.stdout).pop().unwrap();
    assert!(
        finished["counts"]["not-called"]
            .as_u64()
            .is_some_and(|n| n > 0),
        "the unexecuted mutants are counted: {finished}"
    );
}

/// The multi-package fixture workspace (a standalone one, apart from
/// `fixtures/`, which the plan tests walk as a mixed tree).
fn workspace_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/rust-workspace")
}

/// A path for a diff of this test alone.
fn unique_diff(tag: &str) -> test_dir::TestFile {
    test_dir::TestFile::new(&format!("cherenkov-{tag}"), "change.diff")
}

/// `cherenkov run` on the fixture workspace, one run at a time: they share
/// its target directory and the viability check's scratch copy in it.
fn run_workspace(args: &[&str]) -> Output {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    run(&workspace_fixture(), args)
}

/// A diff that changes `double`'s body line (line 4) in the fixture
/// workspace's `core` package and nothing else.
fn core_diff() -> test_dir::TestFile {
    let path = unique_diff("core");
    std::fs::write(
        &path,
        "--- a/crates/root/bin/cherenkov/fixtures/rust-workspace/core/src/lib.rs\n\
         +++ b/crates/root/bin/cherenkov/fixtures/rust-workspace/core/src/lib.rs\n\
         @@ -3,3 +3,3 @@\n pub fn double(x: i32) -> i32 {\n-    x + x\n+    x * 2\n }\n",
    )
    .unwrap();
    path
}

/// The test programs a text run prepared (stderr's `prepared in` lines),
/// by the package they belong to (`ws_core`, `ws_util`, `ws_app`).
fn prepared_packages(stderr: &[u8]) -> Vec<String> {
    let mut found: Vec<String> = String::from_utf8_lossy(stderr)
        .lines()
        .filter(|l| l.contains(": prepared in "))
        .flat_map(|l| {
            ["ws_core", "ws_util", "ws_app"]
                .into_iter()
                .filter(|p| l.contains(p))
        })
        .map(String::from)
        .collect();
    found.sort();
    found
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_of_a_diff_in_one_package_prepares_only_that_package_s_programs() {
    let diff = core_diff();
    let out = run_workspace(&["--format", "text", "--in-diff", diff.to_str().unwrap()]);
    assert_eq!(prepared_packages(&out.stderr), ["ws_core"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    for phase in [
        "build",
        "viability check",
        "preparation and recording",
        "mutants",
    ] {
        assert!(
            stderr.contains(&format!("phase {phase}: ")),
            "{phase}: {stderr}"
        );
    }
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_of_a_diff_with_test_workspace_prepares_every_package_s_programs() {
    let diff = core_diff();
    let out = run_workspace(&[
        "--format",
        "text",
        "--in-diff",
        diff.to_str().unwrap(),
        "--test-workspace",
        "true",
    ]);
    assert_eq!(
        prepared_packages(&out.stderr),
        ["ws_app", "ws_core", "ws_util"]
    );
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_of_a_diff_with_test_package_judges_by_that_package_s_tests_alone() {
    let diff = core_diff();
    let out = run_workspace(&[
        "--format",
        "text",
        "--in-diff",
        diff.to_str().unwrap(),
        "--test-package",
        "ws-app",
    ]);
    assert_eq!(prepared_packages(&out.stderr), ["ws_app"]);
}

/// A diff that changes `app`'s test `test_run_doubles_an_even_number` only
/// (its body line, line 13).
fn app_test_diff() -> test_dir::TestFile {
    let path = unique_diff("app");
    std::fs::write(
        &path,
        "--- a/crates/root/bin/cherenkov/fixtures/rust-workspace/app/src/lib.rs\n\
         +++ b/crates/root/bin/cherenkov/fixtures/rust-workspace/app/src/lib.rs\n\
         @@ -12,3 +12,3 @@\n fn test_run_doubles_an_even_number() {\n-        assert_eq!(run(4), 7);\n+        assert_eq!(run(4), 8);\n     }\n",
    )
    .unwrap();
    path
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_of_a_changed_test_runs_the_mutants_it_calls_with_that_test_alone() {
    let diff = app_test_diff();
    let out = run_workspace(&["--format", "json", "--in-diff", diff.to_str().unwrap()]);
    let called: std::collections::BTreeSet<String> = decided(&out.stdout)
        .iter()
        .map(|d| d["function"].as_str().unwrap().to_string())
        .collect();
    // The changed test calls run, is_even and double. `triple` and `id_of`
    // are in packages the test's package reaches, but no changed test calls
    // them: they are not planned, not decided, not counted.
    assert_eq!(
        called,
        ["double", "is_even", "run"].map(String::from).into()
    );
    let planned: std::collections::BTreeSet<String> = documents(&out.stdout)
        .iter()
        .filter(|d| d["event"] == "mutant.planned")
        .map(|d| d["function"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(planned, called, "the run's size is what the tests reach");
    let finished = finished_of(&out.stdout);
    assert!(finished["counts"].get("not-called").is_none(), "{finished}");
    assert!(
        finished["counts"]
            .as_object()
            .unwrap()
            .values()
            .map(|n| n.as_u64().unwrap())
            .sum::<u64>()
            == planned_count(&out.stdout),
        "{finished}"
    );
    let stderr = documents(&out.stdout)
        .iter()
        .filter(|d| d["event"] == "program.prepared")
        .count();
    assert_eq!(stderr, 1, "only app's program is prepared");
}

/// A diff that changes `id_of`'s body (line 16 of core).
fn id_diff() -> test_dir::TestFile {
    let path = unique_diff("id");
    std::fs::write(
        &path,
        "--- a/crates/root/bin/cherenkov/fixtures/rust-workspace/core/src/lib.rs\n\
         +++ b/crates/root/bin/cherenkov/fixtures/rust-workspace/core/src/lib.rs\n\
         @@ -15,3 +15,3 @@\n pub fn id_of(x: i32) -> Id {\n-    Id(x + 0)\n+    Id(x)\n }\n",
    )
    .unwrap();
    path
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_of_a_diff_has_rustc_reject_the_mutant_it_cannot_compile_and_writes_a_verdict_file() {
    let diff = id_diff();
    let verdicts = test_dir::TestFile::new("cherenkov-verdicts", "verdicts.jsonl");
    let out = run_workspace(&[
        "--format",
        "text",
        "--in-diff",
        diff.to_str().unwrap(),
        "--verdicts",
        verdicts.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(" id_of "), "{stdout}");
    assert!(
        stdout.contains("unviable"),
        "rustc rejects `Default::default()` of Id: {stdout}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("1 of "),
        "the viability check found it: {stderr}"
    );
    assert!(
        stderr.contains("changed-test mutants are judged by the changed tests alone"),
        "{stderr}"
    );
    let written = std::fs::read_to_string(&verdicts).unwrap();
    assert!(
        written.contains("\"id_of\"") || written.contains("id_of"),
        "{written}"
    );
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_a_run_killed_with_sigkill_is_carried_on_and_ends_as_an_uninterrupted_run_does() {
    use std::io::{BufRead, BufReader};
    let dir = fixtures().join("rust");
    let scratch = test_dir::TestDir::new("cherenkov-kill");
    let store = scratch.join("runs.sqlite");
    let store_arg = store.to_str().unwrap();

    // The first process is killed as soon as it has decided a mutant a test
    // called, with the rest owed.
    let mut child = Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .arg("run")
        .arg(&dir)
        .args([
            "--store",
            store_arg,
            "--jobs",
            "1",
            "--operators",
            "breadth",
            "--format",
            "json",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut seen = Vec::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let doc: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let called = doc["event"] == "mutant.decided" && doc["verdict"] != "not-called";
        assert_ne!(
            doc["event"], "run.finished",
            "the run ended before it was killed"
        );
        seen.push(doc);
        if called {
            break;
        }
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!seen.is_empty());

    let resumed = run(
        &dir,
        &[
            "--store",
            store_arg,
            "--jobs",
            "1",
            "--operators",
            "breadth",
        ],
    );
    let docs = documents(&resumed.stdout);
    assert_eq!(docs.first().unwrap()["event"], "run.started");
    assert_eq!(docs.first().unwrap()["run"], seen[0]["run"], "the same run");
    assert_eq!(docs.last().unwrap()["status"], "complete");
    assert_eq!(
        decided_lines(&resumed.stdout),
        sorted_lines(fixtures().join("rust/expected-verdicts.txt"))
    );
    let ids: Vec<&str> = docs
        .iter()
        .filter(|d| d["event"] == "mutant.decided")
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    let mut once = ids.clone();
    once.sort();
    once.dedup();
    assert_eq!(ids.len(), once.len(), "each mutant is decided once");

    // A run after that one is a new run: the first finished.
    let after = run(
        &dir,
        &[
            "--store",
            store_arg,
            "--jobs",
            "1",
            "--operators",
            "breadth",
        ],
    );
    assert_ne!(documents(&after.stdout)[0]["run"], seen[0]["run"]);
}

/// A copy of the rust fixture in a git repository of its own, with one more
/// test that writes `written-by-test.txt` relative to its cwd, as a mutant of
/// path-building code makes a test do.
fn writing_checkout(tag: &str) -> test_dir::TestDir {
    let dir = test_dir::TestDir::new(tag);
    let source = fixtures().join("rust");
    let copied = Command::new("cp")
        .arg("-r")
        .arg(source.join("Cargo.toml"))
        .arg(source.join("src"))
        .arg(source.join("tests"))
        .arg(dir.path())
        .status()
        .unwrap();
    assert!(copied.success());
    std::fs::write(dir.join(".gitignore"), "target\nCargo.lock\n").unwrap();
    std::fs::write(
        dir.join("tests/writes.rs"),
        "#[test]\nfn test_writes_a_marker() {\n    std::fs::write(\"written-by-test.txt\", \"x\").unwrap();\n}\n",
    )
    .unwrap();
    let init = Command::new("git")
        .arg("init")
        .arg("--quiet")
        .arg(dir.path())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .status()
        .unwrap();
    assert!(init.success());
    dir
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_a_run_names_the_file_a_test_wrote_in_the_checkout_and_leaves_it() {
    let dir = writing_checkout("cherenkov-checkout-writes");
    let out = run(dir.path(), &["--operators", "breadth", "--format", "text"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let said = stderr
        .lines()
        .find(|l| l.contains("wrote to the checkout"))
        .unwrap_or_else(|| panic!("no checkout notice: {stderr}"));
    assert!(said.contains("written-by-test.txt"), "{said}");
    assert!(!said.contains("tests/writes.rs"), "{said}");
    assert!(dir.join("written-by-test.txt").is_file(), "the file stays");
}

/// `cherenkov run` on the Rust fixture as a child of `client`'s jobserver,
/// with `--jobs 4`.
fn run_under(client: &jobserver::Client) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cherenkov"));
    command.arg("run").arg(fixtures().join("rust")).args([
        "--operators",
        "breadth",
        "--jobs",
        "4",
        "--ephemeral",
    ]);
    client.configure(&mut command);
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// A workspace of a crate with a procedural-macro dependency (a member, so
/// that nothing is fetched and the viability check's copy holds it) whose `never_called` returns a type with no
/// `Default`, and a test that never calls it.
fn uncalled_unviable_crate(tag: &str) -> test_dir::TestDir {
    let dir = test_dir::TestDir::new(&format!("cherenkov-{tag}"));
    let write = |path: &str, text: &str| {
        let at = dir.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    };
    write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"pm\", \"fx\"]\nresolver = \"2\"\n",
    );
    write(
        "pm/Cargo.toml",
        "[package]\nname = \"pm\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\nproc-macro = true\n",
    );
    write(
        "pm/src/lib.rs",
        "#[proc_macro]\npub fn id(i: proc_macro::TokenStream) -> proc_macro::TokenStream { i }\n",
    );
    write(
        "fx/Cargo.toml",
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dev-dependencies]\npm = { path = \"../pm\" }\n",
    );
    write(
        "fx/src/lib.rs",
        "pub struct Plain { pub n: u32 }\npub fn add(a: u32, b: u32) -> u32 { a + b }\npub fn never_called() -> Plain { Plain { n: 1 } }\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn test_add() {\n        assert_eq!(super::add(1, 2), 3);\n    }\n}\n",
    );
    dir
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_under_a_jobserver_has_its_verdicts_and_gives_every_token_back() {
    for spare in [0, 2] {
        let client = jobserver::Client::new(spare).unwrap();
        let out = run_under(&client);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(said.contains("share a make jobserver"), "{spare}: {said}");
        assert_eq!(
            decided_lines(&out.stdout),
            sorted_lines(fixtures().join("rust/expected-verdicts.txt")),
            "{spare} spare tokens"
        );
        assert_eq!(client.available().unwrap(), spare, "tokens given back");
    }
}

/// `cherenkov run` on the Rust fixture under no jobserver, with the shared
/// jobserver's directory under `runtime` (`XDG_RUNTIME_DIR`).
fn run_alone(runtime: &Path) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .arg("run")
        .arg(fixtures().join("rust"))
        .args(["--operators", "breadth", "--jobs", "4", "--ephemeral"])
        .env_remove("CARGO_MAKEFLAGS")
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS")
        .env("XDG_RUNTIME_DIR", runtime)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_under_no_jobserver_joins_the_shared_one_and_has_its_verdicts() {
    let runtime = test_dir::TestDir::new("cherenkov-shared-run");
    let out = run_alone(&runtime);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("share the machine's jobserver"), "{said}");
    assert!(runtime.join("cherenkov/jobserver/fifo").exists());
    assert_eq!(
        decided_lines(&out.stdout),
        sorted_lines(fixtures().join("rust/expected-verdicts.txt"))
    );
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_under_an_inherited_jobserver_does_not_join_the_shared_one() {
    let runtime = test_dir::TestDir::new("cherenkov-shared-inherited");
    let client = jobserver::Client::new(2).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_cherenkov"));
    command
        .arg("run")
        .arg(fixtures().join("rust"))
        .args(["--operators", "breadth", "--jobs", "4", "--ephemeral"])
        .env("XDG_RUNTIME_DIR", &*runtime);
    client.configure(&mut command);
    let out = command.output().unwrap();
    assert!(out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("share a make jobserver"), "{said}");
    assert!(!said.contains("machine's jobserver"), "{said}");
    assert!(
        !runtime.join("cherenkov").exists(),
        "no shared directory made"
    );
}

/// `cherenkov run` on the mixed fixture with the tools' own search path
/// emptied: what is missing is said, and nothing runs.
fn run_without_tools(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .arg("run")
        .arg(fixtures().join("mixed"))
        .args(args)
        .args(["--ephemeral", "--format", "text"])
        .env("PATH", "/nonexistent")
        .env("HOME", "/nonexistent")
        .output()
        .unwrap()
}

#[test]
fn test_run_of_a_mixed_directory_needs_the_go_tools_unless_the_files_left_out_go() {
    let both = run_without_tools(&[]);
    assert!(!both.status.success());
    let said = String::from_utf8_lossy(&both.stderr);
    assert!(
        said.contains("dlv"),
        "Go is planned, so dlv is needed: {said}"
    );
    let rust_only = run_without_tools(&["-f", "src/**/*.rs"]);
    let said = String::from_utf8_lossy(&rust_only.stderr);
    assert!(
        !said.contains("dlv") && said.contains("gdb"),
        "Go is left out, so only the Rust tools are asked for: {said}"
    );
}

#[test]
#[ignore = "slow: needs gdb, cargo, dlv and go"]
fn test_run_of_the_mixed_fixture_gives_both_languages_hand_labelled_verdicts_in_one_run() {
    let out = run(
        &fixtures().join("mixed"),
        &["--operators", "breadth", "--dlv", dlv().to_str().unwrap()],
    );
    assert_eq!(
        decided_lines(&out.stdout),
        sorted_lines(fixtures().join("mixed/expected-verdicts.txt"))
    );
    let documents = documents(&out.stdout);
    let count = |event: &str| documents.iter().filter(|d| d["event"] == event).count();
    assert_eq!((count("run.started"), count("run.finished")), (1, 1));
    let started = documents
        .iter()
        .find(|d| d["event"] == "run.started")
        .unwrap();
    let languages: Vec<&str> = started["operators"]
        .as_array()
        .unwrap()
        .iter()
        .map(|set| set["language"].as_str().unwrap())
        .collect();
    assert_eq!(languages, ["go", "rust"]);
    let finished = documents.last().unwrap();
    assert_eq!(finished["status"], "complete");
    let counted: u64 = finished["counts"]
        .as_object()
        .unwrap()
        .values()
        .map(|n| n.as_u64().unwrap())
        .sum();
    assert_eq!(counted, 28, "the two fixtures' mutants, counted once");
    // A Go mutant is never held to the Rust build's reasons.
    for mutant in decided(&out.stdout) {
        assert_ne!(mutant["reason_code"], "not-in-build", "{mutant}");
    }
}

#[test]
#[ignore = "slow: needs gdb, cargo, dlv and go"]
fn test_run_of_the_mixed_fixture_with_one_worker_has_the_same_verdicts_as_with_several() {
    let dlv = dlv();
    let verdicts = |jobs: &str| {
        let out = run(
            &fixtures().join("mixed"),
            &[
                "--operators",
                "breadth",
                "--dlv",
                dlv.to_str().unwrap(),
                "--jobs",
                jobs,
            ],
        );
        decided_lines(&out.stdout)
    };
    assert_eq!(verdicts("1"), verdicts("3"));
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_decides_a_mutant_rustc_rejects_unviable_though_no_test_calls_its_function() {
    let dir = uncalled_unviable_crate("uncalled-unviable");
    let out = Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .arg("run")
        .arg(dir.join("fx"))
        .args(["--ephemeral", "--format", "json"])
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let default_body: Vec<Value> = decided(&out.stdout)
        .into_iter()
        .filter(|d| d["function"] == "never_called" && d["verdict"] == "unviable")
        .collect();
    assert!(
        !default_body.is_empty(),
        "no unviable mutant of never_called: {:?}",
        decided(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("viability-skipped"), "{stderr}");
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_checks_viability_with_cargo_target_dir_set_and_says_each_notice_on_one_line() {
    let dir = uncalled_unviable_crate("viability-shared-target");
    let target = test_dir::TestDir::new("cherenkov-viability-shared-target-dir");
    let out = Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .arg("run")
        .arg(dir.join("fx"))
        .args(["--ephemeral", "--format", "json"])
        .env("CARGO_TARGET_DIR", &*target)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("viability-skipped"), "{stderr}");
    let notices: Vec<Value> = stderr
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not one document: {l}: {e}")))
        .collect();
    assert!(
        notices
            .iter()
            .any(|n| n["code"] == "cherenkov-cli-notice-viability"),
        "{stderr}"
    );
}

/// `decided`'s origin of each mutant, by function.
fn origins_by_function(stdout: &[u8]) -> std::collections::BTreeMap<String, String> {
    decided(stdout)
        .iter()
        .map(|d| {
            (
                d["function"].as_str().unwrap().to_string(),
                d["origin"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// How many mutants a run planned.
fn planned_count(stdout: &[u8]) -> u64 {
    documents(stdout)
        .iter()
        .filter(|d| d["event"] == "mutant.planned")
        .count() as u64
}

/// The `run.finished` document of a run.
fn finished_of(stdout: &[u8]) -> Value {
    documents(stdout)
        .into_iter()
        .find(|d| d["event"] == "run.finished")
        .unwrap()
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_of_a_diff_and_a_changed_test_gives_each_mutant_the_origin_that_put_it_in_the_run() {
    // `double`'s line is changed, and so is the test that calls `run`,
    // `is_even` and `double`.
    let diff = unique_diff("origins");
    std::fs::write(
        &diff,
        format!(
            "{}{}",
            std::fs::read_to_string(core_diff()).unwrap(),
            std::fs::read_to_string(app_test_diff()).unwrap()
        ),
    )
    .unwrap();
    let verdicts = test_dir::TestFile::new("cherenkov-origins", "verdicts.jsonl");
    let out = run_workspace(&[
        "--format",
        "json",
        "--in-diff",
        diff.to_str().unwrap(),
        "--verdicts",
        verdicts.to_str().unwrap(),
    ]);
    let origins = origins_by_function(&out.stdout);
    assert_eq!(origins["double"], "diff-line");
    assert_eq!(origins["run"], "changed-test");
    assert_eq!(origins["is_even"], "changed-test");
    let rows: Vec<Value> = std::fs::read_to_string(&verdicts)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(!rows.is_empty());
    for row in &rows {
        let function = row["function"].as_str().unwrap();
        assert_eq!(row["origin"], origins[function], "{row}");
    }
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_of_a_selection_marks_each_mutant_selection_and_the_check_ran() {
    let dir = uncalled_unviable_crate("origin-selection");
    let out = run(&dir.join("fx"), &["--format", "json"]);
    assert!(out.status.success());
    let origins = origins_by_function(&out.stdout);
    assert!(!origins.is_empty());
    assert!(origins.values().all(|o| o == "selection"), "{origins:?}");
    let finished = finished_of(&out.stdout);
    assert_eq!(finished["viability"], "ran", "{finished}");
    assert_eq!(finished["viability_reason"], Value::Null);
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_without_the_viability_check_says_it_is_disabled() {
    let dir = uncalled_unviable_crate("viability-disabled");
    let out = run(
        &dir.join("fx"),
        &["--format", "json", "--no-viability-check"],
    );
    assert!(out.status.success());
    assert_eq!(finished_of(&out.stdout)["viability"], "disabled");
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_run_of_a_workspace_with_a_path_dependency_outside_it_says_the_viability_check_ran() {
    // A path dependency outside the workspace: the check's scratch copy of
    // the workspace does not hold it, so its manifests name it by absolute path.
    let dir = test_dir::TestDir::new("cherenkov-viability-skipped");
    let write = |path: &str, text: &str| {
        let at = dir.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    };
    write(
        "ext/Cargo.toml",
        "[package]\nname = \"ext\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write("ext/src/lib.rs", "pub fn one() -> u32 { 1 }\n");
    write(
        "ws/Cargo.toml",
        "[workspace]\nmembers = [\"fx\"]\nresolver = \"2\"\n",
    );
    write(
        "ws/fx/Cargo.toml",
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\next = { path = \"../../ext\" }\n",
    );
    write(
        "ws/fx/src/lib.rs",
        "pub fn add(a: u32, b: u32) -> u32 { a + b + ext::one() - 1 }\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn test_add() {\n        assert_eq!(super::add(1, 2), 3);\n    }\n}\n",
    );
    let out = run(&dir.join("ws/fx"), &["--format", "json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("viability-skipped"), "{stderr}");
    let finished = finished_of(&out.stdout);
    assert_eq!(finished["viability"], "ran", "{finished}");
    assert_eq!(finished["viability_reason"], Value::Null);
}
