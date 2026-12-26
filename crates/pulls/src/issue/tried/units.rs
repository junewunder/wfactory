use anyhow::ensure;
use machines::unit::Event;
use serde::Serialize;
use store::Store;
use tracker::{Cause, Transition, UnitOfIssue, units_of_issue};
use wf::{Checkout, DATABASE_FILE, Timestamp};

use crate::issue::link::Link;
use crate::issue::tried::{LEAST_OF_A_TEXT, Text};
use crate::text::one_line;

const MOST_OF_A_NOTE: usize = 1500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Noted {
    pub at: Timestamp,
    pub event: String,
    pub by: String,
    pub cause: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitTried {
    pub unit: i64,
    pub state: String,
    pub since: Timestamp,
    pub attempt: u32,
    pub branch: Option<String>,
    pub noted_newest_first: Vec<Noted>,
}

impl Noted {
    fn of(moved: &Transition) -> Option<Noted> {
        if matches!(moved.event, Event::Claim | Event::Renew) {
            return None;
        }
        let cause = (moved.cause != Cause::default()).then(|| one_line(&moved.cause.to_string()));
        let note = moved.note.trim().to_owned();
        (cause.is_some() || !note.is_empty()).then(|| Noted {
            at: moved.at,
            event: moved.event.to_string(),
            by: moved.actor.clone(),
            cause,
            note,
        })
    }

    fn text(&self) -> String {
        let cause = self.cause.as_ref().map(|cause| format!(", cause: {cause}"));
        let head = format!(
            "{} {} by {}{}",
            self.at,
            self.event,
            one_line(&self.by),
            cause.unwrap_or_default()
        );
        let kept = &self.note[..self.note.floor_char_boundary(MOST_OF_A_NOTE)];
        let lines = kept.lines().map(|line| format!("\n    {line}"));
        let cut = match kept.len() < self.note.len() {
            true => "\n    (cut here)",
            false => "",
        };
        format!("{head}{}{cut}", lines.collect::<String>())
    }
}

impl UnitTried {
    fn of(
        UnitOfIssue {
            unit,
            branch,
            transitions,
        }: UnitOfIssue,
    ) -> UnitTried {
        let moved = transitions
            .iter()
            .rev()
            .find(|moved| moved.from != moved.to);
        UnitTried {
            unit: unit.id.0,
            state: unit.state.to_string(),
            since: moved.map_or(unit.created_at, |moved| moved.at),
            attempt: unit.attempt,
            branch,
            noted_newest_first: transitions.iter().rev().filter_map(Noted::of).collect(),
        }
    }

    pub fn human(&self) -> String {
        let mut says = format!(
            "- unit {}: {} since {}, attempt {}",
            self.unit, self.state, self.since, self.attempt
        );
        let mut causes: Vec<&str> = Vec::new();
        for cause in self
            .noted_newest_first
            .iter()
            .filter_map(|noted| noted.cause.as_deref())
        {
            if !causes.contains(&cause) {
                causes.push(cause);
            }
        }
        if !causes.is_empty() {
            says.push_str(&format!("; causes, newest first: {}", causes.join(", ")));
        }
        match self.noted_newest_first.len() {
            0 => says.push_str("; nothing noted"),
            many => says.push_str(&format!("; what was noted ({many}) is given below")),
        }
        says
    }

    pub fn text(&self) -> Option<Text> {
        let noted: Vec<String> = self.noted_newest_first.iter().map(Noted::text).collect();
        (!noted.is_empty()).then(|| Text {
            source: format!(
                "what this machine's store noted for unit {}, newest first",
                self.unit
            ),
            text: noted.join("\n"),
            how: format!(
                "; the whole: the factory's command tracker show {}",
                self.unit
            ),
            least: LEAST_OF_A_TEXT,
        })
    }
}

pub fn read(checkout: &Checkout<'_>, at: &Link) -> anyhow::Result<Vec<UnitTried>> {
    let database = checkout.state_dir.join(DATABASE_FILE);
    ensure!(database.exists(), "there is no store for this checkout");
    let store = Store::open_to_read(&database)?;
    let issue = at.issue();
    let units = units_of_issue(store.sql()?, &issue.key(), &issue.repo, issue.number)?;
    Ok(units.into_iter().map(UnitTried::of).collect())
}
