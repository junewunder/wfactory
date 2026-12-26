use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::Serialize;

use super::checkout::{Checkout, Line};
use super::parts::Kind;
use super::pieces::{Fingerprint, Pieces};
use super::{Harness, Unknown};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    StoodBefore,
    Added,
    Changed,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct State {
    pub change: Change,
    pub at: Option<Timestamp>,
    pub commit: Option<String>,
    pub fingerprint: Option<Fingerprint>,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub piece: String,
    pub kind: Kind,
    pub states: Vec<State>,
    pub sessions_without_it: usize,
    pub sessions_under_another_state: usize,
    pub sessions_unknown: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct History {
    pub since: Timestamp,
    pub of: String,
    pub history_is_cut_short: bool,
    pub sessions: usize,
    pub sessions_with_no_known_harness: BTreeMap<Unknown, usize>,
    pub sessions_derived_another_way: usize,
    pub changed: Vec<Changed>,
    pub unchanged: Vec<String>,
}

fn states_of(name: &str, line: &Line) -> (Option<Kind>, Vec<State>) {
    let mut states = Vec::new();
    let mut before = line.starts_with.get(name);
    let mut kind = before.map(|piece| piece.kind);
    if let Some(piece) = before {
        states.push(State {
            change: Change::StoodBefore,
            at: None,
            commit: None,
            fingerprint: Some(piece.fingerprint.clone()),
            sessions: 0,
        });
    }
    for (landed, pieces) in &line.states {
        let now = pieces.get(name);
        kind = now.map(|piece| piece.kind).or(kind);
        let change = match (before, now) {
            (None, Some(_)) => Some(Change::Added),
            (Some(_), None) => Some(Change::Removed),
            (Some(before), Some(now)) if before.fingerprint != now.fingerprint => {
                Some(Change::Changed)
            }
            _ => None,
        };
        states.extend(change.map(|change| State {
            change,
            at: Some(landed.at),
            commit: Some(landed.commit.clone()),
            fingerprint: now.map(|piece| piece.fingerprint.clone()),
            sessions: 0,
        }));
        before = now;
    }
    (kind, states)
}

fn count(mut changed: Changed, met: &[&Harness]) -> Changed {
    for harness in met {
        let Some(pieces) = &harness.pieces else {
            continue;
        };
        let known = match pieces.get(&changed.piece) {
            None if harness.may_have_had_untracked(&changed.piece) => {
                changed.sessions_unknown += 1;
                continue;
            }
            None => {
                changed.sessions_without_it += 1;
                None
            }
            Some(None) => {
                changed.sessions_unknown += 1;
                continue;
            }
            Some(Some(known)) => Some(known),
        };
        let mut is_listed = false;
        for state in &mut changed.states {
            if state.fingerprint.as_ref() == known {
                state.sessions += 1;
                is_listed = true;
            }
        }
        if !is_listed && known.is_some() {
            changed.sessions_under_another_state += 1;
        }
    }
    changed
}

impl History {
    pub(crate) fn of(
        checkout: &Checkout,
        (tip, shown_as): (&str, String),
        since: Timestamp,
        met: &[&Harness],
    ) -> anyhow::Result<History> {
        let line = checkout.line(tip, since)?;
        let names = |pieces: &Pieces| pieces.keys().cloned().collect::<Vec<_>>();
        let every: BTreeSet<String> = names(&line.starts_with)
            .into_iter()
            .chain(line.states.iter().flat_map(|(_, pieces)| names(pieces)))
            .collect();
        let mut with_no_known_harness = BTreeMap::new();
        for why in met.iter().filter_map(|harness| harness.unknown) {
            *with_no_known_harness.entry(why).or_default() += 1;
        }
        let mut history = History {
            since,
            of: shown_as,
            history_is_cut_short: line.cut_short,
            sessions: met.len(),
            sessions_with_no_known_harness: with_no_known_harness,
            sessions_derived_another_way: 0,
            changed: Vec::new(),
            unchanged: Vec::new(),
        };
        for piece in every {
            let (kind, states) = states_of(&piece, &line);
            match kind {
                Some(kind) if states.iter().any(|state| state.at.is_some()) => {
                    let changed = Changed {
                        piece,
                        kind,
                        states,
                        sessions_without_it: 0,
                        sessions_under_another_state: 0,
                        sessions_unknown: 0,
                    };
                    history.changed.push(count(changed, met));
                }
                _ => history.unchanged.push(piece),
            }
        }
        Ok(history)
    }
}
