use lane::ObservedUnread;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use wf::UnitId;

pub const TOLD_OWNER: &str = "told_owner";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    #[serde(rename = "try")]
    pub to_try: String,
    pub shows: String,
    pub scope: Scope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    AsAsked,
    Narrower { left_out: String },
    Wider { added: String },
}

pub(crate) fn told_in(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
) -> Result<Option<Told>, ObservedUnread> {
    Ok(lane::last_observed::<Option<Told>>(conn, unit, attempt, TOLD_OWNER)?.flatten())
}
