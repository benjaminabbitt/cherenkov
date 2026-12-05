use super::*;
use std::time::Duration;

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

#[test]
fn test_cargo_arg_comes_last_so_it_wins_a_conflict_with_the_files() {
    let config: Config = toml::from_str("additional_cargo_args = [\"--profile=m\"]\n").unwrap();
    let project: crate::project_config::Project = crate::project_config::Project {
        version: 1,
        build: crate::project_config::Build {
            args: Some(strings(&["--profile=c"])),
            ..Default::default()
        },
    };
    let selection = Selection::merge(&SelectArgs::default(), &[], project.overlay(config)).unwrap();
    let args = selection.cargo_args_with(&strings(&["--profile=cli"]));
    assert_eq!(args, ["--profile=c", "--profile=cli"]);
    assert_eq!(args.last().map(String::as_str), Some("--profile=cli"));
}

#[test]
fn test_the_configuration_s_args_and_features_all_precede_the_command_line_s() {
    let config: Config =
        toml::from_str("additional_cargo_args = [\"--offline\"]\nfeatures = [\"m\"]\n").unwrap();
    let selection = Selection::merge(&SelectArgs::default(), &[], config).unwrap();
    assert_eq!(
        selection.cargo_args_with(&strings(&["--locked"])),
        ["--offline", "--features", "m", "--locked"]
    );
}

fn patience_from(text: &str) -> Result<Patience, CliError> {
    let config: Config = toml::from_str(text).unwrap();
    Selection::merge(&SelectArgs::default(), &[], config).map(|s| s.patience)
}

#[test]
fn test_a_baseline_is_given_two_minutes_a_test_unless_the_configuration_says_more() {
    assert_eq!(
        patience_from("").unwrap().per_test,
        Duration::from_secs(120)
    );
    assert_eq!(
        patience_from("baseline_test_timeout = 300\n")
            .unwrap()
            .per_test,
        Duration::from_secs(300)
    );
    assert_eq!(
        patience_from("baseline_test_timeout = 0.5\n")
            .unwrap()
            .per_test,
        Duration::from_millis(500)
    );
}

#[test]
fn test_a_baseline_test_timeout_that_is_no_time_is_refused() {
    for bad in ["0", "-3", "nan", "inf"] {
        let text = format!("baseline_test_timeout = {bad}\n");
        assert!(
            matches!(patience_from(&text), Err(CliError::Unreadable { .. })),
            "{bad} was accepted"
        );
    }
}
