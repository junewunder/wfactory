use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, named_params, params};
use store::Store;
use tracker::{
    On, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, PULL_REQUEST_SYNC_STEP, Stands, UnitId,
};

use crate::Error;
use crate::pull_request::{
    AWAITS_A_REVIEW, PR_PROBE, PULL_REQUEST_PUSH_STEP, PrSaid, STACK_LANDER_PR_PROBE,
};
use crate::sent_back::{SentBack, sent_back};

pub const LANDING_LIMIT: SignedDuration = SignedDuration::from_mins(45);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unlanded {
    pub unit: UnitId,
    pub title: String,
    pub pull_request: u32,
    pub passed_at: Timestamp,
    pub waits_since: Timestamp,
    pub seen_unlanded_at: Timestamp,
    pub sent_back: SentBack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotOver {
    pub unit: UnitId,
    pub pull_request: u32,
    pub passed_at: Timestamp,
}

const PASSED_AND_NOT_SENT_BACK: &str = "
    SELECT unit.id, unit.title, opened.id, json_extract(opened.result, '$.number'),
        (SELECT min(earlier.ended_at) FROM effect AS earlier
         WHERE earlier.unit = unit.id AND earlier.kind = :opened AND earlier.result IS NOT NULL
           AND json_extract(earlier.result, '$.number') = json_extract(opened.result, '$.number')),
        (SELECT max(again.ended_at) FROM effect AS again
         WHERE again.unit = unit.id AND again.attempt = unit.attempt
           AND again.kind IN (:opened, :pushed) AND again.result IS NOT NULL)
    FROM unit CROSS JOIN effect AS opened
      ON opened.unit = unit.id AND opened.attempt = unit.attempt
    WHERE unit.state IN ('claimed', 'waiting')
      AND opened.kind = :opened AND opened.result IS NOT NULL
      AND NOT EXISTS (
        SELECT 1 FROM effect AS later
        WHERE later.unit = unit.id AND later.attempt = unit.attempt
          AND (later.kind = :landed OR (later.kind = :sent_back AND NOT EXISTS (
            SELECT 1 FROM effect AS pushed
            WHERE pushed.unit = unit.id AND pushed.attempt = unit.attempt
              AND pushed.kind = :pushed AND pushed.result IS NOT NULL
              AND pushed.seq > later.seq))))";

pub fn unlanded(store: &Store, now: Timestamp) -> Result<Vec<Unlanded>, Error> {
    let conn = store.sql()?;
    let passed: Vec<(i64, String, i64, u32, i64, i64)> = conn
        .prepare(PASSED_AND_NOT_SENT_BACK)?
        .query_map(
            named_params! {
                ":opened": PULL_REQUEST_STEP,
                ":landed": PULL_REQUEST_LANDED_STEP,
                ":sent_back": PULL_REQUEST_SYNC_STEP,
                ":pushed": PULL_REQUEST_PUSH_STEP,
            },
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )?
        .collect::<Result<_, _>>()?;
    let mut unlanded = Vec::new();
    for (unit, title, effect, pull_request, passed_at, waits_since) in passed {
        let unit = UnitId(unit);
        if let Some(seen_unlanded_at) = seen_unlanded_at(conn, unit, now)? {
            unlanded.push(Unlanded {
                unit,
                title,
                pull_request,
                passed_at: time(effect, "ended_at", passed_at)?,
                waits_since: time(effect, "ended_at", waits_since)?,
                seen_unlanded_at,
                sent_back: sent_back(conn, unit, pull_request)?,
            });
        }
    }
    unlanded.sort_by_key(|unit| (unit.passed_at, unit.unit));
    Ok(unlanded)
}

const PASSED: &str = "
    SELECT unit.id, unit.state, opened.id, json_extract(opened.result, '$.number'), opened.ended_at
    FROM effect AS opened JOIN unit ON unit.id = opened.unit
    WHERE opened.kind = ?1 AND opened.result IS NOT NULL ORDER BY opened.id";

pub fn not_over(store: &Store) -> Result<Vec<NotOver>, Error> {
    let passes: Vec<(i64, String, i64, u32, i64)> = store
        .sql()?
        .prepare(PASSED)?
        .query_map(params![PULL_REQUEST_STEP], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut newest: BTreeMap<i64, (u32, BTreeMap<u32, Timestamp>)> = BTreeMap::new();
    for (unit, state, effect, pull_request, passed_at) in passes {
        if state.parse::<State>().is_ok_and(|state| state.is_final()) {
            continue;
        }
        let passed_at = time(effect, "ended_at", passed_at)?;
        let (last, first_passes) = newest.entry(unit).or_default();
        *last = pull_request;
        first_passes.entry(pull_request).or_insert(passed_at);
    }
    Ok(newest
        .into_iter()
        .filter_map(|(unit, (pull_request, first_passes))| {
            Some(NotOver {
                unit: UnitId(unit),
                pull_request,
                passed_at: *first_passes.get(&pull_request)?,
            })
        })
        .collect())
}

fn seen_unlanded_at(
    conn: &Connection,
    unit: UnitId,
    now: Timestamp,
) -> Result<Option<Timestamp>, Error> {
    let Some(waiting) = tracker::wait_of(conn, unit, now)? else {
        return Ok(Some(now));
    };
    let mut seen = now;
    for thing in &waiting.things {
        if thing.on.waits_on_the_owner() && !thing.stands.ended() {
            return Ok(None);
        }
        let On::Probe { name, arg } = &thing.on else {
            continue;
        };
        if name != PR_PROBE && name != STACK_LANDER_PR_PROBE {
            continue;
        }
        match &thing.stands {
            Stands::ProbeMet { detail } => match said_in(unit, detail) {
                None | Some(PrSaid::ChecksPassed | PrSaid::Moved { .. }) => {}
                Some(_) => return Ok(None),
            },
            _ => {
                let last_answer: Option<(Option<i64>, Option<String>)> = conn
                    .query_row(
                        "SELECT checked_at, coalesce(why, error) FROM probe WHERE name = ?1 AND arg = ?2",
                        params![name, arg],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                let (asked, says) = last_answer.unwrap_or_default();
                if says.is_some_and(|says| says.contains(AWAITS_A_REVIEW)) {
                    return Ok(None);
                }
                seen = match asked {
                    Some(asked) => {
                        waiting
                            .since
                            .max(time(waiting.effect, "probe.checked_at", asked)?)
                    }
                    None => waiting.since,
                };
            }
        }
    }
    Ok(Some(seen))
}

pub(crate) fn said_in(unit: UnitId, detail: &str) -> Option<PrSaid> {
    serde_json::from_str(detail)
        .inspect_err(|why| {
            tracing::warn!(
                name: "unlanded.answer_unread",
                unit = unit.0,
                detail,
                why = %why,
                "unlanded.answer_unread"
            );
        })
        .ok()
}

pub(crate) fn time(effect: i64, column: &'static str, millis: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(millis).map_err(|_| Error::Corrupt {
        effect,
        column,
        value: millis.to_string(),
    })
}
