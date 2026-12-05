use super::*;

fn snap(entries: &[(&str, &str, Option<u64>)]) -> Snapshot {
    Snapshot(
        entries
            .iter()
            .map(|(p, s, h)| (p.to_string(), (s.to_string(), *h)))
            .collect(),
    )
}

#[test]
fn test_a_path_new_at_the_end_is_written() {
    let before = snap(&[]);
    let after = snap(&[("a/marker", "??", Some(1))]);
    assert_eq!(written_since(&before, &after), ["a/marker"]);
}

#[test]
fn test_a_path_dirty_at_the_start_and_unchanged_is_not_written() {
    let both = snap(&[("a.rs", " M", Some(7))]);
    assert!(written_since(&both, &both.clone()).is_empty());
}

#[test]
fn test_a_path_dirty_at_the_start_whose_content_changed_is_written() {
    let before = snap(&[("a.rs", " M", Some(7))]);
    let after = snap(&[("a.rs", " M", Some(8))]);
    assert_eq!(written_since(&before, &after), ["a.rs"]);
}

#[test]
fn test_a_clean_path_that_is_deleted_or_a_dirty_one_that_changes_status_is_written() {
    let before = snap(&[("b.rs", "??", Some(1))]);
    let after = snap(&[("b.rs", "??", Some(1)), ("c.rs", " D", None)]);
    assert_eq!(written_since(&before, &after), ["c.rs"]);
    let staged = snap(&[("b.rs", "A ", Some(1))]);
    assert_eq!(written_since(&before, &staged), ["b.rs"]);
}

#[test]
fn test_a_path_that_is_clean_again_at_the_end_is_not_written() {
    let before = snap(&[("a.rs", " M", Some(7))]);
    assert!(written_since(&before, &snap(&[])).is_empty());
}

#[test]
fn test_the_porcelain_z_listing_is_read_with_a_rename_s_old_name_skipped() {
    let porcelain = b" M src/lib.rs\0?? a b/new\0R  to.rs\0from.rs\0 D gone.rs\0";
    let parsed = Snapshot::parse(porcelain, |p| Some(p.len() as u64));
    assert_eq!(
        parsed,
        snap(&[
            ("src/lib.rs", " M", Some(10)),
            ("a b/new", "??", Some(7)),
            ("to.rs", "R ", Some(5)),
            ("gone.rs", " D", Some(7)),
        ])
    );
}

#[test]
fn test_outside_a_git_repository_there_is_no_snapshot() {
    let dir = test_dir::TestDir::new("checkout-outside");
    assert_eq!(Snapshot::take(dir.path()), None);
}

#[test]
fn test_a_file_created_in_a_git_checkout_between_two_snapshots_is_written() {
    let dir = test_dir::TestDir::new("checkout-take");
    let init = git_command(dir.path(), &["init", "--quiet"])
        .status()
        .unwrap();
    assert!(init.success());
    std::fs::write(dir.join("dirty.txt"), "one").unwrap();
    let before = Snapshot::take(dir.path()).unwrap();
    std::fs::write(dir.join("marker"), "x").unwrap();
    std::fs::write(dir.join("dirty.txt"), "two").unwrap();
    let after = Snapshot::take(dir.path()).unwrap();
    assert_eq!(written_since(&before, &after), ["dirty.txt", "marker"]);
}

#[test]
fn test_a_git_child_inherits_none_of_the_hook_repository_local_environment() {
    let command = git_command(Path::new("."), &["status"]);
    let envs: BTreeMap<_, _> = command.get_envs().collect();
    for var in LOCAL_ENV {
        assert_eq!(
            envs.get(std::ffi::OsStr::new(var)),
            Some(&None),
            "{var} is not removed"
        );
    }
}
