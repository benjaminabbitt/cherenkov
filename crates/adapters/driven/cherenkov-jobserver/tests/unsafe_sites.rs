//! The workspace's one `unsafe` is the call that joins the inherited
//! jobserver: one `allow` of the lint in all the crates' sources.

use std::path::Path;

fn sources(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "target") {
                sources(&path, found);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn test_the_workspace_allows_unsafe_code_in_exactly_one_place() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut files = Vec::new();
    sources(&crates, &mut files);
    // Spelt in pieces, so this file is not a site.
    let allow = format!("allow({}_{})", "unsafe", "code");
    let sites: Vec<_> = files
        .iter()
        .filter(|f| std::fs::read_to_string(f).unwrap().contains(&allow))
        .collect();
    assert_eq!(sites.len(), 1, "{sites:?}");
    assert!(
        sites[0].ends_with("cherenkov-jobserver/src/lib.rs"),
        "{sites:?}"
    );
}
