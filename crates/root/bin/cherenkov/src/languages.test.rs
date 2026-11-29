use super::*;
use crate::selection::SelectArgs;

/// A directory with a Go package at its root and a Rust crate under
/// `crates/`, each with a function to mutate.
fn mixed() -> test_dir::TestDir {
    let dir = test_dir::TestDir::new("cherenkov-languages");
    std::fs::create_dir_all(dir.join("crates/lib/src")).unwrap();
    std::fs::write(dir.join("go.mod"), "module m\n\ngo 1.21\n").unwrap();
    std::fs::write(
        dir.join("calc.go"),
        "package m\n\nfunc Add(a, b int) int { return a + b }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/lib\"]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("crates/lib/Cargo.toml"),
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("crates/lib/src/lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    )
    .unwrap();
    dir
}

fn found(dir: &Path, files: &[&str]) -> Vec<String> {
    let syntax = TreeSitterSyntax::builtin().unwrap();
    let args = SelectArgs {
        file: files.iter().map(|f| f.to_string()).collect(),
        no_config: true,
        ..SelectArgs::default()
    };
    let selection = Selection::load(dir, &args, &[]).unwrap();
    plan_by_language(dir, &syntax, &syntax.profiles(), None, &selection)
        .unwrap()
        .into_iter()
        .filter(LanguagePlan::found)
        .map(|plan| plan.language)
        .collect()
}

#[test]
fn test_a_directory_with_go_and_rust_is_planned_in_both_languages_sorted_by_name() {
    assert_eq!(found(&mixed(), &[]), ["go", "rust"]);
}

#[test]
fn test_a_file_glob_that_leaves_go_nothing_leaves_only_rust_found() {
    assert_eq!(found(&mixed(), &["crates/**/*.rs"]), ["rust"]);
}

#[test]
fn test_each_language_is_planned_with_its_own_default_sets_unless_sets_were_asked_for() {
    let dir = mixed();
    let syntax = TreeSitterSyntax::builtin().unwrap();
    let selection = Selection::load(&dir, &SelectArgs::default(), &[]).unwrap();
    let by = |operators| {
        plan_by_language(&dir, &syntax, &syntax.profiles(), operators, &selection).unwrap()
    };
    let sets = |plans: &[LanguagePlan], language: &str| {
        plans
            .iter()
            .find(|p| p.language == language)
            .map(|p| crate::set_names(&p.sets))
    };
    let default = by(None);
    assert_eq!(
        sets(&default, "go"),
        Some(crate::set_names(
            &crate::operator_sets_for(None, "go").unwrap()
        ))
    );
    assert_eq!(
        sets(&default, "rust"),
        Some(crate::set_names(
            &crate::operator_sets_for(None, "rust").unwrap()
        ))
    );
    let asked = by(Some("breadth"));
    assert_eq!(sets(&asked, "go"), sets(&asked, "rust"));
    assert_eq!(sets(&asked, "go"), Some("breadth".to_string()));
}
