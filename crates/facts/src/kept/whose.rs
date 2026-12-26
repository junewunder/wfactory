use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::Timestamp;
use lane::{CLAUDE_HOLDER_PREFIX, CODEX_HOLDER_PREFIX, CONFLICT_TAG, T3_HOLDER_PREFIX};
use serde_json::Value;

use super::Opened;
use crate::logged::from_micros;

const RUNS: &str = "
SELECT at,
  COALESCE(json_extract(fields, '$.unit'), json_extract(fields, '$.task')),
  json_extract(fields, '$.attempt'), json_extract(fields, '$.job'),
  json_extract(fields, '$.session'), json_extract(fields, '$.thread'),
  json_extract(fields, '$.holder')
FROM event WHERE name IN ('worker.selected', 'session.ended', 'review.ended') ORDER BY id";

const SETTLED_CONFLICTS: &str = "
SELECT id, at, name, json_extract(fields, '$.id'), json_extract(fields, '$.tag'),
  json_extract(fields, '$.session')
FROM event WHERE name IN ('job.launched', 'conflict.session_ended', 'conflict.moved',
  'conflict.reused') ORDER BY id";

const OPENED_SESSIONS: &str =
    "SELECT session, thread FROM state.opened_session WHERE thread IS NOT NULL";

const RAN_A_HOOK: &str = "
SELECT json_extract(fields, '$.unit') FROM span
WHERE name = 'hook' AND json_extract(fields, '$.unit') IS NOT NULL
  AND json_extract(fields, '$.session') = ";

const ENDED_WITH_A_RESULT: &str = "
SELECT unit FROM state.effect
WHERE kind IN ('session', 'review') AND json_valid(result) AND json_extract(result, '";

pub(super) type Attempt = (i64, i64);

pub(super) struct JobOfASession {
    pub sessions: BTreeSet<String>,
    pub attempt: Option<Attempt>,
    pub first: Timestamp,
    pub last: Timestamp,
}

#[derive(Default)]
pub(super) struct Whose {
    pub jobs: BTreeMap<i64, JobOfASession>,
    attempts: BTreeMap<Attempt, BTreeSet<String>>,
    threads: HashMap<String, BTreeSet<String>>,
    units: BTreeSet<i64>,
    settling: HashMap<i64, i64>,
}

pub(super) fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn all(sessions: Option<&BTreeSet<String>>) -> Vec<String> {
    sessions.into_iter().flatten().cloned().collect()
}

pub(super) fn unit_of_the_apps_own_id(
    opened: &Opened,
    session: &str,
) -> anyhow::Result<Option<i64>> {
    let session = format!("'{}'", session.replace('\'', "''"));
    let last = "ORDER BY id DESC LIMIT 1";
    let mut asked = vec![format!("{RAN_A_HOOK}{session} {last}")];
    if opened.store_has("effect")? {
        let own_id = lane::APPS_OWN_ID_IN_A_RESULT;
        asked.push(format!(
            "{ENDED_WITH_A_RESULT}{own_id}') = {session} {last}"
        ));
    }
    for sql in asked {
        let found = opened.reader.query(&sql)?.rows;
        if let Some(unit) = found.first().and_then(|row| row.first()?.as_i64()) {
            return Ok(Some(unit));
        }
    }
    Ok(None)
}

impl Whose {
    pub fn read(opened: &Opened) -> anyhow::Result<Whose> {
        let mut whose = Whose::default();
        let mut known_by_holder: Vec<(Attempt, String)> = Vec::new();
        for row in opened.reader.query(RUNS)?.rows {
            let [at, unit, attempt, job, session, thread, holder] = row.as_slice() else {
                continue;
            };
            let at = from_micros(at.as_i64().unwrap_or_default())?;
            let attempt = unit.as_i64().zip(attempt.as_i64());
            let (session, thread) = (text(session), text(thread));
            whose.units.extend(unit.as_i64());
            if let Some(job) = job.as_i64() {
                let known = whose.jobs.entry(job).or_insert(JobOfASession {
                    sessions: BTreeSet::new(),
                    attempt,
                    first: at,
                    last: at,
                });
                known.last = at;
                if let Some(session) = &session {
                    known.sessions = BTreeSet::from([session.clone()]);
                }
            }
            if let Some(session) = session {
                if let Some(attempt) = attempt {
                    let of_it = whose.attempts.entry(attempt).or_default();
                    of_it.insert(session.clone());
                }
                if let Some(thread) = thread {
                    whose.threads.entry(thread).or_default().insert(session);
                }
            } else {
                let holder = thread
                    .map(|thread| format!("{T3_HOLDER_PREFIX}{thread}"))
                    .or_else(|| text(holder));
                known_by_holder.extend(attempt.zip(holder));
            }
        }
        whose.read_settled_conflicts(opened)?;
        if opened.store_has("opened_session")? {
            for row in opened.reader.query(OPENED_SESSIONS)?.rows {
                if let [Value::String(session), Value::String(thread)] = row.as_slice() {
                    let of_it = whose.threads.entry(thread.clone()).or_default();
                    of_it.insert(session.clone());
                }
            }
        }
        for (attempt, holder) in known_by_holder {
            let of_it = whose.of_holder(&holder);
            whose.attempts.entry(attempt).or_default().extend(of_it);
        }
        Ok(whose)
    }

    fn read_settled_conflicts(&mut self, opened: &Opened) -> anyhow::Result<()> {
        let mut settling = None;
        for row in opened.reader.query(SETTLED_CONFLICTS)?.rows {
            let [event, at, Value::String(name), job, tag, session] = row.as_slice() else {
                continue;
            };
            if name == "job.launched" {
                let settles = tag
                    .as_str()
                    .is_some_and(|tag| tag.starts_with(CONFLICT_TAG));
                settling = job.as_i64().filter(|_| settles).or(settling);
            } else if let Some(job) = settling {
                if let Some(session) = text(session) {
                    let at = from_micros(at.as_i64().unwrap_or_default())?;
                    let known = self.jobs.entry(job).or_insert(JobOfASession {
                        sessions: BTreeSet::new(),
                        attempt: None,
                        first: at,
                        last: at,
                    });
                    known.last = at;
                    known.sessions.insert(session);
                }
                self.settling
                    .extend(event.as_i64().map(|event| (event, job)));
            }
        }
        Ok(())
    }

    pub fn of_settled_conflict(&self, moved: i64) -> Vec<String> {
        self.settling
            .get(&moved)
            .map_or_else(Vec::new, |job| self.of_job(*job))
    }

    pub fn a_session_ran_for(&self, unit: i64) -> bool {
        self.units.contains(&unit)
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

    pub fn units_and_sessions(&self) -> impl Iterator<Item = (i64, &str)> {
        self.attempts.iter().flat_map(|((unit, _), sessions)| {
            sessions.iter().map(|session| (*unit, session.as_str()))
        })
    }

    pub fn unit_of(&self, session: &str) -> Option<i64> {
        self.attempts
            .iter()
            .rfind(|(_, sessions)| sessions.contains(session))
            .map(|((unit, _), _)| *unit)
    }

    pub fn of_thread(&self, thread: &str) -> Vec<String> {
        match all(self.threads.get(thread)) {
            unknown if unknown.is_empty() => vec![thread.to_owned()],
            sessions => sessions,
        }
    }

    pub fn of_holder(&self, holder: &str) -> Vec<String> {
        let its_own = [CLAUDE_HOLDER_PREFIX, CODEX_HOLDER_PREFIX]
            .iter()
            .find_map(|prefix| holder.strip_prefix(prefix));
        if let Some(session) = its_own {
            vec![session.to_owned()]
        } else if let Some(thread) = holder.strip_prefix(T3_HOLDER_PREFIX) {
            self.of_thread(thread)
        } else {
            Vec::new()
        }
    }

    pub fn of_job(&self, job: i64) -> Vec<String> {
        all(self.jobs.get(&job).map(|run| &run.sessions))
    }
}
