use super::*;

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
