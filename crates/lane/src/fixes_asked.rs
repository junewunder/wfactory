use jiff::Timestamp;
use rusqlite::{Connection, params};
use tracker::UnitId;

use crate::Error;
use crate::review::{REVIEW_STEP, ReviewRecord, Reviewed};
use crate::what_else::WhatElse;

const ASKED: &str = "
SELECT effect.id, effect.unit, unit.title, effect.attempt, effect.result, effect.ended_at
FROM effect JOIN unit ON unit.id = effect.unit
WHERE effect.kind = ?1 AND json_extract(effect.result, '$.reviewed') = 'fix'
ORDER BY effect.ended_at, effect.id";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixAsked {
    pub step: i64,
    pub unit: UnitId,
    pub unit_title: String,
    pub attempt: i64,
    pub findings: String,
    pub when_asked_what_else: bool,
    pub ended_at: Timestamp,
}

pub fn fixes_asked(store: &Connection) -> Result<Vec<FixAsked>, Error> {
    let mut query = store.prepare(ASKED)?;
    let mut rows = query.query(params![REVIEW_STEP])?;
    let mut asked = Vec::new();
    while let Some(row) = rows.next()? {
        let step = row.get(0)?;
        let result: String = row.get(4)?;
        let ended_at_ms: i64 = row.get(5)?;
        let corrupt = |column, value: String| Error::Corrupt {
            effect: step,
            column,
            value,
        };
        let Ok(ReviewRecord {
            reviewed: Reviewed::Fix { findings },
            what_else,
            ..
        }) = serde_json::from_str(&result)
        else {
            return Err(corrupt("result", result));
        };
        let when_asked_what_else = what_else.is_some();
        let findings = match what_else {
            None => findings,
            Some(WhatElse::More { findings }) => findings,
            Some(WhatElse::NothingMore | WhatElse::NoAnswer { .. }) => continue,
        };
        asked.push(FixAsked {
            step,
            unit: UnitId(row.get(1)?),
            unit_title: row.get(2)?,
            attempt: row.get(3)?,
            findings,
            when_asked_what_else,
            ended_at: Timestamp::from_millisecond(ended_at_ms)
                .map_err(|_| corrupt("ended_at", ended_at_ms.to_string()))?,
        });
    }
    Ok(asked)
}
