//! Building test programs with the language's own toolchain, in its usual
//! output location (cargo's `target/`, or a scratch path for `go test -c`).

use std::path::{Path, PathBuf};
use std::process::Command;

use cherenkov_run_ports::executor::ExecError;

use crate::error::Toolchain;
use crate::progress::{Compiling, NOTICE_INTERVAL, output_streaming};
use serde_json::Value;

/// Build a Go package's test binary without optimization or inlining, so
/// code generation is regular enough for tier P.
pub fn build_go_test_binary(go: &Path, package_dir: &Path, out: &Path) -> Result<(), ExecError> {
    let output = Command::new(go)
        .args(["test", "-c", "-gcflags=all=-N -l", "-o"])
        .arg(out)
        .current_dir(package_dir)
        .output()
        .map_err(|e| {
            ExecError::of(&Toolchain::Spawn {
                tool: go.display().to_string(),
                detail: e.to_string(),
            })
        })?;
    if !output.status.success() {
        return Err(ExecError::of(&Toolchain::Failed {
            tool: "go test -c".to_string(),
            dir: package_dir.display().to_string(),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        }));
    }
    Ok(())
}

/// Build every test binary of a Cargo package or workspace (debug profile,
/// with debug info) and return their paths.
pub fn build_rust_test_binaries(
    cargo: &Path,
    manifest_dir: &Path,
) -> Result<Vec<PathBuf>, ExecError> {
    let output = Command::new(cargo)
        .args(["test", "--no-run", "--message-format=json"])
        .current_dir(manifest_dir)
        .output()
        .map_err(|e| {
            ExecError::of(&Toolchain::Spawn {
                tool: cargo.display().to_string(),
                detail: e.to_string(),
            })
        })?;
    if !output.status.success() {
        return Err(ExecError::of(&Toolchain::Failed {
            tool: "cargo test --no-run".to_string(),
            dir: manifest_dir.display().to_string(),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        }));
    }
    Ok(test_binaries_from_cargo_json(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// The profile settings a debugger-run build needs, as environment variables
/// for cargo: no optimization (so functions are not inlined away), full debug
/// info and symbols. Both the `test` and the `dev` profile are set, as an
/// integration test links its package's library built with `dev`. A setting
/// `is_set` says the caller made (a project's own `CARGO_PROFILE_*`) is kept.
pub fn debug_profile_env(is_set: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut env = Vec::new();
    for profile in ["TEST", "DEV"] {
        for (key, value) in [("OPT_LEVEL", "0"), ("DEBUG", "2"), ("STRIP", "false")] {
            let name = format!("CARGO_PROFILE_{profile}_{key}");
            if !is_set(&name) {
                env.push((name, value.to_string()));
            }
        }
    }
    env
}

/// How cargo is called when it builds or checks: the arguments after the
/// command and the environment added to the process's (the project's
/// `cherenkov.toml`, which names both). An environment variable named here
/// beats the one the caller would set (the debug profile's) and the
/// process's.
#[derive(Debug, Default, Clone, Copy)]
pub struct CargoBuild<'a> {
    pub args: &'a [String],
    pub env: &'a [(String, String)],
}

impl<'a> CargoBuild<'a> {
    /// Arguments only.
    pub fn args(args: &'a [String]) -> Self {
        CargoBuild { args, env: &[] }
    }

    /// The variable `name` as this build names it.
    pub fn var(&self, name: &str) -> Option<&str> {
        self.env
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// A test executable and the directory `cargo test` runs it in: its
/// package's, where the manifest is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TestProgram {
    pub binary: PathBuf,
    pub package_dir: PathBuf,
    /// The variables cargo gives the program that are its package's own:
    /// `CARGO_PKG_*`, and the `OUT_DIR` and `cargo:rustc-env` pairs of its
    /// build script.
    pub env: Vec<(String, String)>,
}

/// [`build_rust_test_binaries`], with each binary's package directory.
pub fn build_rust_test_programs(
    cargo: &Path,
    manifest_dir: &Path,
) -> Result<Vec<TestProgram>, ExecError> {
    build_rust_test_programs_with(cargo, manifest_dir, &[], &mut |_| {})
}

/// [`build_rust_test_programs`], with arguments for cargo as the project
/// builds its tests (`--lib`, `--features test-utils`).
pub fn build_rust_test_programs_with(
    cargo: &Path,
    manifest_dir: &Path,
    cargo_args: &[String],
    compiling: &mut dyn FnMut(Compiling),
) -> Result<Vec<TestProgram>, ExecError> {
    build_rust_test_programs_of(
        cargo,
        manifest_dir,
        &CargoBuild::args(cargo_args),
        &[],
        compiling,
    )
}

/// `--package NAME` for each of `packages`: cargo's selection of the
/// packages a command is for (none given, the command's default).
pub fn package_args(packages: &[String]) -> Vec<String> {
    packages
        .iter()
        .flat_map(|p| ["--package".to_string(), p.clone()])
        .collect()
}

/// [`build_rust_test_programs_with`], for the tests of `packages` only (the
/// whole workspace's when there are none).
pub fn build_rust_test_programs_of(
    cargo: &Path,
    manifest_dir: &Path,
    build: &CargoBuild<'_>,
    packages: &[String],
    compiling: &mut dyn FnMut(Compiling),
) -> Result<Vec<TestProgram>, ExecError> {
    let output = output_streaming(
        Command::new(cargo)
            .args(["test", "--no-run", "--message-format=json"])
            .args(build.args)
            .args(package_args(packages))
            .envs(debug_profile_env(|name| std::env::var_os(name).is_some()))
            .envs(build.env.iter().cloned())
            .current_dir(manifest_dir),
        NOTICE_INTERVAL,
        compiling,
    )
    .map_err(|e| {
        ExecError::of(&Toolchain::Spawn {
            tool: cargo.display().to_string(),
            detail: e.to_string(),
        })
    })?;
    if !output.status.success() {
        return Err(ExecError::of(&Toolchain::Failed {
            tool: "cargo test --no-run".to_string(),
            dir: manifest_dir.display().to_string(),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        }));
    }
    let mut programs = test_programs_from_cargo_json(&String::from_utf8_lossy(&output.stdout));
    let meta = cargo_metadata(cargo, manifest_dir)?;
    for program in &mut programs {
        let mut vars = package_vars_from_metadata(&meta, &program.package_dir);
        vars.append(&mut program.env);
        program.env = vars;
    }
    Ok(programs)
}

/// Test executables in cargo's `--message-format=json` output, each with its
/// package directory and the `OUT_DIR` and `cargo:rustc-env` pairs of its
/// package's build script (the `build-script-executed` message with the
/// artifact's `package_id`).
pub fn test_programs_from_cargo_json(stdout: &str) -> Vec<TestProgram> {
    let messages: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    messages
        .iter()
        .filter(|m| m["reason"] == "compiler-artifact" && m["profile"]["test"] == true)
        .filter_map(|m| {
            let binary = PathBuf::from(m["executable"].as_str()?);
            let manifest = PathBuf::from(m["manifest_path"].as_str()?);
            Some(TestProgram {
                binary,
                package_dir: manifest.parent()?.to_path_buf(),
                env: build_script_env(&messages, &m["package_id"]),
            })
        })
        .collect()
}

/// `OUT_DIR` and the `cargo:rustc-env` pairs the build script of the package
/// `package_id` printed, in `messages`; none for a package without one.
fn build_script_env(messages: &[Value], package_id: &Value) -> Vec<(String, String)> {
    let Some(script) = messages
        .iter()
        .find(|m| m["reason"] == "build-script-executed" && m["package_id"] == *package_id)
    else {
        return Vec::new();
    };
    let out_dir = script["out_dir"]
        .as_str()
        .map(|d| ("OUT_DIR".to_string(), d.to_string()));
    let pairs = script["env"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pair| Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string())));
    out_dir.into_iter().chain(pairs).collect()
}

/// The `CARGO_PKG_*` variables cargo gives a package's programs, from the
/// package of `cargo metadata` (`meta`) whose manifest is in `dir`; none when
/// there is no such package. A field the manifest leaves unset is empty.
pub fn package_vars_from_metadata(meta: &Value, dir: &Path) -> Vec<(String, String)> {
    let Some(package) = meta["packages"].as_array().into_iter().flatten().find(|p| {
        p["manifest_path"]
            .as_str()
            .is_some_and(|m| Path::new(m).parent() == Some(dir))
    }) else {
        return Vec::new();
    };
    let field = |name: &str| package[name].as_str().unwrap_or_default().to_string();
    let version = field("version");
    let (core, pre) = version.split_once('-').unwrap_or((&version, ""));
    let core = core.split('+').next().unwrap_or_default();
    let mut parts = core.splitn(3, '.');
    let mut part = || parts.next().unwrap_or_default().to_string();
    let (major, minor, patch) = (part(), part(), part());
    let pre = pre.split('+').next().unwrap_or_default().to_string();
    let authors = package["authors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(":");
    [
        ("NAME", field("name")),
        ("VERSION", version.clone()),
        ("VERSION_MAJOR", major),
        ("VERSION_MINOR", minor),
        ("VERSION_PATCH", patch),
        ("VERSION_PRE", pre),
        ("AUTHORS", authors),
        ("DESCRIPTION", field("description")),
        ("HOMEPAGE", field("homepage")),
        ("REPOSITORY", field("repository")),
        ("LICENSE", field("license")),
        ("LICENSE_FILE", field("license_file")),
        ("RUST_VERSION", field("rust_version")),
        ("README", field("readme")),
    ]
    .into_iter()
    .map(|(k, v)| (format!("CARGO_PKG_{k}"), v))
    .collect()
}

/// Test executables named in cargo's `--message-format=json` output.
pub fn test_binaries_from_cargo_json(stdout: &str) -> Vec<PathBuf> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["profile"]["test"] == true)
        .filter_map(|m| m["executable"].as_str().map(PathBuf::from))
        .collect()
}

/// libtest arguments that run only the named tests and leave the `skips`
/// out (exact names, as libtest's `--exact` applies to both; several of each
/// are allowed). Empty when no test is named or skipped: every test runs.
pub fn rust_test_args(names: &[String], skips: &[String]) -> Vec<String> {
    if names.is_empty() && skips.is_empty() {
        return Vec::new();
    }
    let mut args = names.to_vec();
    for skip in skips {
        args.push("--skip".to_string());
        args.push(skip.clone());
    }
    args.push("--exact".to_string());
    args
}

/// `go test` binary arguments that run only the named tests and leave the
/// `skips` out (`-test.run` and `-test.skip`). Each takes one regex per
/// `/`-separated level of subtest names; each name's levels are matched
/// literally. With several names of differing depth, a level's alternation
/// applies to every test that reaches it (Go's rule).
pub fn go_test_args(names: &[String], skips: &[String]) -> Vec<String> {
    // One parallel test at a time, as the Rust programs run one thread:
    // concurrency is the workers' (`GOMAXPROCS` stays Go's own).
    let mut args = vec!["-test.parallel=1".to_string()];
    for (flag, list) in [("-test.run", names), ("-test.skip", skips)] {
        if !list.is_empty() {
            args.push(flag.to_string());
            args.push(anchored_levels(list));
        }
    }
    args
}

/// The one pattern, a regex per level, that matches exactly `names`.
fn anchored_levels(names: &[String]) -> String {
    let mut levels: Vec<Vec<String>> = Vec::new();
    for name in names {
        for (i, part) in name.split('/').enumerate() {
            if levels.len() <= i {
                levels.push(Vec::new());
            }
            let escaped = regex_escape(part);
            if !levels[i].contains(&escaped) {
                levels[i].push(escaped);
            }
        }
    }
    let pattern: Vec<String> = levels
        .iter()
        .map(|alts| format!("^({})$", alts.join("|")))
        .collect();
    pattern.join("/")
}

/// Escape Go RE2 metacharacters.
fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The directory of `dir` relative to its Cargo workspace root, as cargo
/// reports it (`cargo metadata`): the compiler records source paths relative
/// to the workspace root. Empty when `dir` is the root.
pub fn cargo_workspace_prefix(cargo: &Path, dir: &Path) -> Result<PathBuf, ExecError> {
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(dir)
        .output()
        .map_err(|e| {
            ExecError::of(&Toolchain::Spawn {
                tool: cargo.display().to_string(),
                detail: e.to_string(),
            })
        })?;
    if !output.status.success() {
        return Err(ExecError::of(&Toolchain::Failed {
            tool: "cargo metadata".to_string(),
            dir: dir.display().to_string(),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        }));
    }
    let meta: Value = serde_json::from_slice(&output.stdout).map_err(|e| {
        ExecError::of(&Toolchain::Output {
            what: "cargo metadata".to_string(),
            detail: e.to_string(),
        })
    })?;
    let root = PathBuf::from(meta["workspace_root"].as_str().unwrap_or_default());
    let dir = dir.canonicalize().map_err(|e| {
        ExecError::of(&Toolchain::Path {
            path: dir.display().to_string(),
            detail: e.to_string(),
        })
    })?;
    Ok(dir
        .strip_prefix(&root)
        .map(Path::to_path_buf)
        .unwrap_or_default())
}

/// The Rust source files of the code under test in `dir`'s package: what
/// the non-test builds of a test run compile, from rustc's dep-info
/// (`cargo check --all-targets`, which resolves features as `cargo test`
/// does: a dev-dependency's features, a package's own among them, are on).
/// Modules that exist only under `cfg(test)`, inline or in their own file,
/// are not in it, and neither are integration tests, examples and
/// benchmarks. Absolute paths, under `dir` only.
pub fn rust_code_files(cargo: &Path, dir: &Path) -> Result<Vec<PathBuf>, ExecError> {
    rust_code_files_with(cargo, dir, &CargoBuild::default(), &mut |_| {})
}

/// [`rust_code_files`], with arguments for cargo (features select code).
pub fn rust_code_files_with(
    cargo: &Path,
    dir: &Path,
    build: &CargoBuild<'_>,
    compiling: &mut dyn FnMut(Compiling),
) -> Result<Vec<PathBuf>, ExecError> {
    let output = output_streaming(
        Command::new(cargo)
            .args(["check", "--all-targets", "--message-format=json"])
            .args(build.args)
            .envs(build.env.iter().cloned())
            .current_dir(dir),
        NOTICE_INTERVAL,
        compiling,
    )
    .map_err(|e| {
        ExecError::of(&Toolchain::Spawn {
            tool: cargo.display().to_string(),
            detail: e.to_string(),
        })
    })?;
    if !output.status.success() {
        return Err(ExecError::of(&Toolchain::Failed {
            tool: "cargo check".to_string(),
            dir: dir.display().to_string(),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        }));
    }
    let dir = dir.canonicalize().map_err(|e| {
        ExecError::of(&Toolchain::Path {
            path: dir.display().to_string(),
            detail: e.to_string(),
        })
    })?;
    let root = dir
        .ancestors()
        .nth(cargo_workspace_prefix(cargo, &dir)?.components().count());
    let root = root.unwrap_or(&dir).to_path_buf();
    let mut files = Vec::new();
    for message in String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(is_code_artifact)
    {
        let filenames: Vec<String> = message["filenames"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| f.as_str().map(String::from))
            .collect();
        let Some(dep_info) = dep_info_of(&filenames) else {
            continue;
        };
        let text = std::fs::read_to_string(&dep_info).map_err(|e| {
            ExecError::of(&Toolchain::Path {
                path: dep_info.display().to_string(),
                detail: e.to_string(),
            })
        })?;
        files.extend(
            dep_info_sources(&text, &root)
                .into_iter()
                .filter(|f| f.starts_with(&dir)),
        );
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// Whether a cargo message is the non-test build of a crate's own code: a
/// library, a binary, a proc-macro or a build script. A test target's
/// artifact and an example's or benchmark's are not code under test.
fn is_code_artifact(message: &Value) -> bool {
    const CODE: [&str; 8] = [
        "lib",
        "rlib",
        "dylib",
        "cdylib",
        "staticlib",
        "proc-macro",
        "bin",
        "custom-build",
    ];
    message["reason"] == "compiler-artifact"
        && message["profile"]["test"] == false
        && message["target"]["kind"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|k| CODE.iter().any(|c| k == c)))
}

/// The dep-info file rustc writes beside a crate's metadata
/// (`deps/libNAME-HASH.rmeta` -> `deps/NAME-HASH.d`).
pub fn dep_info_of(filenames: &[String]) -> Option<PathBuf> {
    filenames.iter().find_map(|f| {
        let path = Path::new(f);
        let stem = path.file_name()?.to_str()?.strip_suffix(".rmeta")?;
        let stem = stem.strip_prefix("lib").unwrap_or(stem);
        Some(path.with_file_name(format!("{stem}.d")))
    })
}

/// The Rust sources a dep-info file's first rule depends on, relative
/// paths taken from the workspace `root` (where cargo runs rustc).
pub fn dep_info_sources(text: &str, root: &Path) -> Vec<PathBuf> {
    let Some(rule) = text.lines().find(|l| !l.trim().is_empty()) else {
        return Vec::new();
    };
    // `target: dep dep ...`; the target itself may not hold ": ".
    let Some((_, deps)) = rule.split_once(": ") else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut chars = deps.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => current.extend(chars.next()),
            ' ' => paths.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    paths.push(current);
    paths
        .into_iter()
        .filter(|p| p.ends_with(".rs"))
        .map(|p| root.join(p))
        .collect()
}

/// The environment `cargo test` runs a test program with, beyond the
/// caller's own: `CARGO`, `CARGO_MANIFEST_DIR` and `CARGO_MANIFEST_PATH`; the
/// program's package's own variables (`program.env`: `CARGO_PKG_*`, its build
/// script's `OUT_DIR` and `cargo:rustc-env` pairs); rustup's toolchain pin
/// (`toolchain`, when rustup chose one), which nested `cargo` and `rustc`
/// calls inherit; and the loader's search path (`LD_LIBRARY_PATH`), which a
/// binary that links libstd dynamically (a proc-macro crate's tests) cannot
/// start without. Cargo's reference lists the package variables as set for
/// `cargo test` too ("Environment variables Cargo sets for crates").
pub fn cargo_test_env(
    program: &TestProgram,
    cargo: &Path,
    toolchain: Option<&str>,
) -> Vec<(String, String)> {
    let dir = program.package_dir.display().to_string();
    let mut env = vec![
        ("CARGO".to_string(), cargo.display().to_string()),
        ("CARGO_MANIFEST_DIR".to_string(), dir.clone()),
        (
            "CARGO_MANIFEST_PATH".to_string(),
            program.package_dir.join("Cargo.toml").display().to_string(),
        ),
    ];
    env.extend(program.env.iter().cloned());
    if let Some(t) = toolchain {
        env.push(("RUSTUP_TOOLCHAIN".to_string(), t.to_string()));
    }
    let libdir = target_libdir(toolchain);
    let existing = std::env::var(LIBRARY_PATH_VAR).ok();
    env.push((
        LIBRARY_PATH_VAR.to_string(),
        library_path(&program.binary, libdir.as_deref(), existing.as_deref()),
    ));
    env
}

/// The variable the loader reads for its search path. Linux only: the
/// executors drive GDB, and macOS's `DYLD_FALLBACK_LIBRARY_PATH` is deferred.
const LIBRARY_PATH_VAR: &str = "LD_LIBRARY_PATH";

/// The loader's search path `cargo test` gives a test program, in cargo's
/// order (`Compilation::fill_env`, `src/cargo/core/compiler/compilation.rs`;
/// confirmed by printing `LD_LIBRARY_PATH` from a test run, evidence in
/// `.plan/dylib-launch/cargo-ld-order.txt`): the target's profile directory,
/// its `deps`, the toolchain's target libdir, then the caller's own path.
/// `binary` is a test executable in `deps`.
pub fn library_path(binary: &Path, libdir: Option<&Path>, existing: Option<&str>) -> String {
    let deps = binary.parent();
    let root = deps.and_then(Path::parent);
    let ours = [root, deps, libdir].into_iter().flatten();
    let theirs = existing.filter(|e| !e.is_empty());
    ours.map(|p| p.display().to_string())
        .chain(theirs.map(String::from))
        .collect::<Vec<_>>()
        .join(":")
}

/// What `rustc --print target-libdir` says under rustup's `toolchain`: where
/// the toolchain's `libstd` shared library is. `None` when rustc does not say.
fn target_libdir(toolchain: Option<&str>) -> Option<PathBuf> {
    let mut rustc = Command::new("rustc");
    rustc.args(["--print", "target-libdir"]);
    if let Some(t) = toolchain {
        rustc.env("RUSTUP_TOOLCHAIN", t);
    }
    let out = rustc.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let dir = text.trim();
    (out.status.success() && !dir.is_empty()).then(|| PathBuf::from(dir))
}

/// The toolchain rustup chooses in `dir` (`rust-toolchain.toml`, an
/// override, or the default); `None` without rustup.
pub fn rustup_toolchain(dir: &Path) -> Option<String> {
    rustup_toolchain_by(Path::new("rustup"), dir)
}

/// The toolchain `rustup` (a program) says is active in `dir`: the first word
/// of what it prints, and only when it succeeded.
pub fn rustup_toolchain_by(rustup: &Path, dir: &Path) -> Option<String> {
    let out = Command::new(rustup)
        .args(["show", "active-toolchain"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .map(String::from)
}

/// The root of `dir`'s Cargo workspace and its members' crate names (each
/// lib and bin target, as rustc names them), from `cargo metadata`.
pub fn cargo_workspace(cargo: &Path, dir: &Path) -> Result<(PathBuf, Vec<String>), ExecError> {
    Ok(workspace_from_metadata(&cargo_metadata(cargo, dir)?))
}

/// `cargo metadata --no-deps` of `dir`'s workspace.
pub fn cargo_metadata(cargo: &Path, dir: &Path) -> Result<Value, ExecError> {
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(dir)
        .output()
        .map_err(|e| {
            ExecError::of(&Toolchain::Spawn {
                tool: cargo.display().to_string(),
                detail: e.to_string(),
            })
        })?;
    if !output.status.success() {
        return Err(ExecError::of(&Toolchain::Failed {
            tool: "cargo metadata".to_string(),
            dir: dir.display().to_string(),
            detail: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        }));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| {
        ExecError::of(&Toolchain::Output {
            what: "cargo metadata".to_string(),
            detail: e.to_string(),
        })
    })
}

/// [`cargo_workspace`] from `cargo metadata`'s output.
pub fn workspace_from_metadata(meta: &Value) -> (PathBuf, Vec<String>) {
    let root = PathBuf::from(meta["workspace_root"].as_str().unwrap_or_default());
    let mut crates: Vec<String> = meta["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|p| p["targets"].as_array().into_iter().flatten())
        .filter(|t| {
            t["kind"]
                .as_array()
                .is_some_and(|k| k.iter().any(|k| k == "lib" || k == "bin"))
        })
        .filter_map(|t| t["name"].as_str().map(|n| n.replace('-', "_")))
        .collect();
    crates.sort();
    crates.dedup();
    (root, crates)
}

/// A workspace member: its name and the directory of its manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub dir: PathBuf,
    /// The packages it depends on by path (the workspace's own, as far as
    /// they are in it).
    pub deps: Vec<String>,
    /// Where the package's code runs inside rustc, not in a test program: a
    /// proc-macro target's source directory and a build script's file, by
    /// the target kinds `proc-macro` and `custom-build` of `cargo metadata`.
    pub compile_time: Vec<PathBuf>,
}

/// The members of `dir`'s Cargo workspace, from `cargo metadata`.
pub fn workspace_packages(cargo: &Path, dir: &Path) -> Result<Vec<Package>, ExecError> {
    Ok(packages_from_metadata(&cargo_metadata(cargo, dir)?))
}

/// [`workspace_packages`] from `cargo metadata`'s output.
pub fn packages_from_metadata(meta: &Value) -> Vec<Package> {
    meta["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let manifest = PathBuf::from(p["manifest_path"].as_str()?);
            let deps = p["dependencies"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|d| d["path"].is_string())
                .filter_map(|d| d["name"].as_str().map(String::from))
                .collect();
            Some(Package {
                name: p["name"].as_str()?.to_string(),
                dir: manifest.parent()?.to_path_buf(),
                deps,
                compile_time: compile_time_paths(p),
            })
        })
        .collect()
}

/// The paths of `package`'s targets whose code runs inside rustc: a
/// proc-macro's source directory (its modules are below it) and a build
/// script's own file.
fn compile_time_paths(package: &Value) -> Vec<PathBuf> {
    let kind = |t: &Value, wanted: &str| {
        t["kind"]
            .as_array()
            .is_some_and(|k| k.iter().any(|k| k == wanted))
    };
    package["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let src = PathBuf::from(t["src_path"].as_str()?);
            if kind(t, "proc-macro") {
                Some(src.parent()?.to_path_buf())
            } else {
                kind(t, "custom-build").then_some(src)
            }
        })
        .collect()
}

/// The package a file belongs to: the one whose directory is the deepest
/// above it (a package may sit inside another's directory).
pub fn package_of<'a>(packages: &'a [Package], file: &Path) -> Option<&'a str> {
    packages
        .iter()
        .filter(|p| file.starts_with(&p.dir))
        .max_by_key(|p| p.dir.components().count())
        .map(|p| p.name.as_str())
}
