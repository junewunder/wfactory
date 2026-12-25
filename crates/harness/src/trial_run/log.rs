use std::path::Path;

use experiments::{Arm, Usage, Worker};
use logdb::EventRow;
use mining::Fingerprints;
use wf::anyhow::{Context, Result};
use wf::{Value, json};

use crate::arm::PLAN_TASK;

const UNIT: &str = "unit";
const DEFAULT_WORKER: &str = "default";
pub const CHECKED_BY: &str = "checked_by";

#[derive(Debug)]
pub struct Told {
    pub arm: Arm,
    pub worker: Worker,
    pub sessions: Vec<String>,
    pub outcome: Option<String>,
    pub cause: Option<String>,
    pub last_said: Option<String>,
    pub usage: Usage,
    pub facts: serde_json::Map<String, Value>,
}

impl Told {
    pub fn by(state_dir: &Path, asked: &Arm) -> Result<Told> {
        let costs = cost::units(state_dir, None)?;
        let mut figures = costs.landed.totals;
        figures += costs.in_flight.totals;
        figures += costs.ended_without_landing.totals;
        let mut told = Told::by_the_log_alone(state_dir, asked)?;
        told.facts.extend(
            [
                ("reviews", figures.review.sessions),
                ("sessions_without_full_usage", figures.total.usage_unknown),
            ]
            .map(|(name, count)| (name.to_owned(), json!(count))),
        );
        Ok(told)
    }

    pub fn by_a_candidate(state_dir: &Path, asked: &Arm) -> Told {
        let told = Told::by(state_dir, asked).unwrap_or_else(|error| {
            tracing::warn!(
                name: "trial.candidate_log_unread",
                why = %format!("{error:#}"),
                "trial.candidate_log_unread"
            );
            Told::by_what_is_left(state_dir, asked)
        });
        Told {
            arm: asked.clone(),
            ..told
        }
    }

    pub fn by_what_is_left(state_dir: &Path, asked: &Arm) -> Told {
        Told::by_the_log_alone(state_dir, asked).unwrap_or_else(|error| {
            tracing::warn!(
                name: "trial.log_unread",
                why = %format!("{error:#}"),
                "trial.log_unread"
            );
            Told::nothing(asked)
        })
    }

    fn nothing(asked: &Arm) -> Told {
        Told {
            arm: asked.clone(),
            worker: worker(None, &Value::Null),
            sessions: Vec::new(),
            outcome: None,
            cause: None,
            last_said: None,
            usage: Usage::UNREPORTED,
            facts: serde_json::Map::new(),
        }
    }

    fn by_the_log_alone(state_dir: &Path, asked: &Arm) -> Result<Told> {
        let reader = logdb::Reader::open(&wf::log_path(state_dir), None)?;
        let rows = |name: &str| {
            reader.events(&logdb::Filter {
                name: Some(name.to_owned()),
                limit: u32::MAX,
                ..Default::default()
            })
        };
        let events = |name: &str| -> Result<Vec<Value>> {
            Ok(rows(name)?.into_iter().map(|row| row.fields).collect())
        };
        let used = cost::logged_usage(&reader)?;
        let asks = rows("arm.given")?;
        let given = asks.first().map(|ask| &ask.fields);
        let selected = rows("worker.selected")?;
        let builds = the_one_that_builds(&selected, &asks).map(|event| &event.fields);
        let arm = match given {
            None => asked.clone(),
            Some(given) => Arm {
                name: text(given, "arm").context("arm.given names no arm")?,
                fingerprint: Fingerprints::logged(
                    &given["fingerprint"],
                    &given["fingerprints_by_effort"],
                )
                .of_a_session_at(builds.and_then(|event| event["effort_set"].as_str()))
                .context("arm.given has no fingerprint for the effort its session ran at")?
                .to_owned(),
            },
        };
        let mut sessions: Vec<String> = Vec::new();
        for id in selected
            .iter()
            .filter_map(|event| text(&event.fields, "session"))
        {
            if !sessions.contains(&id) {
                sessions.push(id);
            }
        }
        Ok(Told {
            arm,
            worker: worker(builds, given.unwrap_or(&Value::Null)),
            sessions,
            outcome: events("run.ended")?
                .last()
                .and_then(|event| text(event, "outcome")),
            cause: events("transition")?
                .iter()
                .rfind(|event| event["machine"] == UNIT)
                .and_then(named_cause),
            last_said: events("session.ended")?
                .last()
                .and_then(|event| text(event, "said")),
            usage: Usage {
                input_tokens: used.input_tokens,
                cached_input_tokens: used.cached_input_tokens,
                output_tokens: used.output_tokens,
            },
            facts: given
                .and_then(|given| text(given, CHECKED_BY))
                .map(|by| (CHECKED_BY.to_owned(), json!(by)))
                .into_iter()
                .collect(),
        })
    }
}

fn the_one_that_builds<'a>(selected: &'a [EventRow], asks: &[EventRow]) -> Option<&'a EventRow> {
    let logged = |event: &EventRow| (event.at_micros, event.id);
    let plans = |session: &EventRow| {
        asks.iter()
            .rfind(|ask| logged(ask) < logged(session))
            .is_some_and(|ask| ask.fields["task"] == PLAN_TASK)
    };
    selected
        .iter()
        .find(|session| !plans(session))
        .or(selected.first())
}

fn text(event: &Value, field: &str) -> Option<String> {
    event[field].as_str().map(String::from)
}

fn worker(selected: Option<&Value>, given: &Value) -> Worker {
    let named = text(given, "worker").filter(|name| name != DEFAULT_WORKER);
    let of = |field| selected.and_then(|event| text(event, field));
    Worker {
        name: named
            .or_else(|| of("provider"))
            .unwrap_or_else(|| DEFAULT_WORKER.to_owned()),
        model: of("model"),
        settings: ["effort", "permission_mode"]
            .into_iter()
            .filter_map(|field| Some((field.to_owned(), json!(of(field)?))))
            .collect(),
        scripted: false,
    }
}

fn named_cause(moved: &Value) -> Option<String> {
    let detail: Value = serde_json::from_str(moved["detail"].as_str()?).ok()?;
    text(&detail["cause"], "named")
}
