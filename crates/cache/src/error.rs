use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(#[from] store::Error),
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("cannot read or write an entry's record as JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("cannot {what} {}: {source}", path.display())]
    Io {
        what: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Each(#[from] kept_results::Problem),
    #[error("a kept file's path {path} leaves the folder it is copied into through {through}")]
    WritesOutsideTree { path: String, through: String },
    #[error(
        "a build's kept file {path} would be written over a file already at that path in {}: a build keeps only files its tree did not already hold there",
        into.display()
    )]
    KeptPathTaken { path: String, into: PathBuf },
    #[error(
        "{} holds no wf state database: open the cache on the state folder of the factory whose store it shares",
        path.display()
    )]
    NoStateFolder { path: PathBuf },
    #[error("a key needs a name, which `cache why` and `cache list` show")]
    UnnamedKey,
    #[error(
        "{} is no copy of a cache entry: it holds no {} file, which `copy_to` and `commit` leave in the folder they fill",
        path.display(),
        crate::COPIED_KEY_FILE
    )]
    NotACopy { path: PathBuf },
    #[error(
        "{} is a copy of the entry under key {key}, which the cache no longer holds: build that entry again and copy it anew",
        path.display()
    )]
    CopyOfNoEntry { path: PathBuf, key: String },
    #[error(
        "{} is no longer the entry it was copied from: its {file} differs, so it cannot stand for that entry; copy the entry again",
        path.display()
    )]
    CopyChanged { path: PathBuf, file: String },
    #[error(
        "{} is neither a file, a folder nor a link, so wf cannot hash it into a key",
        path.display()
    )]
    NotAFileOrFolder { path: PathBuf },
    #[error("the entry under key {key} was pruned while it was held: open the entry again")]
    Pruned { key: String },
    #[error("nothing was committed: {why}")]
    NotKept { why: String },
    #[error(
        "nothing was committed: {} changed after the key was made from it, so what was written may not be of the inputs the key names; make the key again and write it again",
        path.display()
    )]
    InputChanged { path: PathBuf },
    #[error("the key {key} is no longer this writer's: nothing was committed under it")]
    NoLongerWriter { key: String },
    #[error(
        "{text:?} is not a cache key: a key is the 64 hex characters `Key::hex` gives, and a copy's .wf-cache-entry holds one"
    )]
    NotAKey { text: String },
    #[error("{} is not a folder: commit takes the folder whose files become the entry", path.display())]
    NotAFolder { path: PathBuf },
    #[error(
        "{} holds files and is no copy of a cache entry, so the cache will not empty it: give copy_to and get_or_build a folder of their own, which they empty and fill with exactly the entry",
        path.display()
    )]
    NotTheCachesFolder { path: PathBuf },
}
