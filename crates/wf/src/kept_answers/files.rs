use std::collections::BTreeMap;
use std::fmt::Write;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

const GIT: &str = ".git";
const WILD: [char; 5] = ['*', '?', '[', '{', '\\'];

#[derive(Debug, Clone)]
pub(crate) struct Patterns {
    matching: GlobSet,
    begin_at: Vec<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Files(BTreeMap<PathBuf, Seen>);

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Seen {
    pub(super) digest: String,
    changed: Vec<Stamp>,
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    changed_at: (i64, i64),
}

impl From<&std::fs::Metadata> for Stamp {
    fn from(metadata: &std::fs::Metadata) -> Stamp {
        Stamp {
            device: metadata.dev(),
            inode: metadata.ino(),
            changed_at: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

impl Patterns {
    pub(crate) fn new(patterns: &[String]) -> Result<Patterns, String> {
        let mut matching = GlobSetBuilder::new();
        let mut begin_at: Vec<PathBuf> = Vec::new();
        for pattern in patterns {
            let unusable = |why: &dyn std::fmt::Display| {
                format!(
                    "the pattern {pattern:?} in reads cannot be used: {why}. Write it from the top of the checkout, such as \"src/**/*.rs\""
                )
            };
            let named = pattern.strip_suffix('/').unwrap_or(pattern);
            if named.starts_with('!') {
                return Err(unusable(&"a pattern only adds files"));
            }
            if named.split('/').any(|part| matches!(part, "" | "." | "..")) {
                return Err(unusable(&"it has an empty part, a . or a .."));
            }
            if named.split('/').any(|part| part == GIT) {
                return Err(unusable(&"git's own folder does not count"));
            }
            for glob in [named.to_owned(), format!("{named}/**")] {
                let glob = GlobBuilder::new(&glob)
                    .literal_separator(true)
                    .build()
                    .map_err(|error| unusable(error.kind()))?;
                matching.add(glob);
            }
            begin_at.push(
                named
                    .split('/')
                    .take_while(|part| !part.contains(WILD))
                    .collect(),
            );
        }
        begin_at.sort();
        begin_at.dedup();
        Ok(Patterns {
            matching: matching.build().map_err(|error| error.to_string())?,
            begin_at,
        })
    }

    pub(super) fn files_in(&self, top: &Path, state_dir: &Path) -> anyhow::Result<Files> {
        let state_dir = state_dir.canonicalize().ok();
        let mut found = BTreeMap::new();
        let mut folders = Vec::new();
        for begins in &self.begin_at {
            let at = top.join(begins);
            match std::fs::metadata(&at) {
                Ok(metadata) if metadata.is_dir() => folders.push(begins.clone()),
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
                        && at.symlink_metadata().is_err() => {}
                _ => self.count(top, begins.clone(), &mut found)?,
            }
        }
        while let Some(folder) = folders.pop() {
            let at = top.join(&folder);
            let unlisted = || format!("cannot list {}", at.display());
            for entry in std::fs::read_dir(&at).with_context(unlisted)? {
                let entry = entry.with_context(unlisted)?;
                let path = folder.join(entry.file_name());
                let kind = entry.file_type().with_context(unlisted)?;
                if !kind.is_dir() {
                    let leads_to_a_folder = kind.is_symlink() && entry.path().is_dir();
                    if leads_to_a_folder {
                        found.insert(path, Seen::of(&entry.path())?);
                    } else {
                        self.count(top, path, &mut found)?;
                    }
                    continue;
                }
                let is_the_state = state_dir.as_ref().is_some_and(|state_dir| {
                    state_dir.file_name() == Some(&entry.file_name())
                        && entry.path().canonicalize().ok().as_ref() == Some(state_dir)
                });
                if entry.file_name() != GIT && !is_the_state {
                    folders.push(path);
                }
            }
        }
        Ok(Files(found))
    }

    fn count(
        &self,
        top: &Path,
        path: PathBuf,
        found: &mut BTreeMap<PathBuf, Seen>,
    ) -> anyhow::Result<()> {
        let is_gits = path.components().next_back() == Some(Component::Normal(GIT.as_ref()));
        if self.matching.is_match(&path) && !is_gits && !found.contains_key(&path) {
            let seen = Seen::of(&top.join(&path))?;
            found.insert(path, seen);
        }
        Ok(())
    }
}

impl Files {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn listed(&self) -> String {
        self.0
            .iter()
            .fold(String::new(), |mut listed, (path, seen)| {
                let _ = writeln!(listed, "{path:?} {}", seen.digest);
                listed
            })
    }
}

impl Seen {
    pub(super) fn of(file: &Path) -> anyhow::Result<Seen> {
        let unread = || format!("cannot look at {}", file.display());
        let itself = file.symlink_metadata().with_context(unread)?;
        let mut changed = vec![Stamp::from(&itself)];
        if itself.is_symlink() {
            match file.metadata() {
                Ok(behind) if !behind.is_dir() => changed.push(Stamp::from(&behind)),
                _ => {
                    let leads_to = file.read_link().with_context(unread)?;
                    return Ok(Seen {
                        digest: format!("a link to {leads_to:?}"),
                        changed,
                    });
                }
            }
        }
        Ok(Seen {
            digest: cache::content_of(file)?,
            changed,
        })
    }
}
