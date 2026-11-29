//! `cherenkov.toml` through the real binary: its `[build]` keys decide what
//! cargo builds (a feature-gated file's mutants are run only when a feature
//! is on), its environment reaches cargo, a key it does not know is refused,
//! and `--cargo-arg` is passed too. Slow where it runs mutants (gdb, cargo);
//! run with `just test-slow`.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

/// A crate whose second file is built only with the feature `extra` or the
/// cfg `gated` (what `RUSTFLAGS` can set), and the tests that call it.
const MANIFEST: &str = "[package]\nname = \"gated\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[features]\nextra = []\n\n[workspace]\n";
const LIB: &str = "pub fn base() -> i64 {\n    1\n}\n\n#[cfg(any(feature = \"extra\", gated))]\npub mod extra;\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn test_base_is_one() {\n        assert_eq!(super::base(), 1);\n    }\n\n    #[cfg(any(feature = \"extra\", gated))]\n    #[test]\n    fn test_extra_is_two() {\n        assert_eq!(super::extra::extra(), 2);\n    }\n}\n";
const EXTRA: &str = "pub fn extra() -> i64 {\n    2\n}\n";

fn project(name: &str, cherenkov_toml: Option<&str>) -> test_dir::TestDir {
    let dir = test_dir::TestDir::new(&format!("cherenkov-project-config-{name}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), MANIFEST).unwrap();
    std::fs::write(dir.join("src/lib.rs"), LIB).unwrap();
    std::fs::write(dir.join("src/extra.rs"), EXTRA).unwrap();
    if let Some(text) = cherenkov_toml {
        std::fs::write(dir.join("cherenkov.toml"), text).unwrap();
    }
    dir
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cherenkov"))
        .arg("run")
        .arg(dir)
        .args(["--ephemeral", "--format", "json"])
        .args(args)
        .output()
        .unwrap()
}

/// The files of the mutants of a JSON run that a test judged (a mutant of a
/// file cargo did not build is `unsupported`), sorted, once each.
fn decided_files(out: &Output) -> Vec<String> {
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut files: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|d| {
            d["event"] == "mutant.decided"
                && matches!(d["verdict"].as_str(), Some("killed" | "survived"))
        })
        .filter_map(|d| d["file"].as_str().map(String::from))
        .collect();
    files.sort();
    files.dedup();
    files
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_a_run_without_cherenkov_toml_builds_the_gated_file_out() {
    let dir = project("none", None);
    assert_eq!(decided_files(&run(dir.path(), &[])), ["src/lib.rs"]);
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_a_run_with_build_features_runs_the_mutants_of_the_feature_gated_file() {
    let dir = project(
        "features",
        Some("version = 1\n[build]\nfeatures = [\"extra\"]\n"),
    );
    assert_eq!(
        decided_files(&run(dir.path(), &[])),
        ["src/extra.rs", "src/lib.rs"]
    );
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_a_run_with_a_package_s_features_runs_the_mutants_of_the_feature_gated_file() {
    let dir = project(
        "package",
        Some("version = 1\n[build.package.gated]\nfeatures = [\"extra\"]\n"),
    );
    assert_eq!(
        decided_files(&run(dir.path(), &[])),
        ["src/extra.rs", "src/lib.rs"]
    );
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_a_run_with_build_env_has_cargo_see_it() {
    let dir = project(
        "env",
        Some("version = 1\n[build]\nenv = { RUSTFLAGS = \"--cfg gated\" }\n"),
    );
    assert_eq!(
        decided_files(&run(dir.path(), &[])),
        ["src/extra.rs", "src/lib.rs"]
    );
}

#[test]
#[ignore = "slow: needs gdb and cargo"]
fn test_a_cargo_arg_is_passed_beside_the_files_build_keys() {
    let dir = project(
        "arg",
        Some("version = 1\n[build]\nargs = [\"--offline\"]\n"),
    );
    assert_eq!(
        decided_files(&run(dir.path(), &["--cargo-arg", "--features=extra"])),
        ["src/extra.rs", "src/lib.rs"]
    );
}

#[test]
fn test_a_key_cherenkov_toml_does_not_know_is_refused_naming_it() {
    let dir = project(
        "unknown",
        Some("version = 1\n[build]\nfeatuers = [\"extra\"]\n"),
    );
    let out = run(dir.path(), &[]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(cli_support::Exit::REFUSED.code(false))),
        "{said}"
    );
    assert!(said.contains("featuers"), "{said}");
    assert!(said.contains("cherenkov.toml"), "{said}");
    assert!(out.stdout.is_empty());
}

#[test]
fn test_a_version_newer_than_this_build_reads_is_refused() {
    let dir = project("newer", Some("version = 2\n"));
    let out = run(dir.path(), &[]);
    assert_eq!(
        out.status.code(),
        Some(i32::from(cli_support::Exit::REFUSED.code(false))),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
