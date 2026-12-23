use std::collections::BTreeSet;

use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, params};
use serde::Serialize;
use tracker::{Cursor, Question};
use wf::{UnitId, anyhow};

use crate::grouped::Goal;
use crate::listing::{Listed, Listing};
use crate::names::Name;
use crate::report::with_those_that_filed_it;

const LIST_WITHOUT_TIMES: &str = "the issue list kept here does not say when issues were created and closed: run goals refresh, then give --since again";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unchanged {
    pub since: Cursor,
    pub goals: usize,
    pub decision_needed: Vec<StillOpen>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StillOpen {
    pub goal: Name,
    pub questions: Vec<Name>,
}

impl Unchanged {
    pub(crate) fn lines(&self) -> Vec<String> {
        let goals = match self.goals {
            1 => String::from("1 goal"),
            goals => format!("{goals} goals"),
        };
        let mut lines = vec![
            format!("{goals} did not change since {}", self.since),
            String::new(),
        ];
        if !self.decision_needed.is_empty() {
            lines.push(String::from("Decision still needed in those"));
            lines.extend(self.decision_needed.iter().flat_map(|open| {
                open.questions
                    .iter()
                    .map(|question| format!("- {}: {question}", open.goal))
            }));
            lines.push(String::new());
        }
        lines
    }
}

pub(crate) struct Moved<'a> {
    units: BTreeSet<UnitId>,
    issues: BTreeSet<&'a str>,
}

fn units_moved_after(conn: &Connection, since: Cursor) -> Result<BTreeSet<UnitId>, store::Error> {
    Ok(conn
        .prepare(
            "SELECT DISTINCT subject FROM transition WHERE machine = ?1 AND id > ?2 AND event != ?3",
        )?
        .query_map(
            params![State::NAME, since.transition, Event::Renew.to_string()],
            |row| row.get(0).map(UnitId),
        )?
        .collect::<Result<_, _>>()?)
}

impl Listed {
    fn moved_after(&self, since: Cursor) -> bool {
        [self.created_at, self.closed_at]
            .into_iter()
            .flatten()
            .any(|at| at.as_millisecond() > since.at)
    }
}

impl<'a> Moved<'a> {
    pub(crate) fn after(
        since: Cursor,
        conn: &Connection,
        listing: &'a Listing,
        questions: &[Question],
    ) -> anyhow::Result<Moved<'a>> {
        anyhow::ensure!(
            listing
                .issues
                .iter()
                .all(|issue| issue.created_at.is_some()),
            LIST_WITHOUT_TIMES
        );
        let asked = questions
            .iter()
            .filter(|question| question.id.0 > since.question)
            .filter_map(|question| Some(question.asked_by?.unit));
        let mut units = BTreeSet::new();
        for unit in units_moved_after(conn, since)?.into_iter().chain(asked) {
            units.extend(with_those_that_filed_it(conn, unit)?);
        }
        Ok(Moved {
            units,
            issues: listing
                .issues
                .iter()
                .filter(|issue| issue.moved_after(since))
                .map(|issue| issue.url.as_str())
                .collect(),
        })
    }

    pub(crate) fn touched(&self, goal: &Goal) -> bool {
        !self.units.is_disjoint(&goal.units())
            || goal
                .issues
                .iter()
                .any(|issue| self.issues.contains(issue.url.as_str()))
    }
}
