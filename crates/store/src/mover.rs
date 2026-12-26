use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::OnceLock;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{Error, open_read_only, version_of, wfactory_rev};

pub const MOVER_KEY: &str = "schema_wf";

static THIS_PROGRAM: OnceLock<Packed> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packed {
    pub packed_as: Option<String>,
    pub reads_formats: RangeInclusive<u64>,
}

impl Packed {
    pub fn is_this_program(self) {
        let _ = THIS_PROGRAM.set(self);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mover {
    pub schema: i64,
    pub version: String,
    pub revision: String,
    pub packed_as: Option<String>,
    pub reads_formats: Option<RangeInclusive<u64>>,
}

pub(crate) fn this_program_moving_to(schema: i64) -> String {
    let this = THIS_PROGRAM.get();
    serde_json::json!(Mover {
        schema,
        version: String::from(env!("CARGO_PKG_VERSION")),
        revision: String::from(wfactory_rev()),
        packed_as: this.and_then(|this| this.packed_as.clone()),
        reads_formats: this.map(|this| this.reads_formats.clone()),
    })
    .to_string()
}

pub fn mover_of(live: &Path) -> Result<Option<Mover>, Error> {
    recorded_in(&open_read_only(live)?)
}

fn recorded_in(conn: &Connection) -> Result<Option<Mover>, Error> {
    let recorded: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [MOVER_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let schema = version_of(conn)?;
    Ok(recorded
        .and_then(|text| serde_json::from_str(&text).ok())
        .filter(|mover: &Mover| mover.schema == schema))
}
