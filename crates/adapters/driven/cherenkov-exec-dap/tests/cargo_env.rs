//! The environment `cherenkov.toml` names (`[build] env`) reaches every
//! cargo call that builds or checks: the build of the test programs, the
//! check of the source files, and the viability check. A fake cargo records
//! the environment it was called with.

#[path = "../../../../../test-support/fake_tool.rs"]
mod fake_tool;

use std::path::{Path, PathBuf};

use cherenkov_exec_dap::toolchain::{
    CargoBuild, build_rust_test_programs_of, rust_code_files_with,
};
use cherenkov_exec_dap::viability::{Candidate, check};
use cherenkov_mutation::id::MutantId;
use test_dir::TestDir;

/// A cargo that answers `metadata`, and for any other call appends its
/// whole environment (one `NAME=value` per line, then a `--` line) to
/// `env.log` and succeeds with no output.
fn recording_cargo(dir: &Path) -> PathBuf {
    let path = dir.join("cargo");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = metadata ] && {{ echo '{{\"workspace_root\":\"{root}\",\"packages\":[]}}'; exit 0; }}\nenv >> '{root}/env.log'\necho '--' >> '{root}/env.log'\nexit 0\n",
        root = dir.display()
    );
    fake_tool::install(&path, &script);
    path
}

fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// The environments each call recorded, as lines.
fn recorded(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("env.log"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn test_the_build_of_the_test_programs_gets_the_named_environment() {
    let dir = TestDir::new("cargo-env-build");
    let cargo = recording_cargo(dir.path());
    let named = env(&[("CHERENKOV_BUILD_ENV_PROBE", "from-the-file")]);
    build_rust_test_programs_of(
        &cargo,
        dir.path(),
        &CargoBuild {
            args: &[],
            env: &named,
        },
        &[],
        &mut |_| {},
    )
    .unwrap();
    assert!(recorded(dir.path()).contains(&"CHERENKOV_BUILD_ENV_PROBE=from-the-file".to_string()));
}

#[test]
fn test_the_named_environment_beats_the_debug_profile_defaults_of_the_build() {
    let dir = TestDir::new("cargo-env-profile");
    let cargo = recording_cargo(dir.path());
    let named = env(&[("CARGO_PROFILE_TEST_DEBUG", "1")]);
    build_rust_test_programs_of(
        &cargo,
        dir.path(),
        &CargoBuild {
            args: &[],
            env: &named,
        },
        &[],
        &mut |_| {},
    )
    .unwrap();
    let seen = recorded(dir.path());
    assert!(
        seen.contains(&"CARGO_PROFILE_TEST_DEBUG=1".to_string()),
        "{seen:?}"
    );
    assert!(
        !seen.contains(&"CARGO_PROFILE_TEST_DEBUG=2".to_string()),
        "{seen:?}"
    );
}

#[test]
fn test_the_check_of_the_source_files_gets_the_named_environment() {
    let dir = TestDir::new("cargo-env-files");
    let cargo = recording_cargo(dir.path());
    let named = env(&[("CHERENKOV_BUILD_ENV_PROBE", "from-the-file")]);
    rust_code_files_with(
        &cargo,
        dir.path(),
        &CargoBuild {
            args: &[],
            env: &named,
        },
        &mut |_| {},
    )
    .unwrap();
    assert!(recorded(dir.path()).contains(&"CHERENKOV_BUILD_ENV_PROBE=from-the-file".to_string()));
}

fn candidate() -> Candidate {
    Candidate {
        id: MutantId("m".into()),
        file: PathBuf::from("lib.rs"),
        start: 20,
        end: 23,
        with: "{ 0 }".into(),
    }
}

fn checked_with(tag: &str, named: &[(String, String)]) -> Vec<String> {
    let dir = TestDir::new(tag);
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    std::fs::write(root.join("lib.rs"), "pub fn f() -> u32 { 1 }\n").unwrap();
    let bin = TestDir::new(tag);
    let cargo = recording_cargo(bin.path());
    let build = CargoBuild {
        args: &[],
        env: named,
    };
    check(
        &cargo,
        &root,
        &root,
        &build,
        &[candidate()],
        &mut |_| {},
        &mut |_| {},
    )
    .unwrap();
    recorded(bin.path())
}

#[test]
fn test_the_viability_check_gets_the_named_environment() {
    let seen = checked_with(
        "cargo-env-viability",
        &env(&[("CHERENKOV_BUILD_ENV_PROBE", "from-the-file")]),
    );
    assert!(
        seen.contains(&"CHERENKOV_BUILD_ENV_PROBE=from-the-file".to_string()),
        "{seen:?}"
    );
}

#[test]
fn test_the_viability_check_adds_its_lint_cap_to_the_named_rustflags() {
    let seen = checked_with(
        "cargo-env-rustflags",
        &env(&[("RUSTFLAGS", "-C debuginfo=2")]),
    );
    assert!(
        seen.contains(&"RUSTFLAGS=-C debuginfo=2 --cap-lints=warn".to_string()),
        "{seen:?}"
    );
}
