//! The race of a fake tool a test writes and a product call executes,
//! forced: a second process holds the script open for writing, as a
//! sibling thread's forked child does between `fork` and `exec`.

#[path = "../../../../../test-support/fake_tool.rs"]
mod fake_tool;

use cherenkov_exec_dap::toolchain::workspace_packages;
use coded_diagnostic::Diagnostic;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};

const SCRIPT: &str = "#!/bin/sh\necho '{\"workspace_root\":\"/w\",\"packages\":[]}'\n";

/// A process that holds `path` open for writing until it is killed.
fn holder_of(path: &Path) -> Child {
    let mut file = std::fs::File::create(path).unwrap();
    file.write_all(SCRIPT.as_bytes()).unwrap();
    Command::new("sleep")
        .arg("60")
        .stdout(Stdio::from(file))
        .spawn()
        .unwrap()
}

#[test]
fn test_a_script_another_process_holds_open_for_writing_is_a_spawn_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_dir::TestDir::new("cherenkov-fake-race-plain");
    let cargo = dir.join("cargo");
    let mut holder = holder_of(&cargo);
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();

    let error = workspace_packages(&cargo, Path::new("/")).unwrap_err();

    holder.kill().unwrap();
    holder.wait().unwrap();
    assert_eq!(error.code(), "cherenkov-exec-dap-toolchain-spawn");
    assert!(error.to_string().contains("Text file busy"), "{error}");
}

#[test]
fn test_installing_a_fake_tool_waits_for_a_holder_of_its_write_descriptor() {
    let dir = test_dir::TestDir::new("cherenkov-fake-race-install");
    let cargo = dir.join("cargo");
    let mut holder = holder_of(&cargo);
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        holder.kill().unwrap();
        holder.wait().unwrap();
    });

    fake_tool::install(&cargo, SCRIPT);
    let found = workspace_packages(&cargo, Path::new("/"));
    release.join().unwrap();

    assert!(found.unwrap().is_empty());
}
