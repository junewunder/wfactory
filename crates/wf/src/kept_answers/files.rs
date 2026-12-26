use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};

const GIT: &str = ".git";
const ANY_DEPTH: &str = "**";
const WILD: [char; 5] = ['*', '?', '[', '{', '\\'];

#[derive(Debug, Clone)]
pub(crate) struct Patterns {
    matching: GlobSet,
    links_gone_through: GlobSet,
    begin_at: Vec<PathBuf>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Files {
    matching: BTreeMap<PathBuf, Seen>,
    linked_folders: BTreeMap<PathBuf, Seen>,
    looked_in: BTreeMap<PathBuf, Vec<Stamp>>,
}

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

impl Stamp {
    fn of_a_folder(folder: &Path) -> anyhow::Result<Vec<Stamp>> {
        let unread = || format!("cannot look at {}", folder.display());
        let itself = folder.symlink_metadata().with_context(unread)?;
        let behind = folder.metadata().with_context(unread)?;
        Ok(vec![Stamp::from(&itself), Stamp::from(&behind)])
    }
}

fn glob(pattern: &str) -> Result<Glob, globset::Error> {
    GlobBuilder::new(pattern).literal_separator(true).build()
}

impl Patterns {
    pub(crate) fn new(patterns: &[String]) -> Result<Patterns, String> {
        let mut matching = GlobSetBuilder::new();
        let mut links_gone_through = GlobSetBuilder::new();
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
            for whole in [named.to_owned(), format!("{named}/**")] {
                matching.add(glob(&whole).map_err(|error| unusable(error.kind()))?);
            }
            let parts: Vec<&str> = named.split('/').collect();
            if parts.iter().any(|part| glob(part).is_err()) {
                return Err(unusable(
                    &"it has a / inside { } or [ ], so write one pattern for each choice",
                ));
            }
            let is_wild = |part: &&str| part.contains(WILD);
            let plain = parts.iter().position(is_wild).unwrap_or(parts.len());
            let before_any_depth = parts
                .iter()
                .position(|part| part.contains(ANY_DEPTH))
                .unwrap_or(parts.len());
            for end in plain + 1..=before_any_depth {
                let leading = parts[..end].join("/");
                links_gone_through.add(glob(&leading).map_err(|error| unusable(error.kind()))?);
            }
            begin_at.push(parts[..plain].iter().collect());
        }
        begin_at.sort();
        begin_at.dedup();
        Ok(Patterns {
            matching: matching.build().map_err(|error| error.to_string())?,
            links_gone_through: links_gone_through
                .build()
                .map_err(|error| error.to_string())?,
            begin_at,
        })
    }

    pub(super) fn files_in(&self, top: &Path, state_dir: &Path) -> anyhow::Result<Files> {
        let state_dir = state_dir.canonicalize().ok();
        let mut found = Files::default();
        let mut folders = Vec::new();
        for begins in &self.begin_at {
            let at = top.join(begins);
            match std::fs::metadata(&at) {
                Ok(metadata) if metadata.is_dir() => folders.push(begins.clone()),
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
                        && at.symlink_metadata().is_err() =>
                {
                    let would_come_in = begins.ancestors().skip(1);
                    if let Some(folder) = would_come_in.into_iter().find(|it| top.join(it).is_dir())
                    {
                        found.look_in(top, folder)?;
                    }
                }
                _ => self.count(top, begins.clone(), &mut found)?,
            }
        }
        let mut listed = BTreeSet::new();
        while let Some(folder) = folders.pop() {
            if !listed.insert(folder.clone()) {
                continue;
            }
            found.look_in(top, &folder)?;
            let at = top.join(&folder);
            let unlisted = || format!("cannot list {}", at.display());
            for entry in std::fs::read_dir(&at).with_context(unlisted)? {
                let entry = entry.with_context(unlisted)?;
                let path = folder.join(entry.file_name());
                let kind = entry.file_type().with_context(unlisted)?;
                let is_a_linked_folder = kind.is_symlink() && entry.path().is_dir();
                if !kind.is_dir() && !is_a_linked_folder {
                    self.count(top, path, &mut found)?;
                    continue;
                }
                if is_a_linked_folder {
                    let seen = Seen::of(&entry.path())?;
                    found.linked_folders.insert(path.clone(), seen);
                    if !self.links_gone_through.is_match(&path) {
                        continue;
                    }
                }
                let may_be_the_state = is_a_linked_folder
                    || state_dir.as_ref().and_then(|dir| dir.file_name())
                        == Some(&entry.file_name());
                let leads_to = if may_be_the_state {
                    entry.path().canonicalize().with_context(unlisted)?
                } else {
                    path.clone()
                };
                let is_gits = entry.file_name() == GIT || leads_to.ends_with(GIT);
                if !is_gits && state_dir.as_ref() != Some(&leads_to) {
                    folders.push(path);
                }
            }
        }
        Ok(found)
    }

    fn count(&self, top: &Path, path: PathBuf, found: &mut Files) -> anyhow::Result<()> {
        let is_gits = path.components().next_back() == Some(Component::Normal(GIT.as_ref()));
        if self.matching.is_match(&path) && !is_gits && !found.matching.contains_key(&path) {
            let seen = Seen::of(&top.join(&path))?;
            found.matching.insert(path, seen);
        }
        Ok(())
    }
}

impl Files {
    pub(super) fn is_empty(&self) -> bool {
        self.matching.is_empty()
    }

    fn look_in(&mut self, top: &Path, folder: &Path) -> anyhow::Result<()> {
        if !self.looked_in.contains_key(folder) {
            let stamps = Stamp::of_a_folder(&top.join(folder))?;
            self.looked_in.insert(folder.to_owned(), stamps);
        }
        Ok(())
    }

    pub(super) fn listed(&self) -> String {
        self.matching.iter().chain(&self.linked_folders).fold(
            String::new(),
            |mut listed, (path, seen)| {
                let _ = writeln!(listed, "{path:?} {}", seen.digest);
                listed
            },
        )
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
