//! `cherenkov.toml`, the project's own build configuration: how Cherenkov
//! builds it. At the project root and committed (not under `.cherenkov/`,
//! whose contents are not kept), TOML, carrying a `version`:
//!
//! ```toml
//! version = 1
//! [build]
//! features = ["a"]            # --features
//! all_features = false        # --all-features
//! no_default_features = false # --no-default-features
//! args = ["--locked"]         # every cargo call Cherenkov makes
//! env = { RUSTFLAGS = "-C debuginfo=2" }  # the environment of those calls
//! [build.package.core]
//! features = ["fast"]         # --features core/fast
//! ```
//!
//! The file is read through rust-support's migration registry (`tidemark`):
//! its version is detected at the root key `version`, the version's type
//! loaded and migrated in memory to the current one. Version 1 is current,
//! so no step is registered; a version 2 is a type, a `TryFrom` and one
//! `.forward` call in [`registry`]. A version newer than this build knows is
//! refused, and so is a key no version knows (`deny_unknown_fields`: a
//! misspelt key is an error, not a setting that silently does nothing).
//! A missing file is the default project.
//!
//! Where it stands among the other sources of cargo arguments, strongest
//! first: `--cargo-arg`, `cherenkov.toml`, `.cargo/mutants.toml`. A key
//! `cherenkov.toml` sets replaces the key of mutants.toml it stands for
//! (`args` for `additional_cargo_args`, and the feature keys); a key it
//! leaves out is mutants.toml's (see [`Project::overlay`]). The filters and
//! the test scope stay in mutants.toml.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cherenkov_cli::error::CliError;
use serde::{Deserialize, Serialize};
use tidemark::{Registry, RegistryError};
use tidemark_files::{Layout, load as load_file};
use tidemark_toml::Toml;

use crate::config::Config;

/// The file's name, at the project's root.
pub const FILE: &str = "cherenkov.toml";

/// The file of the project at `root`.
pub fn path(root: &Path) -> PathBuf {
    root.join(FILE)
}

/// What a `[build.package.<name>]` table says.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PackageBuild {
    /// Features of this package, enabled as `--features <name>/<feature>`.
    pub features: Vec<String>,
}

/// The `[build]` table.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Build {
    /// `--features`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
    /// `--all-features`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_features: Option<bool>,
    /// `--no-default-features`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_default_features: Option<bool>,
    /// Arguments for every cargo call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// The environment of every cargo call (the build and check calls; the
    /// test programs they build run in the environment of the run).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Per-package features.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub package: BTreeMap<String, PackageBuild>,
}

/// The file at version 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectV1 {
    /// The version the file is at: where the registry finds it.
    pub version: u32,
    /// How the project is built.
    #[serde(default)]
    pub build: Build,
}

/// The current version's type: the one place that changes when version 2
/// arrives.
pub type Project = ProjectV1;

impl Default for Project {
    fn default() -> Self {
        ProjectV1 {
            version: 1,
            build: Build::default(),
        }
    }
}

/// The registry of the file's versions: 1 to 1, so no step yet.
pub fn registry() -> Result<Registry<Project>, RegistryError> {
    Registry::<Project>::builder(1, 1).build()
}

fn layout() -> Layout<Toml> {
    Layout::new(Toml).root_key("version").at::<ProjectV1>(1)
}

/// The project at `root`'s `cherenkov.toml`; the default when there is no
/// such file.
pub fn load(root: &Path) -> Result<Project, CliError> {
    let file = path(root);
    if !file.exists() {
        return Ok(Project::default());
    }
    let refused = |cause: &dyn coded_diagnostic::Diagnostic| {
        CliError::bad_project_config(file.display().to_string(), cause)
    };
    let unreadable = |e: &dyn std::fmt::Display| CliError::Unreadable {
        path: file.display().to_string(),
        detail: e.to_string(),
    };
    let registry = registry().map_err(|e| unreadable(&e))?;
    let cwd = std::env::current_dir().map_err(|e| unreadable(&e))?;
    let fs = file_system::Os::new(os::host(), &cwd).map_err(|e| unreadable(&e))?;
    let absolute = std::path::absolute(&file).map_err(|e| unreadable(&e))?;
    load_file(&fs, &absolute, &layout(), &registry)
        .map(|loaded| loaded.migrated.object)
        .map_err(|e| refused(&e))
}

impl Project {
    /// The environment of every cargo call, sorted by name.
    pub fn env(&self) -> Vec<(String, String)> {
        self.build
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// `config` (mutants.toml's) with this file's build keys over it: each
    /// key set here replaces the key it stands for there, one left out
    /// leaves it. The packages' features are added, as `package/feature`.
    pub fn overlay(&self, mut config: Config) -> Config {
        let build = &self.build;
        if let Some(args) = &build.args {
            config.additional_cargo_args = args.clone();
        }
        if let Some(features) = &build.features {
            config.features = features.clone();
        }
        if let Some(all) = build.all_features {
            config.all_features = all;
        }
        if let Some(none) = build.no_default_features {
            config.no_default_features = none;
        }
        config.package_features = build
            .package
            .iter()
            .flat_map(|(name, p)| p.features.iter().map(move |f| format!("{name}/{f}")))
            .collect();
        config
    }
}

#[cfg(test)]
#[path = "project_config.test.rs"]
mod tests;
