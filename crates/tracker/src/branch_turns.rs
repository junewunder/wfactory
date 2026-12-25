use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use store::Store;

use crate::{CandidateId, Error, UnitId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct TurnId(pub i64);

impl std::fmt::Display for TurnId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnAsked<'a> {
    pub branch: &'a str,
    pub lander: Option<&'a str>,
    pub alone: bool,
    pub unit: UnitId,
    pub candidate: CandidateId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Turn {
    pub id: TurnId,
    pub branch: String,
    pub lander: Option<String>,
    pub alone: bool,
    pub unit: UnitId,
    pub candidate: CandidateId,
    pub asked_at: Timestamp,
    pub may_go: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnChange {
    Asked { replaced: Option<TurnId> },
    GivenBack,
    RemovedAsDead,
    RemovedAsLeftByAnEarlierLife,
}

const MAY_GO: &str =
    "NOT EXISTS (SELECT 1 FROM branch_turn ahead WHERE ahead.branch = branch_turn.branch
   AND ahead.id < branch_turn.id AND (branch_turn.alone OR ahead.alone))";

fn columns() -> String {
    format!("id, branch, lander, alone, unit, candidate, asked_at, {MAY_GO}")
}

type RawTurn = (i64, String, Option<String>, bool, i64, i64, i64, bool);

fn raw(row: &Row<'_>) -> rusqlite::Result<RawTurn> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ))
}

fn cooked(raw: RawTurn) -> Result<Turn, Error> {
    let (id, branch, lander, alone, unit, candidate, asked_at, may_go) = raw;
    Ok(Turn {
        id: TurnId(id),
        branch,
        lander,
        alone,
        unit: UnitId(unit),
        candidate: CandidateId(candidate),
        asked_at: Timestamp::from_millisecond(asked_at).map_err(|_| Error::CorruptTime {
            table: "branch_turn",
            column: "asked_at",
            value: asked_at,
        })?,
        may_go,
    })
}

fn turns_where(
    conn: &Connection,
    filter: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<Turn>, Error> {
    conn.prepare_cached(&format!(
        "SELECT {} FROM branch_turn WHERE {filter} ORDER BY id",
        columns()
    ))?
    .query_map(values, raw)?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(cooked)
    .collect()
}

fn turn(conn: &Connection, id: TurnId) -> Result<Option<Turn>, Error> {
    conn.query_row(
        &format!("SELECT {} FROM branch_turn WHERE id = ?1", columns()),
        params![id.0],
        raw,
    )
    .optional()?
    .map(cooked)
    .transpose()
}

fn of_lander(conn: &Connection, branch: &str, lander: Option<&str>) -> Result<Option<Turn>, Error> {
    Ok(turns_where(
        conn,
        "branch = ?1 AND lander IS ?2",
        params![branch, lander],
    )?
    .pop())
}

fn changed(change: TurnChange, turn: &Turn) {
    let id = turn.id.0;
    let branch = turn.branch.as_str();
    let lander = turn.lander.as_deref();
    let unit = turn.unit.0;
    let candidate = turn.candidate.0;
    match change {
        TurnChange::Asked { replaced } => tracing::info!(
            name: "branch.turn_asked",
            turn = id,
            branch,
            lander,
            alone = turn.alone,
            unit,
            candidate,
            replaced = replaced.map(|old| old.0),
            "branch.turn_asked"
        ),
        TurnChange::GivenBack => tracing::info!(
            name: "branch.turn_given_back",
            turn = id,
            branch,
            lander,
            unit,
            candidate,
            "branch.turn_given_back"
        ),
        TurnChange::RemovedAsDead => tracing::warn!(
            name: "branch.turn_of_dead_lander_removed",
            turn = id,
            branch,
            lander,
            unit,
            candidate,
            "branch.turn_of_dead_lander_removed"
        ),
        TurnChange::RemovedAsLeftByAnEarlierLife => tracing::warn!(
            name: "branch.turn_of_earlier_life_removed",
            turn = id,
            branch,
            lander,
            unit,
            candidate,
            "branch.turn_of_earlier_life_removed"
        ),
    }
}

pub struct BranchTurns<'s> {
    store: &'s mut Store,
}

impl<'s> BranchTurns<'s> {
    pub fn new(store: &'s mut Store) -> BranchTurns<'s> {
        BranchTurns { store }
    }

    pub fn ask(
        &mut self,
        asked: &TurnAsked<'_>,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<TurnId, Error> {
        let change = self.store.change()?;
        let earlier = of_lander(change.sql(), asked.branch, asked.lander)?;
        if let Some(earlier) = &earlier {
            change.sql().execute(
                "DELETE FROM branch_turn WHERE id = ?1",
                params![earlier.id.0],
            )?;
        }
        let at = stamp();
        change.sql().execute(
            "INSERT INTO branch_turn (branch, lander, alone, unit, candidate, asked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                asked.branch,
                asked.lander,
                asked.alone,
                asked.unit.0,
                asked.candidate.0,
                at.as_millisecond()
            ],
        )?;
        let id = TurnId(change.sql().last_insert_rowid());
        let asked_turn = turn(change.sql(), id)?.ok_or(Error::TurnGone { id })?;
        change.commit()?;
        changed(
            TurnChange::Asked {
                replaced: earlier.map(|earlier| earlier.id),
            },
            &asked_turn,
        );
        Ok(id)
    }

    pub fn may_go(&self, id: TurnId) -> Result<bool, Error> {
        turn(self.store.sql()?, id)?
            .map(|turn| turn.may_go)
            .ok_or(Error::TurnGone { id })
    }

    pub fn give_back(&mut self, id: TurnId) -> Result<bool, Error> {
        let change = self.store.change()?;
        let Some(given) = turn(change.sql(), id)? else {
            return Ok(false);
        };
        change
            .sql()
            .execute("DELETE FROM branch_turn WHERE id = ?1", params![id.0])?;
        change.commit()?;
        changed(TurnChange::GivenBack, &given);
        Ok(true)
    }

    pub fn remove_dead(
        &mut self,
        branch: &str,
        lander_gone: &dyn Fn(Option<&str>) -> bool,
    ) -> Result<Vec<Turn>, Error> {
        let dead: Vec<Turn> = self
            .on_branch(branch)?
            .into_iter()
            .filter(|turn| lander_gone(turn.lander.as_deref()))
            .collect();
        if dead.is_empty() {
            return Ok(dead);
        }
        let change = self.store.change()?;
        let mut removed = Vec::new();
        for turn in dead {
            if change
                .sql()
                .execute("DELETE FROM branch_turn WHERE id = ?1", params![turn.id.0])?
                > 0
            {
                removed.push(turn);
            }
        }
        change.commit()?;
        for turn in &removed {
            changed(TurnChange::RemovedAsDead, turn);
        }
        Ok(removed)
    }

    pub fn remove_left_by_an_earlier_life(
        &mut self,
        branch: &str,
        lander: Option<&str>,
    ) -> Result<Option<Turn>, Error> {
        let change = self.store.change()?;
        let Some(left) = of_lander(change.sql(), branch, lander)? else {
            return Ok(None);
        };
        change
            .sql()
            .execute("DELETE FROM branch_turn WHERE id = ?1", params![left.id.0])?;
        change.commit()?;
        changed(TurnChange::RemovedAsLeftByAnEarlierLife, &left);
        Ok(Some(left))
    }

    pub fn on_branch(&self, branch: &str) -> Result<Vec<Turn>, Error> {
        turns_where(self.store.sql()?, "branch = ?1", params![branch])
    }
}
