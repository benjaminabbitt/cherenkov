use super::*;
use coded_diagnostic::Diagnostic;
use std::time::{Duration, Instant};

fn done(test: &str, failed: bool) -> Option<Completed> {
    Some(Completed {
        test: test.to_string(),
        failed,
    })
}

#[test]
fn test_a_terminal_event_of_a_named_test_is_one_completion() {
    let line = |action: &str| {
        format!(
            r#"{{"Time":"2026-12-05T00:00:00Z","Action":"{action}","Package":"x","Test":"TestA","Elapsed":0.01}}"#
        )
    };
    assert_eq!(completed_of(&line("pass")), done("TestA", false));
    assert_eq!(completed_of(&line("skip")), done("TestA", false));
    assert_eq!(completed_of(&line("fail")), done("TestA", true));
}

#[test]
fn test_anything_else_is_no_completion() {
    for line in [
        r#"{"Action":"run","Test":"TestA"}"#,
        r#"{"Action":"output","Test":"TestA","Output":"ok\n"}"#,
        r#"{"Action":"pass","Package":"x"}"#,
        r#"{"Action":"pass","Test":""}"#,
        r#"{"Action":"fail"}"#,
        r#"{"Test":"TestA"}"#,
        r#"{"Action":7,"Test":"TestA"}"#,
        r#"["pass","TestA"]"#,
        "--- PASS: TestA (0.00s)",
        "",
        "{not json",
    ] {
        assert_eq!(completed_of(line), None, "{line:?}");
    }
}

#[test]
fn test_fields_this_reads_not_are_tolerated_whatever_they_hold() {
    let line = r#"{"Action":"pass","Test":"TestA/sub","Extra":{"deep":[1,2,{"x":null}]},"Elapsed":"soon"}"#;
    assert_eq!(completed_of(line), done("TestA/sub", false));
}

/// A tool that answers each line fed to it with a passed test of that name,
/// and one that is no tool.
fn fake_tool(dir: &Path) -> PathBuf {
    let path = dir.join("test2json");
    std::fs::write(
        &path,
        "#!/bin/sh\nwhile read -r line; do printf '{\"Action\":\"%s\",\"Test\":\"%s\"}\\n' \"${line%% *}\" \"${line#* }\"; done\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cherenkov-t2j-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let by = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < by, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn test_lines_fed_come_back_as_events_counted_with_the_failures_named() {
    let tool = fake_tool(&scratch("feed"));
    let t2j = Test2Json::start(&tool).unwrap();
    let seen = t2j.seen();
    t2j.feed("pass TestA\nfail TestB\n");
    t2j.feed("skip TestC\n");
    until("three completions", || seen.completed() == 3);
    assert_eq!(seen.failed(), ["TestB"]);
}

#[test]
fn test_finishing_reads_what_was_fed_to_the_end_and_reaps_the_child() {
    let tool = fake_tool(&scratch("reap"));
    let t2j = Test2Json::start(&tool).unwrap();
    let seen = t2j.seen();
    let pid = t2j.pid();
    t2j.feed("pass TestA\npass TestB\n");
    t2j.finish();
    assert_eq!(seen.completed(), 2, "finish reads the events to their end");
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "test2json {pid} was not reaped"
    );
    t2j.finish();
}

#[test]
fn test_dropping_it_reaps_the_child_too() {
    let tool = fake_tool(&scratch("drop"));
    let t2j = Test2Json::start(&tool).unwrap();
    let pid = t2j.pid();
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    drop(t2j);
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn test_a_toolchain_without_test2json_is_a_typed_error_naming_it() {
    let dir = scratch("missing");
    let go = dir.join("go");
    std::fs::write(
        &go,
        format!("#!/bin/sh\necho {}/no-such-dir\n", dir.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
    let err = tool_of(&go).unwrap_err();
    assert_eq!(err.code(), "cherenkov-exec-dap-session-no-test2json");
    let found = scratch("present");
    let tool = fake_tool(&found);
    std::fs::write(&go, format!("#!/bin/sh\necho {}\n", found.display())).unwrap();
    assert_eq!(tool_of(&go).unwrap(), tool);
}

#[test]
fn test_a_go_env_that_fails_carries_its_own_cause_not_a_missing_file() {
    let dir = scratch("goenv-fails");
    let go = dir.join("go");
    std::fs::write(
        &go,
        "#!/bin/sh\necho 'go: cannot find GOROOT' >&2\nexit 3\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
    let err = tool_of(&go).unwrap_err();
    assert_eq!(err.code(), "cherenkov-exec-dap-session-go-env");
    let said = err.to_string();
    assert!(said.contains("cannot find GOROOT"), "{said}");
    assert!(!said.contains("is not a file"), "{said}");
}
