use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use super::whose::{Attempt, Whose};
use super::{Held, open};

const UNITS_IN_HAND: &str = "
SELECT id, attempt, title, state, holder FROM state.unit WHERE state IN ('claimed', 'waiting')";
const JOBS_THAT_RUN: &str = "SELECT id FROM state.job WHERE ended_at IS NULL";
const CLAIMED: &str = "claimed";

#[derive(Default)]
pub(super) struct Holders {
    attempts: HashMap<Attempt, String>,
    sessions: HashMap<String, String>,
}

impl Holders {
    pub fn read(state_dir: &Path) -> anyhow::Result<Holders> {
        let mut holders = Holders::default();
        let Some(opened) = open(state_dir)?.filter(|opened| opened.has_store) else {
            return Ok(holders);
        };
        let whose = Whose::read(&opened)?;
        for row in opened.reader.query(JOBS_THAT_RUN)?.rows {
            for session in row
                .first()
                .and_then(Value::as_i64)
                .map(|job| whose.of_job(job))
                .into_iter()
                .flatten()
            {
                holders
                    .sessions
                    .insert(session, String::from("it still runs"));
            }
        }
        for row in opened.reader.query(UNITS_IN_HAND)?.rows {
            let [
                Value::Number(unit),
                Value::Number(attempt),
                Value::String(title),
                Value::String(state),
                holder,
            ] = row.as_slice()
            else {
                anyhow::bail!("expected the id, attempt, title, state and holder of a unit");
            };
            let Some(attempt) = unit.as_i64().zip(attempt.as_i64()) else {
                continue;
            };
            let why = if state == CLAIMED {
                format!("it holds unit {unit}, {title:?}, now")
            } else {
                format!("unit {unit}, {title:?}, waits and goes on from what it did")
            };
            let by_holder = holder.as_str().map(|holder| whose.of_holder(holder));
            for session in whose
                .of_attempt(attempt)
                .into_iter()
                .chain(by_holder.into_iter().flatten())
            {
                holders.sessions.insert(session, why.clone());
            }
            holders.attempts.insert(attempt, why);
        }
        Ok(holders)
    }

    pub fn why_session(&self, session: &str) -> Option<&str> {
        self.sessions.get(session).map(String::as_str)
    }

    pub fn why(&self, held: &Held) -> Option<&str> {
        let by_attempt = held.attempt.and_then(|attempt| self.attempts.get(&attempt));
        by_attempt.map(String::as_str).or_else(|| {
            held.sessions
                .iter()
                .find_map(|session| self.why_session(session))
        })
    }
}
