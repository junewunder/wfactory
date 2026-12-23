use std::fmt;

use anyhow::{Context, bail};
use jiff::{SignedDuration, Timestamp, Unit};
use wf::report::one_line;

use crate::calls::{Calls, StateLog};
use crate::comparison::Period;
use crate::friction::{FrictionList, friction};
use crate::offers::once_each;

const MAX_KNOWN: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Measured {
    pub name: String,
    pub sessions: usize,
    pub sessions_judged: usize,
    pub units: usize,
    pub over: Period,
}

impl StateLog {
    pub fn measured(&self, name: &str) -> anyhow::Result<Measured> {
        let mut calls = self.calls(None, &[])?;
        calls.sessions = once_each(&calls.sessions).cloned().collect();
        let listed = friction(&calls);
        let Some(found) = listed.named(name) else {
            bail!(
                "no friction that counts sessions is named {name}: {}",
                known(&listed)
            );
        };
        Ok(Measured {
            name: found.name.clone(),
            sessions: found.sessions,
            sessions_judged: found.coverage.sessions_judged,
            units: found.units,
            over: whole_seconds_around(&calls)?,
        })
    }
}

fn known(listed: &FrictionList) -> String {
    let all = &listed.friction;
    if all.is_empty() {
        return String::from("the log holds none yet");
    }
    let mut lines = vec![String::from(
        "the log holds these, the most sessions first:",
    )];
    lines.extend(
        all.iter()
            .take(MAX_KNOWN)
            .map(|friction| format!("  {}  {}", friction.name, one_line(&friction.title))),
    );
    let left = all.len().saturating_sub(MAX_KNOWN);
    if left > 0 {
        lines.push(format!("  and {left} more, which friction list shows"));
    }
    lines.join("\n")
}

pub(crate) fn whole_seconds_around(calls: &Calls) -> anyhow::Result<Period> {
    let ended = || calls.sessions.iter().map(|session| session.last_at_micros);
    let (first, last) = ended()
        .min()
        .zip(ended().max())
        .context("the log holds no session")?;
    let second = |micros| -> anyhow::Result<Timestamp> {
        let at = Timestamp::from_microsecond(micros)?;
        Ok(at.round(
            jiff::TimestampRound::new()
                .smallest(Unit::Second)
                .mode(jiff::RoundMode::Floor),
        )?)
    };
    Ok(Period {
        from: second(first)?,
        to: second(last)?.checked_add(SignedDuration::from_secs(1))?,
    })
}

impl fmt::Display for Measured {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} in {} of {} judged sessions across {} units, among the sessions that ended in {}",
            self.name, self.sessions, self.sessions_judged, self.units, self.over
        )
    }
}
