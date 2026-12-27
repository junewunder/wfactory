use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use store::Store;
use tracker::{OWNER_ACTED_EVENT, OWNER_ACTOR, QuestionId, QuestionRef, RunId, RunSpan, Runs};

use crate::cli::DecisionsAsked;
use crate::commands::table;
use crate::output::Render;

const FORGOTTEN: &str = "(forgotten on request)";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Acted {
    actor: String,
    action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    question: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    run: Option<i64>,
    #[serde(flatten)]
    stood: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Decision {
    at: Timestamp,
    invocation: String,
    #[serde(flatten)]
    acted: Acted,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Decisions {
    run: Option<RunSpan>,
    decisions: Vec<Decision>,
    #[serde(skip)]
    by: Option<String>,
}

pub fn decisions(
    store: &mut Store,
    reader: &logdb::Reader,
    asked: &DecisionsAsked,
) -> anyhow::Result<Decisions> {
    let runs = Runs::new(store);
    let run = match asked.run {
        Some(id) => Some(runs.span(RunId(id))?),
        None => runs.latest_span()?,
    };
    let by = asked.by.as_deref().map(crate::cli::stored_actor);
    let mut decisions = Vec::new();
    if let Some(run) = &run {
        let filter = logdb::Filter {
            name: Some(OWNER_ACTED_EVENT.to_owned()),
            limit: u32::MAX,
            ..logdb::Filter::default()
        };
        for row in reader.events(&filter)? {
            let decision = Decision::read(row)?;
            if decision.is_in(run) && decision.is_asked_for(by, asked.all) {
                decisions.push(decision);
            }
        }
    }
    Ok(Decisions {
        run,
        decisions,
        by: by.map(str::to_owned),
    })
}

impl Decision {
    fn read(row: logdb::EventRow) -> anyhow::Result<Decision> {
        let unreadable = || format!("cannot read the {OWNER_ACTED_EVENT} event {}", row.id);
        let mut acted: Acted = serde_json::from_value(row.fields).with_context(unreadable)?;
        acted.stood.remove("message");
        Ok(Decision {
            at: Timestamp::from_microsecond(row.at_micros).with_context(unreadable)?,
            invocation: row.invocation,
            acted,
        })
    }

    fn is_in(&self, run: &RunSpan) -> bool {
        match self.acted.run {
            Some(id) => RunId(id) == run.id,
            None => run.holds(self.at),
        }
    }

    fn is_asked_for(&self, by: Option<&str>, all: bool) -> bool {
        match by {
            Some(by) => self.acted.actor == by,
            None => all || self.acted.actor != OWNER_ACTOR,
        }
    }
}

impl Acted {
    fn said(&self, field: &str) -> Option<&str> {
        self.stood.get(field).and_then(Value::as_str)
    }

    fn subject(&self) -> String {
        let title = self.title.as_deref().unwrap_or_default();
        if let Some(of) = self.said("settings_of") {
            let when = |field: &str| self.said(field).unwrap_or("nothing");
            format!(
                "settings of {of}: {} to {}",
                when("settings_before"),
                when("settings_after")
            )
        } else if let Some(unit) = self.unit {
            format!("{title:?} (unit {unit})")
        } else if let Some(question) = self.question {
            format!("{title:?} ({})", QuestionRef::Id(QuestionId(question)))
        } else if let (Some(lane), Some(run)) = (self.said("goal_lane"), self.run) {
            match (self.said("goal_before"), self.said("goal_after")) {
                (Some(before), Some(after)) if before != after => {
                    format!("goal lane {lane}: {before:?} to {after:?} (run {run})")
                }
                (None, Some(goal)) => format!("goal lane {lane}: {goal:?} (run {run})"),
                _ => format!("goal lane {lane} (run {run})"),
            }
        } else if let (Some(command), Some(at)) = (self.said("command"), self.said("planned_for")) {
            format!("{command:?} at {at}")
        } else if let (Some(until), Some(run)) = (self.said("hold_until_after"), self.run) {
            format!("new claims held until {until} (run {run})")
        } else if let (Some(names), Some(run)) = (self.said("restarted"), self.run) {
            format!("{names} (run {run})")
        } else if let Some(run) = self.run {
            let lanes = |when: &str| self.stood.get(when).and_then(Value::as_i64);
            match (lanes("lanes_before"), lanes("lanes_after")) {
                (Some(before), Some(after)) if before != after => {
                    format!("lanes {before} to {after} (run {run})")
                }
                _ => format!("run {run}"),
            }
        } else if let Some(key) = self.said("key") {
            key.to_owned()
        } else if let Some(limit) = self.said("limit") {
            let when = |field: &str| self.said(field).unwrap_or("not set");
            format!(
                "machine limit {limit}: {} to {}",
                when("limit_before"),
                when("limit_after")
            )
        } else {
            title.to_owned()
        }
    }
}

impl Render for Decisions {
    fn human(&self) -> String {
        let Some(run) = &self.run else {
            return String::from(
                "no run has started, so no decision was made for the operator in one",
            );
        };
        if self.decisions.is_empty() {
            return match &self.by {
                Some(by) => format!(
                    "{} made no decision in run {}",
                    tracker::actor_in_words(by),
                    run.id
                ),
                None => format!("no decision was made for the operator in run {}", run.id),
            };
        }
        let mut rows = vec![["TIME", "WHO", "ACTION", "ON", "WHY"].map(String::from)];
        for Decision { at, acted, .. } in &self.decisions {
            rows.push([
                at.to_string(),
                acted.actor.clone(),
                acted.action.clone(),
                acted.subject(),
                acted
                    .reason
                    .as_deref()
                    .unwrap_or(FORGOTTEN)
                    .replace('\n', " ⏎ "),
            ]);
        }
        table(&rows)
    }
}
