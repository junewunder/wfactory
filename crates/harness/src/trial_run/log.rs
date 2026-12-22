use std::path::Path;

use experiments::{Arm, Usage, Worker};
use wf::anyhow::{Context, Result};
use wf::{Value, json};

const UNIT: &str = "unit";
const DEFAULT_WORKER: &str = "default";

#[derive(Debug)]
pub struct Told {
    pub arm: Arm,
    pub worker: Worker,
    pub sessions: Vec<String>,
    pub outcome: String,
    pub cause: Option<String>,
    pub last_said: Option<String>,
    pub usage: Usage,
    pub facts: serde_json::Map<String, Value>,
}

impl Told {
    pub fn by(state_dir: &Path) -> Result<Told> {
        let reader = logdb::Reader::open(&wf::log_path(state_dir), None)?;
        let events = |name: &str| -> Result<Vec<Value>> {
            let rows = reader.events(&logdb::Filter {
                name: Some(name.to_owned()),
                limit: u32::MAX,
                ..Default::default()
            })?;
            Ok(rows.into_iter().map(|row| row.fields).collect())
        };
        let given = events("arm.given")?
            .into_iter()
            .next()
            .context("no session was given an arm")?;
        let selected = events("worker.selected")?;
        let mut sessions: Vec<String> = Vec::new();
        for id in selected.iter().filter_map(|event| text(event, "session")) {
            if !sessions.contains(&id) {
                sessions.push(id);
            }
        }
        let costs = cost::units(state_dir, None)?;
        let mut figures = costs.landed.totals;
        figures += costs.in_flight.totals;
        figures += costs.ended_without_landing.totals;
        Ok(Told {
            arm: Arm {
                name: text(&given, "arm").context("arm.given names no arm")?,
                fingerprint: text(&given, "fingerprint").context("arm.given has no fingerprint")?,
            },
            worker: worker(selected.first(), &given),
            sessions,
            outcome: events("run.ended")?
                .last()
                .and_then(|event| text(event, "outcome"))
                .context("no run of its unit ended")?,
            cause: events("transition")?
                .iter()
                .rfind(|event| event["machine"] == UNIT)
                .and_then(named_cause),
            last_said: events("session.ended")?
                .last()
                .and_then(|event| text(event, "said")),
            usage: Usage {
                input_tokens: figures.total.input_tokens,
                cached_input_tokens: figures.total.cached_input_tokens,
                output_tokens: figures.total.output_tokens,
            },
            facts: [
                ("reviews", figures.review.sessions),
                ("sessions_without_full_usage", figures.total.usage_unknown),
            ]
            .into_iter()
            .map(|(name, count)| (name.to_owned(), json!(count)))
            .collect(),
        })
    }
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
        settings: of("permission_mode")
            .map(|mode| (String::from("permission_mode"), json!(mode)))
            .into_iter()
            .collect(),
    }
}

fn named_cause(moved: &Value) -> Option<String> {
    let detail: Value = serde_json::from_str(moved["detail"].as_str()?).ok()?;
    text(&detail["cause"], "named")
}
