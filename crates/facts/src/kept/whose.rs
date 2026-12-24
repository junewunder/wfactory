use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::Timestamp;
use lane::{CLAUDE_HOLDER_PREFIX, T3_HOLDER_PREFIX};
use serde_json::Value;

use super::Opened;
use crate::logged::from_micros;

const RUNS: &str = "
SELECT at,
  COALESCE(json_extract(fields, '$.unit'), json_extract(fields, '$.task')),
  json_extract(fields, '$.attempt'), json_extract(fields, '$.job'),
  json_extract(fields, '$.session'), json_extract(fields, '$.thread')
FROM event WHERE name IN ('worker.selected', 'session.ended', 'review.ended') ORDER BY id";

const HAS_OPENED_SESSIONS: &str =
    "SELECT 1 FROM state.sqlite_master WHERE type = 'table' AND name = 'opened_session'";
const OPENED_SESSIONS: &str =
    "SELECT session, thread FROM state.opened_session WHERE thread IS NOT NULL";

pub(super) type Attempt = (i64, i64);

pub(super) struct JobOfASession {
    pub session: Option<String>,
    pub attempt: Option<Attempt>,
    pub first: Timestamp,
    pub last: Timestamp,
}

#[derive(Default)]
pub(super) struct Whose {
    pub jobs: BTreeMap<i64, JobOfASession>,
    attempts: BTreeMap<Attempt, BTreeSet<String>>,
    threads: HashMap<String, BTreeSet<String>>,
}

pub(super) fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn all(sessions: Option<&BTreeSet<String>>) -> Vec<String> {
    sessions.into_iter().flatten().cloned().collect()
}

impl Whose {
    pub fn read(opened: &Opened) -> anyhow::Result<Whose> {
        let mut whose = Whose::default();
        for row in opened.reader.query(RUNS)?.rows {
            let [at, unit, attempt, job, session, thread] = row.as_slice() else {
                continue;
            };
            let at = from_micros(at.as_i64().unwrap_or_default())?;
            let attempt = unit.as_i64().zip(attempt.as_i64());
            let session = text(session);
            if let Some(job) = job.as_i64() {
                let known = whose.jobs.entry(job).or_insert(JobOfASession {
                    session: None,
                    attempt,
                    first: at,
                    last: at,
                });
                known.last = at;
                known.session = session.clone().or(known.session.take());
            }
            if let Some(session) = session {
                if let Some(attempt) = attempt {
                    let of_it = whose.attempts.entry(attempt).or_default();
                    of_it.insert(session.clone());
                }
                if let Some(thread) = text(thread) {
                    whose.threads.entry(thread).or_default().insert(session);
                }
            }
        }
        if opened.has_store && !opened.reader.query(HAS_OPENED_SESSIONS)?.rows.is_empty() {
            for row in opened.reader.query(OPENED_SESSIONS)?.rows {
                if let [Value::String(session), Value::String(thread)] = row.as_slice() {
                    let of_it = whose.threads.entry(thread.clone()).or_default();
                    of_it.insert(session.clone());
                }
            }
        }
        Ok(whose)
    }

    pub fn of_attempt(&self, attempt: Attempt) -> Vec<String> {
        all(self.attempts.get(&attempt))
    }

    pub fn of_unit(&self, unit: i64) -> Vec<String> {
        let of_it: BTreeSet<&String> = self
            .attempts
            .range((unit, i64::MIN)..=(unit, i64::MAX))
            .flat_map(|(_, sessions)| sessions)
            .collect();
        of_it.into_iter().cloned().collect()
    }

    pub fn of_thread(&self, thread: &str) -> Vec<String> {
        match all(self.threads.get(thread)) {
            unknown if unknown.is_empty() => vec![thread.to_owned()],
            sessions => sessions,
        }
    }

    pub fn of_holder(&self, holder: &str) -> Vec<String> {
        if let Some(session) = holder.strip_prefix(CLAUDE_HOLDER_PREFIX) {
            vec![session.to_owned()]
        } else if let Some(thread) = holder.strip_prefix(T3_HOLDER_PREFIX) {
            self.of_thread(thread)
        } else {
            Vec::new()
        }
    }

    pub fn of_job(&self, job: i64) -> Vec<String> {
        let session = self.jobs.get(&job).and_then(|run| run.session.clone());
        session.into_iter().collect()
    }
}
