use std::path::PathBuf;

use crate::ChangeId;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot {what} {}: {source}", path.display())]
    Io {
        what: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(
        "{} is not UTF-8, so git cannot be given it as a remote: make the repository in another directory",
        path.display()
    )]
    NotUtf8 { path: PathBuf },
    #[error("cannot run git {args} in {}: {source}", dir.display())]
    GitUnstarted {
        args: String,
        dir: PathBuf,
        source: std::io::Error,
    },
    #[error("git {args} in {} failed: {said}", dir.display())]
    GitFailed {
        args: String,
        dir: PathBuf,
        said: String,
    },
    #[error(
        "{} holds neither the line {old:?} nor the line {new:?} that replaces it: apply the change to a tree of the repository its script made",
        path.display()
    )]
    LineGone {
        path: PathBuf,
        old: String,
        new: String,
    },
    #[error(
        "the script makes no conflict between {one} and {other}: settle takes the two changes of a pair whose kind is SameFile with Meeting::Conflicts"
    )]
    NoConflict { one: ChangeId, other: ChangeId },
    #[error(
        "the script has no repair for {change}, which breaks no other change: repair takes a change whose kind is Breaks"
    )]
    NoRepair { change: ChangeId },
}
