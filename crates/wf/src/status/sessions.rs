use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{LatestCall, RunsAt, Worker, WorkerChoice};
use os::Os;
use secrets::Secrets;
use serde::Serialize;
use store::Store;

use super::within;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionLine {
    pub unit: i64,
    #[serde(flatten)]
    pub issue_people: Option<tracker::IssuePeople>,
    pub attempt: u32,
    pub step: String,
    pub job: i64,
    pub runs_at: Option<RunsAt>,
    pub last_output: Option<Timestamp>,
    pub last_call: Option<CallLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CallLine {
    pub tool: String,
    #[serde(flatten)]
    pub input: InputShown,
    pub called_at: Option<Timestamp>,
    pub open: bool,
    pub earlier_open: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputShown {
    Input(String),
    InputLeftOut(&'static str),
}

const SECRETS_NOT_READ: &str = "the .env files that say what to hide in it were not read in time";

impl CallLine {
    fn of(latest: &LatestCall, secrets: Option<&Secrets>) -> CallLine {
        CallLine {
            tool: latest.call.name.clone(),
            input: match secrets {
                Some(secrets) => InputShown::Input(lane::start_of_input(&latest.call, secrets)),
                None => InputShown::InputLeftOut(SECRETS_NOT_READ),
            },
            called_at: latest.called_at,
            open: latest.open,
            earlier_open: latest.earlier_open,
        }
    }

    pub(super) fn input(&self) -> Option<&str> {
        match &self.input {
            InputShown::Input(input) => Some(input),
            InputShown::InputLeftOut(_) => None,
        }
    }
}

const WIDTH: usize = 80;

fn on_lines(parts: &[String], indent: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in parts {
        match lines.last_mut() {
            Some(line) if line.chars().count() + ", ".len() + part.chars().count() < WIDTH => {
                line.push_str(&format!(", {part}"));
            }
            Some(line) => {
                line.push(',');
                lines.push(format!("{indent}  {part}"));
            }
            None => lines.push(format!("{indent}{part}")),
        }
    }
    lines
}

fn lasted(since: Timestamp, now: Timestamp) -> String {
    let seconds = now.duration_since(since).as_secs().max(0);
    format!("{:#}", SignedDuration::from_secs(seconds))
}

impl SessionLine {
    pub(super) fn is_of(&self, (unit, attempt): (Option<i64>, Option<u32>)) -> bool {
        unit == Some(self.unit) && attempt == Some(self.attempt)
    }

    pub(super) fn runs_at_lines(&self, indent: &str) -> Vec<String> {
        let Some(runs_at) = &self.runs_at else {
            return vec![format!(
                "{indent}model and effort not recorded: an earlier wf started it"
            )];
        };
        let started = [
            format!("worker {}", runs_at.worker),
            runs_at.at.model.in_words("model"),
            runs_at.at.effort.in_words("effort"),
        ];
        let mut lines = on_lines(&started, indent);
        if let Some(next) = &runs_at.next {
            let mut differs: Vec<String> = next
                .each()
                .map(|(name, stated)| stated.in_words(name))
                .collect();
            if let Some(first) = differs.first_mut() {
                first.insert_str(0, "the next session differs: ");
            }
            lines.extend(on_lines(&differs, indent));
        }
        lines
    }

    pub(super) fn add_runs_at(&self, text: &mut String, indent: &str) {
        for line in self.runs_at_lines(indent) {
            text.push_str(&line);
            text.push('\n');
        }
    }

    pub(super) fn says(&self, now: Timestamp) -> String {
        let input = self.last_call.as_ref().map(|call| match &call.input {
            InputShown::Input(input) => format!(" `{input}`"),
            InputShown::InputLeftOut(why) => format!(" (input left out: {why})"),
        });
        self.in_words(now, &input.unwrap_or_default())
    }

    pub(super) fn without_its_input(&self, now: Timestamp) -> String {
        self.in_words(now, "")
    }

    fn in_words(&self, now: Timestamp, input: &str) -> String {
        let Some(last_output) = self.last_output else {
            return format!("{}: nothing written yet", self.step);
        };
        let mut text = format!("{}: ", self.step);
        if let Some(call) = &self.last_call {
            let tool = &call.tool;
            let ago = match call.called_at {
                Some(at) => lasted(at, now),
                None => format!("at least {}", lasted(last_output, now)),
            };
            text.push_str(&if call.open {
                format!("{tool}{input} open for {ago}, ")
            } else {
                format!("last called {tool}{input} {ago} ago, which has ended, ")
            });
            match call.earlier_open {
                0 => {}
                1 => text.push_str("1 earlier call still open, "),
                more => text.push_str(&format!("{more} earlier calls still open, ")),
            }
        }
        text.push_str(&format!("last output {} ago", lasted(last_output, now)));
        text
    }
}

fn last_output(output: &std::path::Path) -> Option<Timestamp> {
    let about = std::fs::metadata(output).ok()?;
    (about.len() > 0)
        .then(|| about.modified().ok())
        .flatten()
        .and_then(|at| at.try_into().ok())
}

pub fn sessions<'w>(
    store: &mut Store,
    os: &dyn Os,
    now: Timestamp,
    worker_for: impl Fn(&WorkerChoice) -> Option<&'w dyn Worker>,
    limit: Duration,
) -> anyhow::Result<Vec<SessionLine>> {
    let found: Vec<_> = lane::sessions_in_flight(store, os, now)?
        .into_iter()
        .map(|session| {
            let output = &session.job.spec.output;
            let last_output = last_output(output);
            let worker = session.worker.as_ref().and_then(&worker_for);
            let latest = worker.and_then(|worker| worker.latest_call(output));
            (session, last_output, latest)
        })
        .collect();
    let trees: Vec<_> = found
        .iter()
        .filter(|(_, _, latest)| latest.is_some())
        .map(|(session, ..)| session.job.spec.dir.clone())
        .collect();
    let secrets = if trees.is_empty() {
        None
    } else {
        within(limit, move || {
            lane::secrets_near(trees.iter().map(std::path::PathBuf::as_path))
        })
    };
    found
        .into_iter()
        .map(|(session, last_output, latest)| {
            Ok(SessionLine {
                unit: session.unit.0,
                issue_people: tracker::issue_people_at(
                    store.sql()?,
                    session.unit,
                    Some(session.attempt),
                )?,
                attempt: session.attempt,
                step: session.step,
                job: session.job.id.0,
                runs_at: session.runs_at,
                last_output,
                last_call: latest.map(|latest| CallLine::of(&latest, secrets.as_ref())),
            })
        })
        .collect()
}
