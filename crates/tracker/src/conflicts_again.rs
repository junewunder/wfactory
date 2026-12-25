use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;

use jiff::Timestamp;
use rusqlite::{Connection, params};

use crate::{Error, PULL_REQUEST_SYNC_STEP, UnitId};

const MOST_FILES_NAMED: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConflictsAgain {
    pub(crate) unit: UnitId,
    pub(crate) title: String,
    pub(crate) at: Timestamp,
    pub(crate) pull_request: u64,
    pub(crate) files: Vec<String>,
    same_files: bool,
}

struct Conflict {
    head: String,
    files: BTreeSet<String>,
}

impl Display for ConflictsAgain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = self.files[..self.files.len().min(MOST_FILES_NAMED)].join(", ");
        let which = if self.same_files {
            "The files in conflict both times"
        } else {
            "No file was in conflict both times. The files of either time"
        };
        write!(
            f,
            "pull request #{} is finished but conflicts with its base branch for the second time, so it needs its third full check. {which}: {shown}",
            self.pull_request
        )?;
        match self.files.len().saturating_sub(MOST_FILES_NAMED) {
            0 => Ok(()),
            more => write!(f, " and {more} more"),
        }
    }
}

pub(crate) fn met_conflicts_again(conn: &Connection) -> Result<Vec<ConflictsAgain>, Error> {
    let rows: Vec<(i64, String, u32, String, String, i64)> = conn
        .prepare_cached(
            "SELECT effect.unit, unit.title, json_extract(effect.input, '$.number'),
               json_extract(effect.input, '$.head'), json_extract(effect.result, '$.conflicted'),
               effect.ended_at
             FROM effect JOIN unit ON unit.id = effect.unit
             WHERE effect.kind = ?1 AND effect.result IS NOT NULL
               AND json_extract(effect.input, '$.merge_base_branch')
               AND json_array_length(effect.result, '$.conflicted') > 0
             ORDER BY effect.id",
        )?
        .query_map(params![PULL_REQUEST_SYNC_STEP], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut met: BTreeMap<(i64, u32), Vec<Conflict>> = BTreeMap::new();
    let mut again = Vec::new();
    for (unit, title, number, head, files, ended_at) in rows {
        let earlier = met.entry((unit, number)).or_default();
        if earlier.iter().any(|conflict| conflict.head == head) {
            continue;
        }
        let files: BTreeSet<String> = serde_json::from_str(&files)?;
        if let [first] = earlier.as_slice() {
            let both: Vec<String> = first.files.intersection(&files).cloned().collect();
            let same_files = !both.is_empty();
            again.push(ConflictsAgain {
                unit: UnitId(unit),
                title,
                at: Timestamp::from_millisecond(ended_at).map_err(|_| Error::CorruptTime {
                    table: "effect",
                    column: "ended_at",
                    value: ended_at,
                })?,
                pull_request: u64::from(number),
                files: if same_files {
                    both
                } else {
                    first.files.union(&files).cloned().collect()
                },
                same_files,
            });
        }
        earlier.push(Conflict { head, files });
    }
    Ok(again)
}
