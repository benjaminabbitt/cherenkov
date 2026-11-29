//! The filesystem SourceReader over the checked-in fixtures (read-only).

use std::path::{Path, PathBuf};

use cherenkov_fs::FsSourceReader;
use cherenkov_mutation::profile::Profile;
use cherenkov_mutation::syntax::LanguageId;
use cherenkov_run_ports::source::SourceReader;
use cherenkov_syntax::TreeSitterSyntax;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures")
}

fn profiles() -> Vec<Profile> {
    TreeSitterSyntax::builtin().unwrap().profiles()
}

fn list(dir: &str, lang: &str) -> Vec<PathBuf> {
    FsSourceReader::new(fixtures().join(dir), &profiles())
        .unwrap()
        .list(&LanguageId::new(lang))
        .unwrap()
}

#[test]
fn test_list_returns_sources_relative_to_root_excluding_tests() {
    assert_eq!(list("python", "python"), [PathBuf::from("calc.py")]);
    assert_eq!(list("rust", "rust"), [PathBuf::from("src/lib.rs")]);
    assert_eq!(list("go", "go"), [PathBuf::from("calc.go")]);
}

#[test]
fn test_list_from_parent_dir_is_sorted_and_filters_by_language() {
    // `mixed` is the go and rust fixtures in one directory.
    assert_eq!(
        list("", "go"),
        [PathBuf::from("go/calc.go"), PathBuf::from("mixed/calc.go")]
    );
    assert_eq!(list("", "python"), [PathBuf::from("python/calc.py")]);
    assert_eq!(
        list("", "rust"),
        [
            PathBuf::from("mixed/src/lib.rs"),
            PathBuf::from("rust/src/lib.rs")
        ]
    );
}

#[test]
fn test_list_unknown_language_is_invalid_input() {
    let reader = FsSourceReader::new(fixtures(), &profiles()).unwrap();
    let err = reader.list(&LanguageId::new("cobol")).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn test_read_returns_file_contents() {
    let reader = FsSourceReader::new(fixtures().join("go"), &profiles()).unwrap();
    let text = reader.read(Path::new("calc.go")).unwrap();
    assert!(text.starts_with("package calc\n"));
}

#[test]
fn test_read_refuses_paths_outside_root() {
    let reader = FsSourceReader::new(fixtures().join("go"), &profiles()).unwrap();
    for escape in ["../python/calc.py", "/etc/hostname"] {
        let err = reader.read(Path::new(escape)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{escape}");
    }
}

#[test]
fn test_new_rejects_missing_root() {
    let err = FsSourceReader::new(fixtures().join("no-such-dir"), &profiles())
        .err()
        .unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn test_new_rejects_invalid_exclude_glob() {
    let mut ps = profiles();
    ps[0].files.exclude.push("a[".into());
    let err = FsSourceReader::new(fixtures(), &ps).err().unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
}

/// A project tree under the system's temp directory, removed when dropped.
struct Tree(PathBuf);

impl Tree {
    fn with(files: &[&str]) -> Tree {
        let root = std::env::temp_dir().join(format!("cherenkov-fs-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x\n").unwrap();
        }
        Tree(root)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn test_list_leaves_out_cargo_build_output_in_every_language() {
    let tree = Tree::with(&[
        "calc.go",
        "target/cherenkov-viability/tree/internal/ci.go",
        "crates/lib/target/debug/build/gen.go",
        "tool.py",
        "target/scratch/tool.py",
        "src/lib.rs",
        "target/debug/build/gen.rs",
    ]);
    let list = |lang: &str| {
        FsSourceReader::new(&tree.0, &profiles())
            .unwrap()
            .list(&LanguageId::new(lang))
            .unwrap()
    };
    assert_eq!(list("go"), [PathBuf::from("calc.go")]);
    assert_eq!(list("python"), [PathBuf::from("tool.py")]);
    assert_eq!(list("rust"), [PathBuf::from("src/lib.rs")]);
}
