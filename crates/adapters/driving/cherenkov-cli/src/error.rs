//! Why a command could not do what was asked: coded, with named data
//! (the messages are `locales/en-US/messages.ftl`'s), and the exit each
//! ends the process with.

use std::fmt;

use cli_support::{Exit, ExitClass};
use coded_diagnostic::{Arg, Diagnostic, Report, code};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliError {
    /// No operator set has this name.
    UnknownOperatorSet { name: String, known: String },
    /// A custom operator set's file is not a set (not TOML of the right
    /// shape, or it names a mutation or skip kind that does not exist).
    BadOperatorSet { path: String, cause: Report },
    /// The project's `cherenkov.toml` is not one this build reads (not TOML,
    /// a key it does not know, a version it does not read): `cause` says why.
    BadProjectConfig { path: String, cause: Report },
    /// The directory holds no project a run can execute.
    NoProject { dir: String },
    /// A tool the run needs is not where it was looked for.
    ToolMissing { tool: String },
    /// A file or directory could not be read (or a pattern for one is not
    /// valid).
    Unreadable { path: String, detail: String },
    /// The parsers did not load: `cause` says why.
    Syntax { cause: Report },
    /// The project's sources could not be planned; `detail` is what the
    /// operating system said.
    Planning { path: String, detail: String },
    /// The toolchain could not build or describe the project's tests.
    Toolchain { cause: Report },
    /// The run could not run.
    Run { cause: Report },
    /// Another process holds the store a run or a prune was asked to use:
    /// `holder` says who.
    StoreLocked { path: String, holder: String },
    /// `store unlock` was asked of a store a process still holds.
    StoreHeld { path: String, holder: String },
    /// There is no store at the path a prune was asked to use.
    NoStore { path: String },
}

impl CliError {
    /// What is wrong with the project config in `path`, captured from `cause`.
    pub fn bad_project_config(path: impl Into<String>, cause: &dyn Diagnostic) -> CliError {
        CliError::BadProjectConfig {
            path: path.into(),
            cause: Report::of(cause),
        }
    }

    /// The parsers' `cause` for not loading, captured.
    pub fn syntax(cause: &dyn Diagnostic) -> CliError {
        CliError::Syntax {
            cause: Report::of(cause),
        }
    }

    /// What is wrong with the operator set in `path`, captured from `cause`.
    pub fn bad_operator_set(path: impl Into<String>, cause: &dyn Diagnostic) -> CliError {
        CliError::BadOperatorSet {
            path: path.into(),
            cause: Report::of(cause),
        }
    }

    /// The toolchain's `cause`, captured.
    pub fn toolchain(cause: &dyn Diagnostic) -> CliError {
        CliError::Toolchain {
            cause: Report::of(cause),
        }
    }

    /// The run layer's `cause`, captured.
    pub fn run(cause: &dyn Diagnostic) -> CliError {
        CliError::Run {
            cause: Report::of(cause),
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        coded_diagnostic::display(self, f)
    }
}

impl std::error::Error for CliError {}

impl Diagnostic for CliError {
    fn code(&self) -> &str {
        match self {
            CliError::UnknownOperatorSet { .. } => code!("unknown-operator-set"),
            CliError::BadOperatorSet { .. } => code!("bad-operator-set"),
            CliError::BadProjectConfig { .. } => code!("bad-project-config"),
            CliError::NoProject { .. } => code!("no-project"),
            CliError::ToolMissing { .. } => code!("tool-missing"),
            CliError::Unreadable { .. } => code!("unreadable"),
            CliError::Syntax { .. } => code!("syntax"),
            CliError::Planning { .. } => code!("planning"),
            CliError::Toolchain { .. } => code!("toolchain"),
            CliError::Run { .. } => code!("run"),
            CliError::StoreLocked { .. } => code!("store-locked"),
            CliError::StoreHeld { .. } => code!("store-held"),
            CliError::NoStore { .. } => code!("no-store"),
        }
    }

    fn args(&self) -> Vec<(&str, Arg)> {
        match self {
            CliError::UnknownOperatorSet { name, known } => {
                vec![
                    ("name", name.as_str().into()),
                    ("known", known.as_str().into()),
                ]
            }
            CliError::NoProject { dir } => vec![("dir", dir.as_str().into())],
            CliError::ToolMissing { tool } => vec![("tool", tool.as_str().into())],
            CliError::BadOperatorSet { path, cause }
            | CliError::BadProjectConfig { path, cause } => {
                vec![
                    ("path", path.as_str().into()),
                    ("cause", Arg::nested(cause)),
                ]
            }
            CliError::Unreadable { path, detail } | CliError::Planning { path, detail } => {
                vec![
                    ("path", path.as_str().into()),
                    ("detail", detail.as_str().into()),
                ]
            }
            CliError::Syntax { cause }
            | CliError::Toolchain { cause }
            | CliError::Run { cause } => {
                vec![("cause", Arg::nested(cause))]
            }
            CliError::StoreLocked { path, holder } | CliError::StoreHeld { path, holder } => {
                vec![
                    ("path", path.as_str().into()),
                    ("holder", holder.as_str().into()),
                ]
            }
            CliError::NoStore { path } => vec![("path", path.as_str().into())],
        }
    }
}

impl ExitClass for CliError {
    /// A request the state forbids (no such set, no project, no tool) is
    /// declined; anything that broke on the way failed.
    fn exit(&self) -> Exit {
        match self {
            CliError::UnknownOperatorSet { .. }
            | CliError::BadOperatorSet { .. }
            | CliError::BadProjectConfig { .. }
            | CliError::NoProject { .. }
            | CliError::ToolMissing { .. }
            | CliError::StoreLocked { .. }
            | CliError::StoreHeld { .. }
            | CliError::NoStore { .. } => Exit::REFUSED,
            _ => Exit::FAILED,
        }
    }
}

/// This crate's en-US messages, its name first.
pub const EN_US: (&str, &str) = (
    env!("CARGO_PKG_NAME"),
    include_str!("../locales/en-US/messages.ftl"),
);

/// The catalog the cli's tests say things in: this crate's messages and the
/// run layer's.
#[cfg(test)]
pub fn test_catalog() -> std::sync::Arc<presentation::Catalog> {
    let mut sources = vec![EN_US];
    sources.extend(cherenkov_run_application::error::CATALOG_SOURCES);
    std::sync::Arc::new(presentation::Catalog::en_us(&sources).unwrap())
}

/// One value of every error, for the catalog test.
#[cfg(test)]
pub fn diagnostic_samples() -> Vec<Box<dyn Diagnostic>> {
    let detail = || "r".to_string();
    let mut samples: Vec<Box<dyn Diagnostic>> = vec![
        Box::new(CliError::UnknownOperatorSet {
            name: "nope".into(),
            known: "breadth".into(),
        }),
        Box::new(CliError::BadOperatorSet {
            path: "p".into(),
            cause: Report::new("cherenkov-mutation-unknown-skip").arg("name", "n"),
        }),
        Box::new(CliError::BadProjectConfig {
            path: "p".into(),
            cause: Report::new("tidemark-files-parse")
                .arg("format", "toml")
                .arg("ext_err_txt", "e"),
        }),
        Box::new(CliError::NoProject { dir: "d".into() }),
        Box::new(CliError::ToolMissing { tool: "gdb".into() }),
        Box::new(CliError::Unreadable {
            path: "p".into(),
            detail: detail(),
        }),
        Box::new(CliError::Syntax {
            cause: Report::new("cherenkov-syntax-unknown-token")
                .arg("lang", "go")
                .arg("name", "n"),
        }),
        Box::new(CliError::Planning {
            path: "p".to_string(),
            detail: detail(),
        }),
        Box::new(CliError::Toolchain {
            cause: Report::new("cherenkov-run-application-no-workers"),
        }),
        Box::new(CliError::Run {
            cause: Report::new("cherenkov-run-application-runtime").arg("detail", "r"),
        }),
        Box::new(CliError::StoreLocked {
            path: "p".into(),
            holder: "pid 7".into(),
        }),
        Box::new(CliError::StoreHeld {
            path: "p".into(),
            holder: "pid 7".into(),
        }),
        Box::new(CliError::NoStore { path: "p".into() }),
    ];
    samples.extend(crate::notice::diagnostic_samples());
    samples
}

#[cfg(test)]
#[path = "error.test.rs"]
mod tests;
