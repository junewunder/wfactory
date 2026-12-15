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
    #[error("a kept file's path {path} leaves the folder it is copied into through {through}")]
    WritesOutsideTree { path: String, through: String },
    #[error(
        "a build's kept file {path} would be written over a file already at that path in {}: a build keeps only files its tree did not already hold there",
        into.display()
    )]
    KeptPathTaken { path: String, into: PathBuf },
}
