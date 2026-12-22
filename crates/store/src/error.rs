use machines::Illegal;

pub fn install_wf(revision: &str) -> String {
    let install = "cargo install --git https://github.com/junewunder/wfactory";
    if revision.len() == 40 && revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        format!("{install} --rev {revision} wf")
    } else {
        format!("{install} wf")
    }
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
        "the state database is at schema version {found}, and run {run} is open on {}. This wf build understands schema {supported}: opening the database would migrate it, and the run's wf build could not open it again. Nothing was changed. Either run up from this wf build, which migrates the database and moves the run onto this build, or set WF_STATE_DIR to another directory to use this wf build on a state of its own",
        .build.as_deref().map_or_else(|| String::from("a wf build it does not name"), |build| format!("wf build {build}"))
    )]
    RunOnAnotherBuild {
        run: i64,
        build: Option<String>,
        found: i64,
        supported: i64,
    },
    #[error("the state database is at schema version {found}, which no wf ever wrote")]
    SchemaUnknown { found: i64 },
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
