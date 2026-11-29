use super::*;
use crate::config::Config;
use std::path::Path;

fn project_with(text: &str) -> test_dir::TestDir {
    let dir = test_dir::TestDir::new("cherenkov-project-config");
    std::fs::write(dir.path().join(FILE), text).unwrap();
    dir
}

fn loaded(text: &str) -> Project {
    load(project_with(text).path()).unwrap()
}

fn refused(text: &str) -> String {
    let error = load(project_with(text).path()).unwrap_err();
    let catalog = crate::catalog().unwrap();
    catalog.render(&error).unwrap()
}

#[test]
fn test_load_without_a_file_is_the_default_project() {
    let dir = test_dir::TestDir::new("cherenkov-project-config-none");
    assert_eq!(load(dir.path()).unwrap(), Project::default());
}

#[test]
fn test_load_reads_every_build_key() {
    let project = loaded(
        r#"
version = 1
[build]
features = ["a", "b"]
all_features = true
no_default_features = true
args = ["--locked"]
env = { RUSTFLAGS = "-C debuginfo=2", OTHER = "x" }
[build.package.core]
features = ["fast"]
"#,
    );
    let build = &project.build;
    assert_eq!(
        build.features.as_deref(),
        Some(&["a".to_string(), "b".to_string()][..])
    );
    assert_eq!(build.all_features, Some(true));
    assert_eq!(build.no_default_features, Some(true));
    assert_eq!(build.args.as_deref(), Some(&["--locked".to_string()][..]));
    assert_eq!(
        project.env(),
        [
            ("OTHER".into(), "x".into()),
            ("RUSTFLAGS".into(), "-C debuginfo=2".into())
        ]
    );
    assert_eq!(build.package["core"].features, ["fast".to_string()]);
}

#[test]
fn test_load_version_only_file_sets_nothing() {
    let project = loaded("version = 1\n");
    assert_eq!(project.build, Build::default());
    assert!(project.env().is_empty());
}

#[test]
fn test_load_unknown_top_level_key_is_refused_naming_it() {
    let message = refused("version = 1\nfeatuers = 1\n");
    assert!(message.contains("featuers"), "{message}");
    assert!(message.contains("cherenkov.toml"), "{message}");
}

#[test]
fn test_load_unknown_build_key_is_refused_naming_it() {
    let message = refused("version = 1\n[build]\nfeature = [\"a\"]\n");
    assert!(message.contains("`feature`"), "{message}");
}

#[test]
fn test_load_unknown_package_key_is_refused_naming_it() {
    let message = refused("version = 1\n[build.package.core]\nflags = []\n");
    assert!(message.contains("`flags`"), "{message}");
}

#[test]
fn test_load_a_newer_version_is_refused() {
    let message = refused("version = 2\n");
    assert!(message.contains("cherenkov.toml"), "{message}");
    assert!(message.contains('2'), "{message}");
}

#[test]
fn test_load_a_file_without_a_version_is_refused() {
    let message = refused("[build]\nfeatures = [\"a\"]\n");
    assert!(message.contains("version"), "{message}");
}

#[test]
fn test_load_text_that_is_not_toml_is_refused() {
    assert!(refused("version = [").contains("cherenkov.toml"));
}

#[test]
fn test_registry_reads_version_one_with_no_step() {
    let registry = registry().unwrap();
    assert_eq!((registry.oldest(), registry.current()), (1, 1));
}

fn mutants(toml: &str) -> Config {
    toml::from_str(toml).unwrap()
}

fn applied(project: &str, mutants_toml: &str) -> Vec<String> {
    loaded(project).overlay(mutants(mutants_toml)).cargo_args()
}

#[test]
fn test_overlay_leaves_mutants_toml_alone_when_cherenkov_toml_sets_nothing() {
    assert_eq!(
        applied(
            "version = 1\n",
            "additional_cargo_args = [\"--locked\"]\nfeatures = [\"m\"]\n"
        ),
        ["--locked", "--features", "m"]
    );
}

#[test]
fn test_overlay_cherenkov_toml_keys_beat_mutants_toml_keys() {
    let args = applied(
        "version = 1\n[build]\nargs = [\"--offline\"]\nfeatures = [\"c\"]\nall_features = false\nno_default_features = true\n",
        "additional_cargo_args = [\"--locked\"]\nfeatures = [\"m\"]\nall_features = true\n",
    );
    assert_eq!(
        args,
        ["--offline", "--features", "c", "--no-default-features"]
    );
}

#[test]
fn test_overlay_an_empty_list_clears_the_mutants_toml_one() {
    assert!(
        applied(
            "version = 1\n[build]\nfeatures = []\n",
            "features = [\"m\"]\n"
        )
        .is_empty()
    );
}

#[test]
fn test_overlay_package_features_are_qualified_and_join_the_features() {
    let args = applied(
        "version = 1\n[build]\nfeatures = [\"top\"]\n[build.package.core]\nfeatures = [\"fast\", \"x\"]\n[build.package.app]\nfeatures = [\"y\"]\n",
        "",
    );
    assert_eq!(args, ["--features", "top,app/y,core/fast,core/x"]);
}

#[test]
fn test_overlay_package_features_beside_mutants_toml_features_add_to_them() {
    let args = applied(
        "version = 1\n[build.package.core]\nfeatures = [\"fast\"]\n",
        "features = [\"m\"]\n",
    );
    assert_eq!(args, ["--features", "m,core/fast"]);
}

#[test]
fn test_path_of_the_file_is_at_the_project_root() {
    assert_eq!(path(Path::new("/p")), Path::new("/p/cherenkov.toml"));
}
