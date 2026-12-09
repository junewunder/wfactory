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
    Pass,
    Fix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submitter {
    Session,
    Review,
}

impl Submitter {
    pub const ALL: [Submitter; 2] = [Submitter::Session, Submitter::Review];

    pub fn kind(self) -> &'static str {
        match self {
            Submitter::Session => "session",
            Submitter::Review => "review",
        }
    }

    pub fn of_kind(kind: &str) -> Option<Submitter> {
        Submitter::ALL
            .into_iter()
            .find(|submitter| submitter.kind() == kind)
    }

    pub fn outcomes(self) -> &'static [Submitted] {
        match self {
            Submitter::Session => &Submitted::OF_A_SESSION,
            Submitter::Review => &Submitted::OF_A_REVIEW,
        }
    }

    pub fn offered(self) -> String {
        let names: Vec<&str> = self
            .outcomes()
            .iter()
            .map(|outcome| outcome.stored())
            .collect();
        match names.split_last() {
            Some((last, [])) => (*last).to_owned(),
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => String::new(),
        }
    }
}

impl Submitted {
    pub const ALL: [Submitted; 6] = [
        Submitted::Done,
        Submitted::Cant,
        Submitted::Needs,
        Submitted::HandsBack,
        Submitted::Pass,
        Submitted::Fix,
    ];
    pub const OF_A_SESSION: [Submitted; 4] = [
        Submitted::Done,
        Submitted::Cant,
        Submitted::Needs,
        Submitted::HandsBack,
    ];
    pub const OF_A_REVIEW: [Submitted; 2] = [Submitted::Pass, Submitted::Fix];

    pub fn stored(self) -> &'static str {
        match self {
            Submitted::Done => "done",
            Submitted::Cant => "cant",
            Submitted::Needs => "needs",
            Submitted::HandsBack => "hands_back",
            Submitted::Pass => "pass",
            Submitted::Fix => "fix",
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
        tracker::Error::Stale { .. } | tracker::Error::NoSuchTask(_) => Error::MovedOn,
        other => Error::Tracker(other),
    };
    tracker::fence(change.sql(), task, attempt).map_err(moved_on)?;
    let open: Option<String> = change
        .sql()
        .query_row(
            "SELECT kind FROM effect WHERE id = ?1 AND task = ?2 AND attempt = ?3 AND kind IN ('session', 'review') AND result IS NULL",
            params![effect, task.0, attempt],
            |row| row.get(0),
        )
        .optional()?;
    let submitter = open
        .as_deref()
        .and_then(Submitter::of_kind)
        .ok_or(Error::MovedOn)?;
    if !submitter.outcomes().contains(&outcome) {
        return Err(Error::NotThisStepsOutcome {
            outcome: outcome.stored(),
            step: submitter.kind(),
            offered: submitter.offered(),
        });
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
