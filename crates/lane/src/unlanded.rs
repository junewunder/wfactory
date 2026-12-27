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
    AWAITS_A_REVIEW, Merges, PR_PROBE, PULL_REQUEST_PUSH_STEP, PrSaid, STACK_LANDER_PR_PROBE,
};
use crate::sent_back::{SentBack, sent_back};

pub const LANDING_LIMIT: SignedDuration = SignedDuration::from_mins(45);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unlanded {
    pub unit: UnitId,
    pub title: String,
    pub pull_request: u32,
    pub passed_at: Timestamp,
    pub reviewed_at: Option<Timestamp>,
    pub waits_since: Timestamp,
    pub seen_unlanded_at: Timestamp,
    pub sent_back: SentBack,
    pub no_check: Option<NoCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoCheck {
    pub since: Timestamp,
    pub merges: Merges,
}

impl Unlanded {
    pub fn could_land_since(&self) -> Timestamp {
        could_land_since(self.passed_at, self.reviewed_at)
    }

    pub fn handed_over_at(&self) -> Timestamp {
        could_land_since(self.waits_since, self.reviewed_at)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotOver {
    pub unit: UnitId,
    pub pull_request: u32,
    pub passed_at: Timestamp,
    pub reviewed_at: Option<Timestamp>,
}

impl NotOver {
    pub fn could_land_since(&self) -> Timestamp {
        could_land_since(self.passed_at, self.reviewed_at)
    }
}

fn could_land_since(passed_at: Timestamp, reviewed_at: Option<Timestamp>) -> Timestamp {
    reviewed_at.map_or(passed_at, |reviewed_at| reviewed_at.max(passed_at))
}

enum ReviewWait {
    Never,
    Lasts,
    EndedAt(Timestamp),
}

impl ReviewWait {
    fn ended_at(self) -> Option<Option<Timestamp>> {
        match self {
            ReviewWait::Never => Some(None),
            ReviewWait::Lasts => None,
            ReviewWait::EndedAt(at) => Some(Some(at)),
        }
    }
}

const ANSWERS_ABOUT_IT: &str = "
    SELECT answer.id, answer.at, coalesce(instr(answer.why, ?4), 0) > 0
    FROM probe JOIN probe_answer AS answer ON answer.probe = probe.id
    WHERE probe.name IN (?1, ?2) AND probe.arg GLOB ?3 || '@*'
    ORDER BY answer.id DESC";

fn review_wait(conn: &Connection, pull_request: u32) -> Result<ReviewWait, Error> {
    let mut asked = conn.prepare_cached(ANSWERS_ABOUT_IT)?;
    let mut answers = asked.query(params![
        PR_PROBE,
        STACK_LANDER_PR_PROBE,
        pull_request,
        AWAITS_A_REVIEW
    ])?;
    let mut next = None;
    while let Some(answer) = answers.next()? {
        let (id, at, awaits_a_review): (i64, i64, bool) =
            (answer.get(0)?, answer.get(1)?, answer.get(2)?);
        if awaits_a_review {
            return Ok(next.map_or(ReviewWait::Lasts, ReviewWait::EndedAt));
        }
        next = Some(time(id, "probe_answer.at", at)?);
    }
    Ok(ReviewWait::Never)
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
    WHERE unit.state IN ('claimed', 'parking', 'dropping', 'requeueing', 'waiting')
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
        .prepare_cached(PASSED_AND_NOT_SENT_BACK)?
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
        let Some(reviewed_at) = review_wait(conn, pull_request)?.ended_at() else {
            continue;
        };
        if let Some(seen) = seen_unlanded(conn, unit, now)? {
            unlanded.push(Unlanded {
                unit,
                title,
                pull_request,
                passed_at: time(effect, "ended_at", passed_at)?,
                reviewed_at,
                waits_since: time(effect, "ended_at", waits_since)?,
                seen_unlanded_at: seen.at,
                sent_back: sent_back(conn, unit, pull_request)?,
                no_check: seen.no_check,
            });
        }
    }
    unlanded.sort_by_key(|unit| (unit.could_land_since(), unit.unit));
    Ok(unlanded)
}

const PASSED: &str = "
    SELECT unit.id, unit.state, opened.id, json_extract(opened.result, '$.number'), opened.ended_at
    FROM effect AS opened JOIN unit ON unit.id = opened.unit
    WHERE opened.kind = ?1 AND opened.result IS NOT NULL ORDER BY opened.id";

pub fn not_over(store: &Store) -> Result<Vec<NotOver>, Error> {
    let conn = store.sql()?;
    let passes: Vec<(i64, String, i64, u32, i64)> = conn
        .prepare_cached(PASSED)?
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
    let mut not_over = Vec::new();
    for (unit, (pull_request, first_passes)) in newest {
        if let Some(passed_at) = first_passes.get(&pull_request)
            && let Some(reviewed_at) = review_wait(conn, pull_request)?.ended_at()
        {
            not_over.push(NotOver {
                unit: UnitId(unit),
                pull_request,
                passed_at: *passed_at,
                reviewed_at,
            });
        }
    }
    Ok(not_over)
}

struct SeenUnlanded {
    at: Timestamp,
    no_check: Option<NoCheck>,
}

fn seen_unlanded(
    conn: &Connection,
    unit: UnitId,
    now: Timestamp,
) -> Result<Option<SeenUnlanded>, Error> {
    let mut seen = SeenUnlanded {
        at: now,
        no_check: None,
    };
    let Some(waiting) = tracker::wait_of(conn, unit, now)? else {
        return Ok(Some(seen));
    };
    for thing in &waiting.things {
        if thing.on.waits_on_the_operator() && !thing.stands.ended() {
            return Ok(None);
        }
        let On::Probe { name, arg } = &thing.on else {
            continue;
        };
        let merges = match name.as_str() {
            PR_PROBE => Merges::Factory,
            STACK_LANDER_PR_PROBE => Merges::StackLander,
            _ => continue,
        };
        match &thing.stands {
            Stands::ProbeMet { detail } => match said_in(unit, detail) {
                None | Some(PrSaid::ChecksPassed | PrSaid::Moved { .. }) => {}
                Some(_) => return Ok(None),
            },
            _ => {
                let asked: Option<i64> = conn
                    .query_row(
                        "SELECT checked_at FROM probe WHERE name = ?1 AND arg = ?2",
                        params![name, arg],
                        |row| row.get(0),
                    )
                    .optional()?
                    .flatten();
                seen.at = match asked {
                    Some(asked) => {
                        waiting
                            .since
                            .max(time(waiting.effect, "probe.checked_at", asked)?)
                    }
                    None => waiting.since,
                };
                seen.no_check = tracker::nothing_reported_since(conn, name, arg)?
                    .map(|since| NoCheck { since, merges });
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
