use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use jiff::Timestamp;
use jobs::JobId;
use machines::Machine;
use machines::failed_stack::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::{Error, STACK_LANDER_ACTOR, STACK_LANDER_SEAT};

const KEY: &str = "failed_stacks";
const FAILURES_NAMED: usize = 5;
const LANDER_ENDED: &str = "the stack lander ended";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedCheck {
    pub check: String,
    pub quick: bool,
    pub pull_requests: Vec<u64>,
    pub failures: Vec<String>,
    pub job: JobId,
    pub output: PathBuf,
}

impl FailedCheck {
    fn in_words(&self) -> String {
        let pull_requests: Vec<String> = self
            .pull_requests
            .iter()
            .map(|number| format!("#{number}"))
            .collect();
        let named = self.failures.len().min(FAILURES_NAMED);
        let mut failures = self.failures[..named].join(", ");
        if self.failures.len() > named {
            failures.push_str(&format!(" and {} more", self.failures.len() - named));
        }
        format!(
            "the stack lander's {} check ({}) of {} failed: {failures}. Its output is in {} (job {})",
            if self.quick { "quick" } else { "full" },
            self.check,
            pull_requests.join(", "),
            self.output.display(),
            self.job
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedStack {
    pub at: Timestamp,
    pub says: String,
    #[serde(flatten)]
    pub failed: FailedCheck,
    pub not_settled: BTreeMap<u64, String>,
}

impl FailedStack {
    fn shares_a_change_with(&self, heads: &BTreeMap<u64, String>) -> bool {
        self.not_settled
            .iter()
            .any(|(number, head)| heads.get(number) == Some(head))
    }

    fn is_said_again_by(&self, later: &FailedStack) -> bool {
        self.failed.quick == later.failed.quick
            && self.not_settled == later.not_settled
            && self
                .failed
                .failures
                .iter()
                .all(|failure| later.failed.failures.contains(failure))
    }
}

fn open(conn: &Connection) -> Result<Vec<FailedStack>, Error> {
    let saved: Option<String> = conn
        .prepare_cached("SELECT value FROM meta WHERE key = ?1")?
        .query_row(params![KEY], |row| row.get(0))
        .optional()?;
    Ok(saved
        .map(|saved| serde_json::from_str(&saved))
        .transpose()?
        .unwrap_or_default())
}

fn state_of(open: &[FailedStack]) -> State {
    if open.is_empty() {
        State::NoneOpen
    } else {
        State::Open
    }
}

fn keep(conn: &Connection, open: &[FailedStack]) -> Result<(), Error> {
    if open.is_empty() {
        conn.execute("DELETE FROM meta WHERE key = ?1", params![KEY])?;
    } else {
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![KEY, serde_json::to_string(open)?],
        )?;
    }
    Ok(())
}

pub fn last_failed_stack(conn: &Connection) -> Result<Option<FailedStack>, Error> {
    Ok(open(conn)?.pop())
}

pub(crate) fn failure_was_settled(
    conn: &Connection,
    pull_requests: &[u64],
    told_up_to: i64,
) -> Result<bool, Error> {
    let still_open = open(conn)?.iter().any(|stack| {
        stack
            .not_settled
            .keys()
            .any(|number| pull_requests.contains(number))
    });
    let only_the_lander_ended: bool = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM transition
         WHERE machine = ?1 AND event = ?2 AND note = ?3 AND id > ?4)",
        )?
        .query_row(
            params![
                State::NAME,
                Event::Settle.to_string(),
                LANDER_ENDED,
                told_up_to
            ],
            |row| row.get(0),
        )?;
    Ok(!still_open && !only_the_lander_ended)
}

pub(crate) struct FailureTold {
    pub(crate) at: i64,
    pub(crate) says: String,
    pub(crate) failed: FailedCheck,
}

pub(crate) fn failures_told(
    conn: &Connection,
    after: i64,
    upto: i64,
) -> Result<Vec<FailureTold>, Error> {
    let rows: Vec<(i64, String, String)> = conn
        .prepare_cached(
            "SELECT at, note, detail FROM transition
             WHERE machine = ?1 AND event = ?2 AND id > ?3 AND id <= ?4 ORDER BY id",
        )?
        .query_map(
            params![State::NAME, Event::FailAnew.to_string(), after, upto],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(at, says, detail)| {
            Ok(FailureTold {
                at,
                says,
                failed: serde_json::from_str(&detail)?,
            })
        })
        .collect()
}

pub struct FailedStacks<'store> {
    store: &'store mut Store,
}

impl<'store> FailedStacks<'store> {
    pub fn new(store: &'store mut Store) -> FailedStacks<'store> {
        FailedStacks { store }
    }

    pub fn failed(
        &mut self,
        failed: FailedCheck,
        heads: BTreeMap<u64, String>,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let mut change = self.store.change()?;
        let mut open = open(change.sql())?;
        let known: BTreeSet<&String> = open
            .iter()
            .filter(|earlier| earlier.shares_a_change_with(&heads))
            .flat_map(|earlier| &earlier.failed.failures)
            .collect();
        let anew = known.is_empty()
            || !failed
                .failures
                .iter()
                .all(|failure| known.contains(failure));
        let says = failed.in_words();
        change.transition(
            i64::from(STACK_LANDER_SEAT),
            state_of(&open),
            if anew {
                Event::FailAnew
            } else {
                Event::FailTheSame
            },
            STACK_LANDER_ACTOR,
            &says,
            serde_json::to_value(&failed)?,
            now,
        )?;
        let later = FailedStack {
            at: now,
            says,
            failed,
            not_settled: heads,
        };
        open.retain(|earlier| !earlier.is_said_again_by(&later));
        open.push(later);
        keep(change.sql(), &open)?;
        change.commit()?;
        Ok(anew)
    }

    pub fn passed(
        &mut self,
        quick: bool,
        heads: &BTreeMap<u64, String>,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.settle("a check with them passed", now, |failed, number, head| {
            (failed.quick || !quick) && heads.get(number) == Some(head)
        })
    }

    pub fn only_these_wait(
        &mut self,
        still_to_land: &BTreeMap<u64, String>,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.settle(
            "the last of them was sent back, landed or changed",
            now,
            |_, number, head| still_to_land.get(number) != Some(head),
        )
    }

    pub fn lander_ended(&mut self, now: Timestamp) -> Result<(), Error> {
        self.settle(LANDER_ENDED, now, |_, _, _| true)
    }

    fn settle(
        &mut self,
        why: &str,
        now: Timestamp,
        is_settled: impl Fn(&FailedCheck, &u64, &String) -> bool,
    ) -> Result<(), Error> {
        let mut change = self.store.change()?;
        let before = open(change.sql())?;
        let mut left = before.clone();
        for stack in &mut left {
            let failed = &stack.failed;
            stack
                .not_settled
                .retain(|number, head| !is_settled(failed, number, head));
        }
        left.retain(|stack| !stack.not_settled.is_empty());
        if left == before {
            return Ok(());
        }
        if left.is_empty() {
            change.transition(
                i64::from(STACK_LANDER_SEAT),
                state_of(&before),
                Event::Settle,
                STACK_LANDER_ACTOR,
                why,
                serde_json::json!({}),
                now,
            )?;
        }
        keep(change.sql(), &left)?;
        change.commit()?;
        Ok(())
    }
}
