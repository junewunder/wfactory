use std::collections::BTreeMap;

use anyhow::Context;
use machines::Machine;
use rusqlite::{Connection, params};
use wf::{UnitId, UnitState};

pub(crate) struct Queued {
    pub(crate) unit: UnitId,
    pub(crate) title: String,
    pub(crate) from: i64,
    pub(crate) until: i64,
}

struct History {
    unit: UnitId,
    title: String,
    created_at: i64,
    state: UnitState,
    moves: Vec<Move>,
}

struct Move {
    at: i64,
    left: UnitState,
    reached: UnitState,
}

impl History {
    fn done_at(&self) -> Option<i64> {
        self.moves
            .iter()
            .rfind(|moved| moved.reached == UnitState::Done)
            .map(|moved| moved.at)
    }

    fn spans_queued(&self, now: i64) -> Vec<(i64, i64)> {
        let mut state = self.moves.first().map_or(self.state, |moved| moved.left);
        let mut since = self.created_at;
        let mut spans = Vec::new();
        for (at, reached) in self
            .moves
            .iter()
            .map(|moved| (moved.at, moved.reached))
            .chain([(now, self.state)])
        {
            if state == UnitState::Queued {
                spans.push((since, at));
            }
            (state, since) = (reached, at);
        }
        spans
    }
}

fn histories(conn: &Connection) -> anyhow::Result<BTreeMap<UnitId, History>> {
    let state = |text: String| -> anyhow::Result<UnitState> {
        text.parse()
            .with_context(|| format!("the store holds a unit in the state {text}, unknown to wf"))
    };
    let mut found = conn
        .prepare("SELECT id, title, created_at, state FROM unit")?
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .map(|row| {
            let (unit, title, created_at, now_in) = row?;
            let unit = UnitId(unit);
            Ok((
                unit,
                History {
                    unit,
                    title,
                    created_at,
                    state: state(now_in)?,
                    moves: Vec::new(),
                },
            ))
        })
        .collect::<anyhow::Result<BTreeMap<_, _>>>()?;
    let mut moves = conn.prepare(
        "SELECT subject, at, from_state, to_state FROM transition WHERE machine = ?1 ORDER BY id",
    )?;
    let mut rows = moves.query(params![UnitState::NAME])?;
    while let Some(row) = rows.next()? {
        if let Some(history) = found.get_mut(&UnitId(row.get(0)?)) {
            history.moves.push(Move {
                at: row.get(1)?,
                left: state(row.get(2)?)?,
                reached: state(row.get(3)?)?,
            });
        }
    }
    Ok(found)
}

fn needs_met_at(
    conn: &Connection,
    histories: &BTreeMap<UnitId, History>,
) -> anyhow::Result<BTreeMap<UnitId, Option<i64>>> {
    let mut met: BTreeMap<UnitId, Option<i64>> = BTreeMap::new();
    let mut needs = conn.prepare(
        "SELECT need.unit, need.on_unit, COALESCE(question.resolved_at, probe.met_at, need.after)
         FROM need
         LEFT JOIN question ON question.id = need.on_question
         LEFT JOIN probe ON probe.id = need.on_probe",
    )?;
    let mut rows = needs.query([])?;
    while let Some(row) = rows.next()? {
        let on_unit: Option<i64> = row.get(1)?;
        let this_met = match on_unit {
            Some(on) => histories.get(&UnitId(on)).and_then(History::done_at),
            None => row.get(2)?,
        };
        met.entry(UnitId(row.get(0)?))
            .and_modify(|all| *all = all.zip(this_met).map(|(one, other)| one.max(other)))
            .or_insert(this_met);
    }
    Ok(met)
}

pub(crate) fn queued_with_needs_met(
    conn: &Connection,
    from: i64,
    until: i64,
) -> anyhow::Result<Vec<Queued>> {
    let histories = histories(conn)?;
    let met = needs_met_at(conn, &histories)?;
    let mut queued: Vec<Queued> = histories
        .values()
        .filter_map(|history| match met.get(&history.unit) {
            None => Some((history, i64::MIN)),
            Some(met_at) => met_at.map(|met_at| (history, met_at)),
        })
        .flat_map(|(history, met_at)| {
            history
                .spans_queued(until)
                .into_iter()
                .map(move |(began, ended)| Queued {
                    unit: history.unit,
                    title: history.title.clone(),
                    from: began.max(met_at),
                    until: ended,
                })
        })
        .filter(|span| span.from.max(from) < span.until.min(until))
        .collect();
    queued.sort_by_key(|span| (span.from, span.unit));
    Ok(queued)
}
