use jiff::Timestamp;
use machines::unit::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use crate::acting::{Stood, UnitStood, log_owner_action};
use crate::carried::last_sent_back_by_a_person;
use crate::landings::LANDED;
use crate::{
    Error, KEEPER_ACTOR, Keeps, LANDING_PUSH_STEP, OwnerAction, PULL_REQUEST_LANDED_STEP, Tracker,
    Unit, UnitId, apply, load,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItsLanding {
    pub commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub onto: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u64>,
}

impl std::fmt::Display for ItsLanding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "landed {}", self.commit)?;
        match self.pull_request {
            Some(number) => write!(f, " by pull request #{number}"),
            None => Ok(()),
        }
    }
}

struct Try {
    attempt: u32,
    landing: ItsLanding,
}

pub fn last_tries_to_land(conn: &Connection, id: UnitId) -> Result<Vec<ItsLanding>, Error> {
    let stepped = conn
        .query_row(
            "SELECT attempt, json_extract(input, '$.commit') AS tried,
                    json_extract(input, '$.onto'), json_extract(input, '$.number')
             FROM effect WHERE unit = ?1 AND kind IN (?2, ?3) AND tried IS NOT NULL
             ORDER BY id DESC LIMIT 1",
            params![id.0, LANDING_PUSH_STEP, PULL_REQUEST_LANDED_STEP],
            |row| {
                Ok(Try {
                    attempt: row.get(0)?,
                    landing: ItsLanding {
                        commit: row.get(1)?,
                        onto: row.get(2)?,
                        pull_request: row
                            .get::<_, Option<i64>>(3)?
                            .and_then(|number| u64::try_from(number).ok()),
                    },
                })
            },
        )
        .optional()?;
    let handed_off = conn
        .query_row(
            "SELECT attempt, commit_sha, base FROM candidate WHERE unit = ?1 ORDER BY id DESC LIMIT 1",
            [id.0],
            |row| {
                Ok(Try {
                    attempt: row.get(0)?,
                    landing: ItsLanding {
                        commit: row.get(1)?,
                        onto: row.get(2)?,
                        pull_request: None,
                    },
                })
            },
        )
        .optional()?;
    let latest = handed_off.as_ref().map_or(0, |handed| handed.attempt);
    Ok(stepped
        .filter(|step| step.attempt >= latest)
        .into_iter()
        .chain(handed_off)
        .map(|tried| tried.landing)
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAsideOpened {
    pub unit: UnitId,
    pub attempt: u32,
    pub pull_request: u64,
    pub sent_back_at: Option<Timestamp>,
}

pub fn set_aside_opened(conn: &Connection) -> Result<Vec<SetAsideOpened>, Error> {
    let units: Vec<UnitId> = conn
        .prepare_cached("SELECT id FROM unit WHERE state IN (?1, ?2) ORDER BY id")?
        .query_map(
            params![State::Stuck.to_string(), State::Parked.to_string()],
            |row| row.get(0).map(UnitId),
        )?
        .collect::<Result<_, _>>()?;
    let mut opened = Vec::new();
    for unit in units {
        opened.extend(opened_by_one_set_aside(conn, unit)?);
    }
    Ok(opened)
}

fn opened_by_one_set_aside(conn: &Connection, id: UnitId) -> Result<Option<SetAsideOpened>, Error> {
    let unit = load(conn, id)?;
    if !matches!(unit.state, State::Stuck | State::Parked) {
        return Ok(None);
    }
    let latest = crate::recorded_pull_requests(conn, id)?.into_iter().max();
    let Some(pull_request) = latest else {
        return Ok(None);
    };
    Ok(Some(SetAsideOpened {
        unit: id,
        attempt: unit.attempt,
        pull_request,
        sent_back_at: last_sent_back_by_a_person(&crate::transitions_of(conn, id)?),
    }))
}

fn record(
    conn: &Connection,
    unit: &Unit,
    landing: &ItsLanding,
    now: Timestamp,
) -> Result<(), Error> {
    if landing.pull_request.is_none() {
        conn.execute(
            "UPDATE candidate SET landed = ?1
             WHERE id = (SELECT max(id) FROM candidate WHERE unit = ?2)
               AND refusal IS NULL AND landed IS NULL",
            params![landing.commit, unit.id.0],
        )?;
    }
    let recorded: bool = conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM effect
               WHERE unit = ?1 AND {LANDED} AND json_extract(input, '$.commit') = ?2)"
        ),
        params![unit.id.0, landing.commit],
        |row| row.get(0),
    )?;
    if recorded {
        return Ok(());
    }
    let ItsLanding { commit, onto, .. } = landing;
    let (kind, input, result) = match landing.pull_request {
        Some(number) => (
            PULL_REQUEST_LANDED_STEP,
            json!({"number": number, "commit": commit}),
            json!({"commit": commit, "files": "unknown"}),
        ),
        None => (
            LANDING_PUSH_STEP,
            json!({"commit": commit, "onto": onto}),
            json!({"push": "landed", "already": true}),
        ),
    };
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         SELECT ?1, ?2, coalesce(max(seq) + 1, 0), ?3, ?4, ?5
         FROM effect WHERE unit = ?1 AND attempt = ?2",
        params![
            unit.id.0,
            unit.attempt,
            kind,
            input.to_string(),
            now.as_millisecond()
        ],
    )?;
    conn.execute(
        "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
        params![
            result.to_string(),
            now.as_millisecond(),
            conn.last_insert_rowid()
        ],
    )?;
    Ok(())
}

impl Tracker<'_> {
    pub fn settle(
        &mut self,
        id: UnitId,
        landing: &ItsLanding,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.mark_done(id, Some(landing), note, now)
    }

    pub fn settle_merged(
        &mut self,
        seen: &SetAsideOpened,
        merged_as: &str,
        now: Timestamp,
    ) -> Result<Option<Unit>, Error> {
        let landing = ItsLanding {
            commit: merged_as.to_owned(),
            onto: None,
            pull_request: Some(seen.pull_request),
        };
        let mut change = self.begin()?;
        if opened_by_one_set_aside(change.sql(), seen.unit)?.as_ref() != Some(seen) {
            return Ok(None);
        }
        let unit = apply(
            &mut change,
            seen.unit,
            Event::Settle,
            KEEPER_ACTOR,
            &format!("{landing}, which the keeper found merged"),
            now,
            Keeps::Nothing,
        )?;
        record(change.sql(), &unit, &landing, now)?;
        change.commit()?;
        Ok(Some(unit))
    }

    pub fn vouch(&mut self, id: UnitId, note: &str, now: Timestamp) -> Result<Unit, Error> {
        self.mark_done(id, None, note, now)
    }

    fn mark_done(
        &mut self,
        id: UnitId,
        landing: Option<&ItsLanding>,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let acting = self.acting.clone();
        let (event, on) = match landing {
            Some(landing) => (Event::Settle, landing.to_string()),
            None => (
                Event::Vouch,
                format!(
                    "done on the word of {}, with no proof that it landed",
                    acting.name()
                ),
            ),
        };
        let told = if note.is_empty() {
            on
        } else {
            format!("{on}: {note}")
        };
        let mut change = self.begin()?;
        let stood = UnitStood::read(change.sql(), id)?;
        let unit = apply(
            &mut change,
            id,
            event,
            acting.name(),
            &told,
            now,
            Keeps::Nothing,
        )?;
        if let Some(landing) = landing {
            record(change.sql(), &unit, landing, now)?;
        }
        change.commit()?;
        log_owner_action(
            acting.name(),
            OwnerAction::Done,
            note,
            &[],
            &Stood::Unit(&stood),
        );
        Ok(unit)
    }
}
