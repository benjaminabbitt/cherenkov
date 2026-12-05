//! A Go baseline's `test2json` child ends with its run: no process of it is
//! left, running or defunct, when the baseline is over or the session
//! dropped. Its own test binary, so that no other test's child is counted.
//! Slow; needs `dlv` and `go`.

use std::path::PathBuf;
use std::time::Duration;

use cherenkov_exec_dap::delve::{DelveConfig, DelveExecutor, build_go_test_binary};
use cherenkov_exec_dap::isa::Isa;
use cherenkov_mutation::execution::{Patience, RawOutcome};
use cherenkov_run_ports::executor::MutantExecutor;
use test_dir::TestDir;

fn tool(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join(name))
                .find(|c| c.exists())
        })
        .or_else(|| {
            let home = PathBuf::from(std::env::var_os("HOME")?)
                .join("go/bin")
                .join(name);
            home.exists().then_some(home)
        })
        .unwrap_or_else(|| panic!("{name} not found"))
}

/// This process's children that are `test2json`, by `/proc`.
fn test2json_children() -> Vec<u32> {
    let me = std::process::id().to_string();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let dir = entry.ok()?.path();
            let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
            let (before, after) = stat.rsplit_once(") ")?;
            let comm = before.split_once(" (")?.1;
            let parent = after.split_whitespace().nth(1)?;
            (comm == "test2json" && parent == me)
                .then(|| dir.file_name()?.to_str()?.parse().ok())
                .flatten()
        })
        .collect()
}

#[test]
#[ignore = "slow: needs dlv and go"]
fn test_live_a_go_baseline_leaves_no_test2json_behind() {
    let dir = TestDir::new("cherenkov-go-reaped");
    std::fs::write(dir.join("go.mod"), "module reaped\n\ngo 1.26\n").unwrap();
    std::fs::write(
        dir.join("reaped_test.go"),
        "package reaped\n\nimport \"testing\"\n\nfunc TestA(t *testing.T) {}\nfunc TestB(t *testing.T) {}\n",
    )
    .unwrap();
    let binary = dir.join("reaped.test");
    build_go_test_binary(&tool("go"), dir.path(), &binary).unwrap();
    assert!(test2json_children().is_empty());
    let mut exec = DelveExecutor::new(
        DelveConfig {
            dlv: tool("dlv"),
            go: tool("go"),
            test_binary: binary,
            test_args: Vec::new(),
        },
        Isa::amd64(),
    );
    let observed = exec
        .baseline(Patience {
            per_test: Duration::from_secs(30),
        })
        .unwrap();
    assert!(
        matches!(observed.outcome, RawOutcome::Exited { code: 0, .. }),
        "{:?}",
        observed.outcome
    );
    assert_eq!(
        test2json_children(),
        Vec::<u32>::new(),
        "the baseline's test2json is still there once the baseline is over"
    );
    exec.close_session();
    drop(exec);
    assert_eq!(test2json_children(), Vec::<u32>::new());
}
