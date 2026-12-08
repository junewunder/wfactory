use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::TaskId;

use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submitted {
    Done,
    Cant,
    Needs,
    HandsBack,
}

impl Submitted {
    pub const ALL: [Submitted; 4] = [
        Submitted::Done,
        Submitted::Cant,
        Submitted::Needs,
        Submitted::HandsBack,
    ];

    pub fn stored(self) -> &'static str {
        match self {
            Submitted::Done => "done",
            Submitted::Cant => "cant",
            Submitted::Needs => "needs",
            Submitted::HandsBack => "hands_back",
        }
    }

    pub fn from_stored(text: &str) -> Option<Submitted> {
        Submitted::ALL
            .into_iter()
            .find(|outcome| outcome.stored() == text)
    }
}

pub fn submit(
    store: &mut Store,
    task: TaskId,
    attempt: u32,
    effect: i64,
    outcome: Submitted,
    report: &str,
    now: Timestamp,
) -> Result<(), Error> {
    let change = store.change()?;
    let moved_on = |error: tracker::Error| match error {
        tracker::Error::Stale { .. }
        | tracker::Error::LeaseLapsed { .. }
        | tracker::Error::NoSuchTask(_) => Error::MovedOn,
        other => Error::Tracker(other),
    };
    tracker::fence(change.sql(), task, attempt, now).map_err(moved_on)?;
    let open: Option<i64> = change
        .sql()
        .query_row(
            "SELECT id FROM effect WHERE id = ?1 AND task = ?2 AND attempt = ?3 AND kind = 'session' AND result IS NULL",
            params![effect, task.0, attempt],
            |row| row.get(0),
        )
        .optional()?;
    if open.is_none() {
        return Err(Error::MovedOn);
    }
    change.sql().execute(
        "INSERT INTO submission (effect, outcome, report, at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (effect) DO UPDATE SET outcome = excluded.outcome, report = excluded.report, at = excluded.at",
        params![effect, outcome.stored(), report, now.as_millisecond()],
    )?;
    change.commit()?;
    tracing::info!(
        name: "session.submitted",
        task = task.0,
        attempt,
        effect,
        outcome = outcome.stored(),
        "session.submitted"
    );
    Ok(())
}
