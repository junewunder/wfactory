use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use super::launches::Launches;
use super::whose::Whose;
use super::{Held, open};

const UNITS_IN_HAND: &str = "
SELECT id, title, state, holder FROM state.unit WHERE state IN ('claimed', 'waiting')";
const JOBS_THAT_RUN: &str = "SELECT id FROM state.job WHERE ended_at IS NULL";
const CLAIMED: &str = "claimed";

#[derive(Default)]
pub(super) struct Holders {
    units: HashMap<i64, String>,
    sessions: HashMap<String, String>,
}

impl Holders {
    pub fn read(state_dir: &Path) -> anyhow::Result<Holders> {
        let mut holders = Holders::default();
        let Some(opened) = open(state_dir)?.filter(|opened| opened.has_store) else {
            return Ok(holders);
        };
        let whose = Whose::read(&opened)?;
        let launches = Launches::read(&opened, &whose)?;
        let running = opened.reader.query(JOBS_THAT_RUN)?.rows;
        for job in running.iter().filter_map(|row| row.first()?.as_i64()) {
            for (_, sessions) in launches.of_job(job).unwrap_or_default() {
                let why = format!(
                    "job {job}, started by it or for its unit, had not ended when wf last looked, and job observe {job} looks again"
                );
                let started = sessions
                    .iter()
                    .map(|session| (session.clone(), why.clone()));
                holders.sessions.extend(started);
            }
        }
        for job in running.iter().filter_map(|row| row.first()?.as_i64()) {
            for session in whose.of_job(job) {
                holders
                    .sessions
                    .insert(session, String::from("it still runs"));
            }
        }
        for row in opened.reader.query(UNITS_IN_HAND)?.rows {
            let [
                Value::Number(unit),
                Value::String(title),
                Value::String(state),
                holder,
            ] = row.as_slice()
            else {
                anyhow::bail!("expected the id, title, state and holder of a unit");
            };
            let Some(id) = unit.as_i64() else {
                continue;
            };
            let why = if state == CLAIMED {
                format!("it holds unit {unit}, {title:?}, now")
            } else {
                format!("unit {unit}, {title:?}, waits and goes on from what it did")
            };
            let by_holder = holder.as_str().map(|holder| whose.of_holder(holder));
            for session in whose
                .of_unit(id)
                .into_iter()
                .chain(by_holder.into_iter().flatten())
            {
                holders.sessions.insert(session, why.clone());
            }
            holders.units.insert(id, why);
        }
        Ok(holders)
    }

    pub fn why_session(&self, session: &str) -> Option<&str> {
        self.sessions.get(session).map(String::as_str)
    }

    pub fn why(&self, held: &Held) -> Option<&str> {
        let by_unit = held.unit.and_then(|unit| self.units.get(&unit));
        by_unit.map(String::as_str).or_else(|| {
            held.sessions
                .iter()
                .find_map(|session| self.why_session(session))
        })
    }
}
