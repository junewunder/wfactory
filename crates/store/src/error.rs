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
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}
