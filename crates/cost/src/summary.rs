use std::collections::{HashMap, HashSet};
use std::ops::AddAssign;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use serde::Serialize;
use tracker::{LandedUnit, UnitId};
use wf::UnitState;

use crate::figures::{Usage, sum_of_known, tokens_in_words};
use crate::sessions::{self, Session, Step};
use crate::units::{Place, Row, attempted, open};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Spent {
    pub sessions: u64,
    pub usage_unknown: u64,
    pub tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

impl Default for Spent {
    fn default() -> Self {
        Spent {
            sessions: 0,
            usage_unknown: 0,
            tokens: Some(0),
            input_tokens: Some(0),
            cached_input_tokens: Some(0),
            output_tokens: Some(0),
        }
    }
}

impl AddAssign<Usage> for Spent {
    fn add_assign(&mut self, usage: Usage) {
        let first = self.sessions == 0;
        let plus = |so_far: Option<u64>, more| sum_of_known(so_far.filter(|_| !first), more);
        self.input_tokens = plus(self.input_tokens, usage.input_tokens);
        self.cached_input_tokens = plus(self.cached_input_tokens, usage.cached_input_tokens);
        self.output_tokens = plus(self.output_tokens, usage.output_tokens);
        self.tokens = sum_of_known(
            sum_of_known(self.input_tokens, self.cached_input_tokens),
            self.output_tokens,
        );
        self.sessions += usage.sessions;
        self.usage_unknown += usage.usage_unknown;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PerLandedChange {
    pub sessions: f64,
    pub usage_unknown: u64,
    pub tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

impl PerLandedChange {
    fn of(everything: &Spent, landed: usize) -> Option<PerLandedChange> {
        let changes = u64::try_from(landed).ok().filter(|changes| *changes > 0)?;
        let share =
            |tokens: Option<u64>| tokens.map(|tokens| tokens.saturating_add(changes / 2) / changes);
        Some(PerLandedChange {
            sessions: (everything.sessions as f64 / changes as f64 * 10.0).round() / 10.0,
            usage_unknown: everything.usage_unknown,
            tokens: share(everything.tokens),
            input_tokens: share(everything.input_tokens),
            cached_input_tokens: share(everything.cached_input_tokens),
            output_tokens: share(everything.output_tokens),
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ByPlace {
    pub landed: Spent,
    pub in_flight: Spent,
    pub ended_without_landing: Spent,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ByStep {
    pub implementation: Spent,
    pub repair: Spent,
    pub review: Spent,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub since: Option<Timestamp>,
    pub landed: Vec<LandedUnit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_landed_change: Option<PerLandedChange>,
    pub spent: Spent,
    pub by_place: ByPlace,
    pub by_step: ByStep,
}

fn still_runs(session: &Session, unit: &Row, state: UnitState) -> bool {
    session.ended_at.is_none()
        && session.attempt == i64::from(unit.attempt)
        && matches!(
            state,
            UnitState::Claimed
                | UnitState::Parking
                | UnitState::Dropping
                | UnitState::Requeueing
                | UnitState::Waiting
        )
}

pub fn summary(state_dir: &Path, since: Option<Timestamp>) -> anyhow::Result<Summary> {
    let (conn, reader) = open(state_dir)?;
    let sessions = sessions::read(&reader, None)?;
    let units: HashMap<UnitId, Row> = attempted(&conn)?
        .into_iter()
        .map(|row| (row.unit, row))
        .collect();
    let landed = tracker::landed_since(&conn, since.unwrap_or(Timestamp::MIN))?;
    let ever_landed: HashSet<UnitId> = tracker::landed_since(&conn, Timestamp::MIN)?
        .into_iter()
        .map(|landed| landed.unit)
        .collect();
    let mut spent = Spent::default();
    let mut by_place = ByPlace::default();
    let mut by_step = ByStep::default();
    for session in sessions {
        let id = UnitId(session.unit);
        let unit = units
            .get(&id)
            .with_context(|| format!("the journal has a session of {id}, never attempted"))?;
        let state = unit.state()?;
        let spent_at = session.ended_at.unwrap_or(session.started_at);
        if since.is_some_and(|since| spent_at < since.as_millisecond())
            && !still_runs(&session, unit, state)
        {
            continue;
        }
        let usage = session.usage;
        spent += usage;
        *match Place::of(state, ever_landed.contains(&id)) {
            Place::Landed => &mut by_place.landed,
            Place::InFlight => &mut by_place.in_flight,
            Place::EndedWithoutLanding => &mut by_place.ended_without_landing,
        } += usage;
        *match session.step {
            Step::Implementation => &mut by_step.implementation,
            Step::Repair => &mut by_step.repair,
            Step::Review => &mut by_step.review,
        } += usage;
    }
    Ok(Summary {
        since,
        per_landed_change: PerLandedChange::of(&spent, landed.len()),
        landed,
        spent,
        by_place,
        by_step,
    })
}

fn table(name: &str, rows: &[(&str, &Spent)]) -> String {
    let header = [
        "SESSIONS", "TOKENS", "IN", "CACHED", "OUT", "NO USAGE", name,
    ];
    let mut shown = vec![header.map(String::from)];
    shown.extend(rows.iter().map(|(name, spent)| {
        let words = |tokens| tokens_in_words(tokens, spent.usage_unknown);
        [
            spent.sessions.to_string(),
            words(spent.tokens),
            words(spent.input_tokens),
            words(spent.cached_input_tokens),
            words(spent.output_tokens),
            spent.usage_unknown.to_string(),
            (*name).to_owned(),
        ]
    }));
    wf::table(&shown)
}

impl PerLandedChange {
    fn human(&self) -> String {
        let words = |tokens| tokens_in_words(tokens, self.usage_unknown);
        let unknown = match self.usage_unknown {
            0 => String::new(),
            1 => String::from("; 1 session has unknown usage"),
            sessions => format!("; {sessions} sessions have unknown usage"),
        };
        format!(
            "per landed change: {} {} and {} tokens (in {}, cached {}, out {}{unknown})",
            self.sessions,
            if self.sessions == 1.0 {
                "session"
            } else {
                "sessions"
            },
            words(self.tokens),
            words(self.input_tokens),
            words(self.cached_input_tokens),
            words(self.output_tokens),
        )
    }
}

impl Summary {
    pub fn human(&self) -> String {
        let period = self.since.map_or_else(String::new, |since| {
            since.strftime(" since %Y-%m-%d %H:%M UTC").to_string()
        });
        let headline = self.per_landed_change.as_ref().map_or_else(
            || format!("nothing landed{period}, so nothing can be given per landed change"),
            |per_change| {
                let changes: Vec<String> = self
                    .landed
                    .iter()
                    .map(|landed| format!("  {} ({})", landed.title, landed.unit))
                    .collect();
                format!(
                    "{}\n\nlanded{period}: {}\n{}",
                    per_change.human(),
                    match changes.len() {
                        1 => String::from("1 change"),
                        many => format!("{many} changes"),
                    },
                    changes.join("\n")
                )
            },
        );
        let by_place = table(
            "WHERE IT WENT",
            &[
                ("units that landed", &self.by_place.landed),
                ("in flight", &self.by_place.in_flight),
                (
                    "ended without landing",
                    &self.by_place.ended_without_landing,
                ),
                ("everything spent", &self.spent),
            ],
        );
        let by_step = table(
            "STEP",
            &[
                ("implementation", &self.by_step.implementation),
                ("repair", &self.by_step.repair),
                ("review", &self.by_step.review),
            ],
        );
        format!("{headline}\n\n{by_place}\n\n{by_step}")
    }
}
