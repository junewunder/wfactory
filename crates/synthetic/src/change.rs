use std::collections::BTreeSet;
use std::fmt;
use std::io::ErrorKind;
use std::path::Path;

use crate::Error;
use crate::git::git;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChangeId(pub(crate) String);

impl ChangeId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ChangeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meeting {
    Merges,
    Conflicts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Independent,
    SameFile { with: ChangeId, meeting: Meeting },
    Chained { after: Option<ChangeId> },
    Breaks { with: ChangeId, repair: Edit },
    Crowd { with: Vec<ChangeId> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    Write {
        path: String,
        text: String,
    },
    ReplaceLine {
        path: String,
        old: String,
        new: String,
    },
    AppendLine {
        path: String,
        line: String,
    },
}

impl Edit {
    pub fn path(&self) -> &str {
        match self {
            Edit::Write { path, .. }
            | Edit::ReplaceLine { path, .. }
            | Edit::AppendLine { path, .. } => path,
        }
    }

    fn apply(&self, tree: &Path) -> Result<(), Error> {
        let at = tree.join(self.path());
        let text = match self {
            Edit::Write { text, .. } => text.clone(),
            Edit::AppendLine { line, .. } => {
                let text = read(&at)?;
                if has_line(&text, line) {
                    return Ok(());
                }
                format!("{text}{line}\n")
            }
            Edit::ReplaceLine { old, new, .. } => {
                let text = read(&at)?;
                if !has_line(&text, old) {
                    if has_line(&text, new) {
                        return Ok(());
                    }
                    return Err(Error::LineGone {
                        path: at,
                        old: old.clone(),
                        new: new.clone(),
                    });
                }
                text.lines()
                    .map(|line| if line == old { new } else { line })
                    .flat_map(|line| [line, "\n"])
                    .collect()
            }
        };
        write(&at, &text)
    }

    fn is_held_by(&self, tree: &Path) -> Result<bool, Error> {
        let at = tree.join(self.path());
        let held = match std::fs::read_to_string(&at) {
            Ok(held) => held,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(source) => {
                return Err(Error::Io {
                    what: "read",
                    path: at,
                    source,
                });
            }
        };
        Ok(match self {
            Edit::Write { text, .. } => held == *text,
            Edit::ReplaceLine { old, new, .. } => has_line(&held, new) && !has_line(&held, old),
            Edit::AppendLine { line, .. } => has_line(&held, line),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: ChangeId,
    pub title: String,
    pub kind: Kind,
    pub edits: Vec<Edit>,
}

impl Change {
    pub fn apply(&self, tree: &Path) -> Result<(), Error> {
        self.edits.iter().try_for_each(|edit| edit.apply(tree))
    }

    pub fn repair(&self, tree: &Path) -> Result<(), Error> {
        match &self.kind {
            Kind::Breaks { repair, .. } => repair.apply(tree),
            _ => Err(Error::NoRepair {
                change: self.id.clone(),
            }),
        }
    }

    pub fn is_held_by(&self, tree: &Path) -> Result<bool, Error> {
        for edit in &self.edits {
            if !edit.is_held_by(tree)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn commit(&self, tree: &Path) -> Result<String, Error> {
        self.apply(tree)?;
        let paths: BTreeSet<&str> = self.edits.iter().map(Edit::path).collect();
        let add: Vec<&str> = ["add", "--"].into_iter().chain(paths).collect();
        git(tree, &add)?;
        let message = format!("{} ({})", self.title, self.id);
        git(tree, &["commit", "-q", "-m", &message])?;
        git(tree, &["rev-parse", "HEAD"])
    }
}

fn has_line(text: &str, wanted: &str) -> bool {
    text.lines().any(|line| line == wanted)
}

fn read(path: &Path) -> Result<String, Error> {
    std::fs::read_to_string(path).map_err(|source| Error::Io {
        what: "read",
        path: path.to_owned(),
        source,
    })
}

pub(crate) fn write(path: &Path, text: &str) -> Result<(), Error> {
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, text))
        .map_err(|source| Error::Io {
            what: "write",
            path: path.to_owned(),
            source,
        })
}
