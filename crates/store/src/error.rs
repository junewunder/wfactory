use machines::Illegal;

pub fn install_wf(revision: &str) -> String {
    let install = "cargo install --git https://github.com/junewunder/wfactory";
    if revision.len() == 40 && revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        format!("{install} --rev {revision} plain-wf")
    } else {
        format!("{install} plain-wf")
    }
}

const REFUSED_WRITES: [i32; 3] = [
    rusqlite::ffi::SQLITE_IOERR_WRITE,
    rusqlite::ffi::SQLITE_IOERR_SHMOPEN,
    rusqlite::ffi::SQLITE_IOERR_SHMSIZE,
];

pub fn is_a_refused_write(error: &rusqlite::Error) -> bool {
    error.sqlite_error().is_some_and(|failure| {
        failure.code == rusqlite::ErrorCode::DiskFull
            || REFUSED_WRITES.contains(&failure.extended_code)
    })
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "the state database is at schema version {found}, newer than this wf understands ({supported}). Upgrade wf with\n{install}"
    )]
    SchemaTooNew {
        found: i64,
        supported: i64,
        install: String,
    },
    #[error("{0}")]
    Moved(crate::Moved),
    #[error(
        "the state database is at schema version {found}, and run {run} is open on {}. This wf build understands schema {supported}: opening the database would migrate it, and the run's wf build could not open it again. Nothing was changed. Either run up from this wf build, which migrates the database and moves the run onto this build, or set WF_STATE_DIR to another directory to use this wf build on a state of its own. A build from a branch that has not landed belongs on a state of its own in any case: its migration can take the number another gets when it lands",
        .build.as_deref().map_or_else(|| String::from("a wf build it does not name"), |build| format!("wf build {build}"))
    )]
    RunOnAnotherBuild {
        run: i64,
        build: Option<String>,
        found: i64,
        supported: i64,
    },
    #[error(
        "the run is being moved back to the wf build and store it had before, and nothing opens the state database until that is done. If no up --back is running, the last one was cut off: run up --back again to finish it"
    )]
    MovingBack,
    #[error(
        "what was done since the move cannot be carried into the kept store: table {table}: {why}"
    )]
    CannotCarry { table: String, why: String },
    #[error(
        "the state database is still open to its lanes: shut it before another takes its place"
    )]
    SwapOfAnOpenStore,
    #[error(
        "another process is still reading the state database, so the kept one cannot take its place yet"
    )]
    StillRead,
    #[error("cannot {what} {}: {source}", path.display())]
    Io {
        what: &'static str,
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("the state database has no store id in its meta table: it was not made by wf")]
    NoStoreId,
    #[error(transparent)]
    Illegal(#[from] Illegal),
    #[error("{table} {id}: column {column} holds {value:?}, which is not a valid value")]
    Corrupt {
        table: &'static str,
        id: i64,
        column: &'static str,
        value: String,
    },
    #[error(transparent)]
    BeforeTheMove(Box<dyn std::error::Error + Send + Sync>),
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl Error {
    pub fn is_damage(&self) -> bool {
        match self {
            Error::NoStoreId | Error::Corrupt { .. } => true,
            Error::Sqlite(error) => matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
            ),
            _ => false,
        }
    }
}
