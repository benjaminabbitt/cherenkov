//! Path dependencies outside the workspace, for the viability check's scratch
//! copy. The copy holds the workspace only, so a manifest's relative `path`
//! to a crate beside the workspace points at nothing there. Each such path is
//! rewritten to the real crate's absolute path: the check reads that crate
//! and never writes it (the mutants are in the workspace's own files).
//! Formatting and comments of a manifest are kept (`toml_edit`).

use std::path::{Component, Path, PathBuf};

use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::viability::resolved;

const DEPENDENCY_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// Where a manifest's relative paths start, and what is inside the workspace.
struct Base {
    manifest_dir: PathBuf,
    workspace: PathBuf,
}

/// `manifest` (the text of the `Cargo.toml` in `manifest_dir`) with each
/// dependency `path` that is relative and leaves `workspace` made absolute:
/// in `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, the
/// same under `[target.*]`, `[workspace.dependencies]`, `[patch.*]` and
/// `[replace]`. `None` when nothing changes (or the text is not TOML, which
/// cargo reports itself).
pub fn absolutise_paths(manifest: &str, manifest_dir: &Path, workspace: &Path) -> Option<String> {
    let mut doc: DocumentMut = manifest.parse().ok()?;
    let base = Base {
        manifest_dir: resolved(manifest_dir),
        workspace: resolved(workspace),
    };
    let changed = rewrite_document(&mut doc, &base);
    changed.then(|| doc.to_string())
}

fn rewrite_document(doc: &mut DocumentMut, base: &Base) -> bool {
    let mut changed = dependency_tables(doc.as_table_mut(), base);
    changed |= within(doc.get_mut("workspace"), |ws| dependency_tables(ws, base));
    changed |= within(doc.get_mut("target"), |target| each_table(target, base));
    changed |= within(doc.get_mut("patch"), |patch| each_specs(patch, base));
    changed |= within(doc.get_mut("replace"), |replace| specs(replace, base));
    changed
}

/// `f` on `item` when it is a table, else nothing changed.
fn within(item: Option<&mut Item>, f: impl FnOnce(&mut dyn TableLike) -> bool) -> bool {
    item.and_then(Item::as_table_like_mut).is_some_and(f)
}

/// The dependency tables among `table`'s own entries.
fn dependency_tables(table: &mut dyn TableLike, base: &Base) -> bool {
    DEPENDENCY_TABLES.iter().fold(false, |changed, name| {
        within(table.get_mut(name), |deps| specs(deps, base)) | changed
    })
}

/// The dependency tables of each table in `tables` (`[target.<cfg>]`).
fn each_table(tables: &mut dyn TableLike, base: &Base) -> bool {
    tables.iter_mut().fold(false, |changed, (_, item)| {
        within(Some(item), |one| dependency_tables(one, base)) | changed
    })
}

/// The specs of each table in `tables` (`[patch.<registry>]`).
fn each_specs(tables: &mut dyn TableLike, base: &Base) -> bool {
    tables.iter_mut().fold(false, |changed, (_, item)| {
        within(Some(item), |one| specs(one, base)) | changed
    })
}

/// Every dependency spec of a dependency table.
fn specs(deps: &mut dyn TableLike, base: &Base) -> bool {
    deps.iter_mut().fold(false, |changed, (_, item)| {
        within(Some(item), |spec| absolutise(spec, base)) | changed
    })
}

/// One spec's `path`, when relative and outside the workspace.
fn absolutise(spec: &mut dyn TableLike, base: &Base) -> bool {
    let Some(item) = spec.get_mut("path") else {
        return false;
    };
    let Some(Value::String(written)) = item.as_value() else {
        return false;
    };
    let relative = Path::new(written.value());
    if relative.is_absolute() {
        return false;
    }
    let real = resolved(&lexical(&base.manifest_dir.join(relative)));
    if real.starts_with(&base.workspace) {
        return false;
    }
    let mut value = Value::from(real.to_string_lossy().into_owned());
    if let Some(old) = item.as_value() {
        *value.decor_mut() = old.decor().clone();
    }
    *item = Item::Value(value);
    true
}

/// `path` with `.` and `..` folded away by name, as cargo reads a manifest's
/// paths.
fn lexical(path: &Path) -> PathBuf {
    let mut folded = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                folded.pop();
            }
            other => folded.push(other),
        }
    }
    folded
}

/// Rewrite every `Cargo.toml` of the scratch copy `tree` of `workspace`
/// (the manifest at `tree/<rel>` is the project's `workspace/<rel>`).
pub fn absolutise_tree(workspace: &Path, tree: &Path) -> std::io::Result<()> {
    absolutise_dir(workspace, workspace, tree)
}

/// `copy` is the scratch copy of the project's directory `original`.
fn absolutise_dir(workspace: &Path, original: &Path, copy: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(copy)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_dir() {
            if name != "target" {
                absolutise_dir(workspace, &original.join(&name), &entry.path())?;
            }
        } else if name == "Cargo.toml" {
            absolutise_manifest(workspace, original, &entry.path())?;
        }
    }
    Ok(())
}

/// Rewrite one copied manifest, whose original is in `original`.
fn absolutise_manifest(workspace: &Path, original: &Path, copy: &Path) -> std::io::Result<()> {
    let text = std::fs::read_to_string(copy)?;
    match absolutise_paths(&text, original, workspace) {
        Some(rewritten) => std::fs::write(copy, rewritten),
        None => Ok(()),
    }
}
