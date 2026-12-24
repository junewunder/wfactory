use std::fmt::{Display, Formatter};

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
    pub picked: Option<Vec<Pick>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick<Text = String> {
    pub what: Text,
    pub other_choice: Text,
}

impl<Text: Display> Display for Pick<Text> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let Pick { what, other_choice } = self;
        write!(f, "{what} (the other choice: {other_choice})")
    }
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
