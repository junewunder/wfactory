use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "the log database is at schema version {found}, newer than this wf understands ({supported}): upgrade wf"
    )]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("the log database is at schema version {found}, which no wf ever wrote")]
    SchemaUnknown { found: i64 },
    #[error("the path {0} is not UTF-8, so it cannot be attached")]
    PathNotUtf8(PathBuf),
    #[error("cannot start the log writer thread: {0}")]
    Spawn(#[source] std::io::Error),
    #[error(
        "another process reads the log, so its write-ahead file still holds what was removed: run the same command again to finish"
    )]
    StillRead,
    #[error("the log database: {error}\n{exist}")]
    Unprepared {
        error: rusqlite::Error,
        exist: String,
    },
    #[error("no table or view is called {name}: there are {there_are}")]
    NoTable { name: String, there_are: String },
    #[error("the log database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}
