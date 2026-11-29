//! What `rustup` and `rustc` say, as the toolchain functions read it.
//!
//! The tools are the real `rustup` and its `rustc` proxy, steered to a fake
//! toolchain: rustup takes a toolchain that is a directory (`RUSTUP_TOOLCHAIN`
//! as a path, or `path` in a `rust-toolchain.toml`) and runs that directory's
//! `bin/rustc`. Nothing in the process's own environment changes, so the
//! tests run side by side, in the process a debugger judges.

#[path = "../../../../../test-support/fake_tool.rs"]
mod fake_tool;

use std::path::{Path, PathBuf};

use cherenkov_exec_dap::toolchain::{
    TestProgram, cargo_test_env, rustup_toolchain, rustup_toolchain_by,
};

/// A toolchain directory whose `rustc` is `script`.
fn fake_toolchain(tag: &str, script: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cherenkov-tools-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    fake_tool::install(&dir.join("bin/rustc"), script);
    dir
}

fn loader_path(toolchain: &Path) -> String {
    let program = TestProgram {
        binary: PathBuf::from("/t/target/debug/deps/calc-6a9d"),
        package_dir: PathBuf::from("/w/crates/calc"),
        env: Vec::new(),
    };
    let toolchain = toolchain.display().to_string();
    cargo_test_env(&program, Path::new("/bin/cargo"), Some(&toolchain))
        .into_iter()
        .find(|(n, _)| n == "LD_LIBRARY_PATH")
        .expect("the loader path is always set")
        .1
}

/// The loader path's directories before the caller's own (cargo's, then
/// the toolchain's libdir when rustc printed one).
fn ours(path: &str) -> String {
    let existing = std::env::var("LD_LIBRARY_PATH").ok();
    let ours = match existing.as_deref().filter(|e| !e.is_empty()) {
        Some(theirs) => path.strip_suffix(&format!(":{theirs}")).unwrap_or(path),
        None => path,
    };
    ours.to_string()
}

#[test]
fn test_the_loader_path_holds_the_libdir_rustc_prints_for_the_toolchain() {
    let toolchain = fake_toolchain(
        "says",
        "#!/bin/sh\n[ \"$1 $2\" = '--print target-libdir' ] || exit 2\necho /fake/lib\n",
    );
    assert_eq!(
        ours(&loader_path(&toolchain)),
        "/t/target/debug:/t/target/debug/deps:/fake/lib"
    );
}

#[test]
fn test_the_loader_path_leaves_out_what_a_failing_rustc_printed() {
    let toolchain = fake_toolchain("fails", "#!/bin/sh\necho /fake/lib\nexit 1\n");
    assert_eq!(
        ours(&loader_path(&toolchain)),
        "/t/target/debug:/t/target/debug/deps"
    );
}

#[test]
fn test_the_loader_path_leaves_out_a_libdir_rustc_did_not_print() {
    let toolchain = fake_toolchain("silent", "#!/bin/sh\nexit 0\n");
    assert_eq!(
        ours(&loader_path(&toolchain)),
        "/t/target/debug:/t/target/debug/deps"
    );
}

#[test]
fn test_rustup_toolchain_is_the_first_word_rustup_says_is_active_in_the_directory() {
    let dir = std::env::temp_dir();
    let said = std::process::Command::new("rustup")
        .args(["show", "active-toolchain"])
        .current_dir(&dir)
        .output();
    let expected = said.ok().filter(|o| o.status.success()).and_then(|o| {
        String::from_utf8_lossy(&o.stdout)
            .split_whitespace()
            .next()
            .map(String::from)
    });
    assert_eq!(rustup_toolchain(&dir), expected);
}

/// A `rustup` that is `script`, in a directory of its own.
fn fake_rustup(tag: &str, script: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cherenkov-rustup-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rustup");
    fake_tool::install(&path, script);
    path
}

#[test]
fn test_the_toolchain_is_what_a_succeeding_rustup_says_first() {
    let rustup = fake_rustup("says", "#!/bin/sh\necho 'nightly-x (default)'\n");
    assert_eq!(
        rustup_toolchain_by(&rustup, &std::env::temp_dir()).as_deref(),
        Some("nightly-x")
    );
}

#[test]
fn test_the_toolchain_is_none_when_rustup_fails_after_printing_a_name() {
    let rustup = fake_rustup("fails", "#!/bin/sh\necho 'stable-x (default)'\nexit 1\n");
    assert_eq!(rustup_toolchain_by(&rustup, &std::env::temp_dir()), None);
}

#[test]
fn test_the_toolchain_is_none_when_rustup_says_nothing() {
    let rustup = fake_rustup("silent", "#!/bin/sh\nexit 0\n");
    assert_eq!(rustup_toolchain_by(&rustup, &std::env::temp_dir()), None);
}
