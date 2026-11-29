use test_dir::TestDir;

use super::*;

#[tokio::test]
async fn a_store_is_made_in_a_file_that_is_not_there() {
    let dir = TestDir::new("cherenkov-store-made");
    let file = dir.join("runs.sqlite");
    let store = open(&file).await.unwrap();
    store.close().await.unwrap();
    assert!(file.is_file());
}

#[tokio::test]
async fn a_store_reopened_is_the_one_that_was_closed() {
    use angzarr_ports::{EventStore, StreamRef};
    let dir = TestDir::new("cherenkov-store-reopened");
    let file = dir.join("runs.sqlite");
    let cover = angzarr_ports::angzarr_proto::v1::Cover {
        domain: "d".to_string(),
        root: Some(angzarr_ports::angzarr_proto::v1::Uuid::from_bytes([3; 16])),
        edition: None,
    };
    let page = angzarr_ports::angzarr_proto::v1::EventPage {
        sequence: 0,
        ..Default::default()
    };
    let store = open(&file).await.unwrap();
    store
        .write(angzarr_ports::Write::append(
            StreamRef::try_from(&cover).unwrap(),
            0,
            &[page],
        ))
        .await
        .unwrap();
    store.close().await.unwrap();

    let again = open(&file).await.unwrap();
    let slice = again
        .read(StreamRef::try_from(&cover).unwrap(), 0, None)
        .await
        .unwrap();
    assert_eq!(slice.pages.len(), 1);
    again.close().await.unwrap();
}

#[tokio::test]
async fn a_file_that_is_not_a_store_is_refused_and_left_alone() {
    let dir = TestDir::new("cherenkov-store-refused");
    let file = dir.join("runs.sqlite");
    std::fs::write(
        &file,
        b"this is not a database, and is long enough to be read as a header",
    )
    .unwrap();
    assert!(open(&file).await.is_err());
    assert!(std::fs::read(&file).unwrap().starts_with(b"this is not"));
}

fn gitignore(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(".gitignore")).unwrap()
}

const NAMED: [&str; 6] = [
    "/runs.sqlite",
    "/runs.sqlite-wal",
    "/runs.sqlite-shm",
    "/runs.sqlite.lock",
    "/runs.sqlite.holder",
    "/runs.sqlite.pre-*",
];

fn lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

#[test]
fn test_in_project_names_the_stores_files_and_not_everything() {
    let dir = TestDir::new("cherenkov-store-project");
    let file = in_project(&dir).unwrap();
    assert_eq!(file, dir.join(".cherenkov/store/runs.sqlite"));
    let text = gitignore(&dir.join(".cherenkov/store"));
    for entry in NAMED {
        assert!(lines(&text).contains(&entry), "{entry} in {text}");
    }
    assert!(!lines(&text).contains(&"*"));
    assert!(text.ends_with('\n'));
}

#[test]
fn test_ignore_store_with_an_explicit_path_in_a_new_directory_writes_there_only() {
    let dir = TestDir::new("cherenkov-store-explicit-new");
    let store = dir.join("deep/er/mine.db");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    ignore_store(&store).unwrap();
    let text = gitignore(&dir.join("deep/er"));
    assert!(lines(&text).contains(&"/mine.db"));
    assert!(lines(&text).contains(&"/mine.db-wal"));
    assert!(!dir.join(".gitignore").exists());
    assert!(!dir.join("deep/.gitignore").exists());
}

#[test]
fn test_ignore_store_appends_to_an_existing_gitignore_and_leaves_its_lines() {
    let dir = TestDir::new("cherenkov-store-explicit-existing");
    std::fs::write(dir.join(".gitignore"), "target\n!keep\n# mine\n*.log").unwrap();
    ignore_store(&dir.join("runs.sqlite")).unwrap();
    let text = gitignore(&dir);
    assert!(text.starts_with("target\n!keep\n# mine\n*.log\n"));
    for entry in NAMED {
        assert!(lines(&text).contains(&entry), "{entry} in {text}");
    }
    assert!(text.ends_with('\n'));
}

#[test]
fn test_ignore_store_twice_changes_nothing_the_second_time() {
    let dir = TestDir::new("cherenkov-store-idempotent");
    std::fs::write(dir.join(".gitignore"), "target\n").unwrap();
    let store = dir.join("runs.sqlite");
    ignore_store(&store).unwrap();
    let once = gitignore(&dir);
    ignore_store(&store).unwrap();
    assert_eq!(gitignore(&dir), once);
}

#[test]
fn test_ignore_store_adds_only_the_entries_a_gitignore_lacks() {
    let dir = TestDir::new("cherenkov-store-partial");
    std::fs::write(dir.join(".gitignore"), "/runs.sqlite\nother\n").unwrap();
    ignore_store(&dir.join("runs.sqlite")).unwrap();
    let text = gitignore(&dir);
    assert_eq!(
        lines(&text)
            .iter()
            .filter(|l| **l == "/runs.sqlite")
            .count(),
        1
    );
    assert!(lines(&text).contains(&"/runs.sqlite.holder"));
    assert!(text.starts_with("/runs.sqlite\nother\n"));
}

#[test]
fn test_ignore_store_replaces_the_star_an_earlier_version_wrote() {
    let dir = TestDir::new("cherenkov-store-migrate");
    std::fs::write(dir.join(".gitignore"), "*\n").unwrap();
    ignore_store(&dir.join("runs.sqlite")).unwrap();
    let text = gitignore(&dir);
    assert!(!lines(&text).contains(&"*"));
    for entry in NAMED {
        assert!(lines(&text).contains(&entry), "{entry} in {text}");
    }
    // and the migrated file is stable
    ignore_store(&dir.join("runs.sqlite")).unwrap();
    assert_eq!(gitignore(&dir), text);
}

#[test]
fn test_ignore_store_keeps_lines_after_a_replaced_star() {
    let dir = TestDir::new("cherenkov-store-migrate-keep");
    std::fs::write(dir.join(".gitignore"), "*\n# mine\n").unwrap();
    ignore_store(&dir.join("runs.sqlite")).unwrap();
    assert!(gitignore(&dir).ends_with("# mine\n"));
}

#[test]
fn a_projects_store_is_under_its_cherenkov_directory_and_naming_it_makes_nothing() {
    let dir = TestDir::new("cherenkov-store-project-store");
    let path = project_store(&dir);
    assert_eq!(path, dir.join(".cherenkov/store/runs.sqlite"));
    assert!(!dir.join(".cherenkov").exists());
    assert_eq!(in_project(&dir).unwrap(), path);
    assert!(dir.join(".cherenkov/store/.gitignore").is_file());
}
