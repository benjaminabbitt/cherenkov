//! Read-only `SourceReader` over a project directory. There is no write
//! path: this adapter only lists and reads.

use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use cherenkov_mutation::profile::Profile;
use cherenkov_mutation::syntax::LanguageId;
use cherenkov_run_ports::source::SourceReader;
use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::{DirEntry, WalkBuilder};

struct LanguageFiles {
    extensions: Vec<String>,
    exclude: GlobSet,
}

pub struct FsSourceReader {
    root: PathBuf,
    languages: BTreeMap<LanguageId, LanguageFiles>,
}

/// A name no real file has, for asking "would anything under this directory
/// be excluded wholesale?" (`**/target/**` matches `target/<probe>`).
const DIR_PROBE: &str = "cherenkov-dir-probe";

impl FsSourceReader {
    /// `profiles` supply each language's extensions and exclude globs.
    pub fn new(root: impl Into<PathBuf>, profiles: &[Profile]) -> io::Result<Self> {
        let root = root.into();
        let meta = std::fs::metadata(&root)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a directory", root.display()),
            ));
        }
        let mut languages = BTreeMap::new();
        for p in profiles {
            let mut set = GlobSetBuilder::new();
            for pattern in &p.files.exclude {
                let glob = Glob::new(pattern).map_err(|e| {
                    io::Error::new(io::ErrorKind::InvalidInput, format!("{}: {e}", p.lang))
                })?;
                set.add(glob);
            }
            let exclude = set
                .build()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            languages.insert(
                p.lang.clone(),
                LanguageFiles {
                    extensions: p.files.extensions.clone(),
                    exclude,
                },
            );
        }
        Ok(FsSourceReader { root, languages })
    }
}

impl LanguageFiles {
    /// Whether `path` (relative to the root) has one of the language's
    /// extensions and no exclude glob removes it.
    fn wants(&self, path: &Path) -> bool {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        self.extensions.iter().any(|x| x == ext) && !self.exclude.is_match(path)
    }
}

impl FsSourceReader {
    fn relative(&self, path: &Path) -> PathBuf {
        path.strip_prefix(&self.root)
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    /// The project's entries that no ignore file removes (`.gitignore`,
    /// `.ignore`, git's `info/exclude` and global excludes, and those of the
    /// root's parents), with the directories an exclude glob removes
    /// entirely pruned. Ignore files count with or without a `.git`
    /// directory (`require_git(false)`, as ripgrep's `--no-require-git`): a
    /// project that is not (yet) a repository, or a copy of one, plans the
    /// files it would as one. Hidden directories are walked, `.git`'s not.
    fn walk(&self, files: &LanguageFiles) -> impl Iterator<Item = Result<DirEntry, ignore::Error>> {
        let (root, exclude) = (self.root.clone(), files.exclude.clone());
        WalkBuilder::new(&self.root)
            .follow_links(false)
            .hidden(false)
            .require_git(false)
            .filter_entry(move |e| {
                let relative = e.path().strip_prefix(&root).unwrap_or(Path::new(""));
                e.depth() == 0
                    || !e.file_type().is_some_and(|t| t.is_dir())
                    || (e.file_name() != ".git" && !exclude.is_match(relative.join(DIR_PROBE)))
            })
            .build()
    }
}

impl SourceReader for FsSourceReader {
    fn list(&self, lang: &LanguageId) -> io::Result<Vec<PathBuf>> {
        let files = self.languages.get(lang).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("no profile for language {lang}"),
            )
        })?;
        let mut out = Vec::new();
        for entry in self.walk(files) {
            let entry = match entry {
                Ok(entry) => entry,
                // An ignore file with a line that is no pattern says so as an
                // error of its own; the files are still listed.
                Err(e) if e.io_error().is_none() => continue,
                Err(e) => return Err(io::Error::other(e)),
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let path = self.relative(entry.path());
            if files.wants(&path) {
                out.push(path);
            }
        }
        out.sort();
        Ok(out)
    }

    fn read(&self, rel: &Path) -> io::Result<Arc<str>> {
        let confined = rel
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !confined {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is outside the project root", rel.display()),
            ));
        }
        Ok(Arc::from(std::fs::read_to_string(self.root.join(rel))?))
    }
}
