use anyhow::{Context, bail};
use jiff::Timestamp;
use serde::Serialize;

use super::checkout::Checkout;
use super::history::{Change, State, names_in, states_of};
use super::parts::Kind;
use super::pieces::Fingerprint;
use super::{Harness, Unknown};
use crate::facts::Facts;

const MOST_NAMED: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Before,
    After,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OnNeitherSide {
    NoKnownHarness(Unknown),
    PieceNotKnown,
    UnderAnotherState,
    AfterItWasRemoved,
}

#[derive(Debug, Clone)]
pub struct Around {
    pub piece: String,
    pub kind: Kind,
    pub change: Change,
    pub at: Timestamp,
    pub commit: String,
    pub branch: String,
    pub since: Timestamp,
    pub history_is_cut_short: bool,
    pub sessions: Vec<(Facts, Result<Side, OnNeitherSide>)>,
    pub sessions_derived_another_way: usize,
}

pub(super) enum Met<'a> {
    Nothing(Unknown),
    MayHaveIt,
    Without,
    Under(&'a Fingerprint),
}

struct Turn<'a> {
    states: &'a [State],
    at: usize,
    any_state_is_after: bool,
}

impl std::fmt::Display for OnNeitherSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OnNeitherSide::NoKnownHarness(why) => write!(f, "its harness is unknown: {why}"),
            OnNeitherSide::PieceNotKnown => f.write_str(
                "this piece had uncommitted changes when it started, or may have been in an untracked folder",
            ),
            OnNeitherSide::UnderAnotherState => {
                f.write_str("it ran under another state of this piece than the two compared")
            }
            OnNeitherSide::AfterItWasRemoved => {
                f.write_str("it ran without this piece after that was removed")
            }
        }
    }
}

impl Harness {
    pub(super) fn met(&self, piece: &str) -> Met<'_> {
        let Some(pieces) = &self.pieces else {
            return Met::Nothing(self.unknown.unwrap_or(Unknown::StartNotRecorded));
        };
        match pieces.get(piece) {
            None if self.may_have_had_untracked(piece) => Met::MayHaveIt,
            None => Met::Without,
            Some(None) => Met::MayHaveIt,
            Some(Some(known)) => Met::Under(known),
        }
    }
}

impl<'a> Turn<'a> {
    fn of(states: &'a [State]) -> Option<Turn<'a>> {
        let was_added_here = states.first()?.change == Change::Added;
        let at = if was_added_here { 0 } else { states.len() - 1 };
        states[at].at.is_some().then_some(Turn {
            states,
            at,
            any_state_is_after: was_added_here,
        })
    }

    fn began_in(&self, state: usize, began: Option<Timestamp>) -> bool {
        let stands = &self.states[state];
        let stood_elsewhere_too = self
            .states
            .iter()
            .enumerate()
            .any(|(at, other)| at != state && other.fingerprint == stands.fingerprint);
        if !stood_elsewhere_too {
            return true;
        }
        let next = self.states.get(state + 1).and_then(|next| next.at);
        began.is_some_and(|began| {
            stands.at.is_none_or(|from| began >= from) && next.is_none_or(|next| began < next)
        })
    }

    fn side_of(&self, met: &Met<'_>, began: Option<Timestamp>) -> Result<Side, OnNeitherSide> {
        let known = match met {
            Met::Nothing(why) => return Err(OnNeitherSide::NoKnownHarness(*why)),
            Met::MayHaveIt => return Err(OnNeitherSide::PieceNotKnown),
            Met::Without => None,
            Met::Under(known) => Some(*known),
        };
        if self.any_state_is_after {
            let removed = self
                .states
                .iter()
                .find(|state| state.change == Change::Removed)
                .and_then(|state| state.at);
            return match (known, removed) {
                (Some(_), _) => Ok(Side::After),
                (None, Some(removed)) if began.is_none_or(|began| began >= removed) => {
                    Err(OnNeitherSide::AfterItWasRemoved)
                }
                (None, _) => Ok(Side::Before),
            };
        }
        for (state, side) in [(self.at, Side::After), (self.at - 1, Side::Before)] {
            if self.states[state].fingerprint.as_ref() == known && self.began_in(state, began) {
                return Ok(side);
            }
        }
        Err(OnNeitherSide::UnderAnotherState)
    }
}

impl Around {
    pub(crate) fn of(
        checkout: &Checkout,
        (tip, branch): (&str, String),
        since: Timestamp,
        piece: &str,
        sessions: Vec<Facts>,
    ) -> anyhow::Result<Around> {
        let line = checkout.line(tip, since)?;
        let (kind, states) = states_of(piece, &line);
        let Some(kind) = kind else {
            let mut names = names_in(&line).into_iter();
            let some: Vec<String> = names.by_ref().take(MOST_NAMED).collect();
            let more = match names.count() {
                0 => String::new(),
                left => format!(" and {left} more, which facts harness lists"),
            };
            bail!(
                "no piece of the harness is named {piece} on {branch} since {since:.0}: give one of {}{more}",
                some.join(", ")
            );
        };
        let turn = Turn::of(&states).with_context(|| {
            format!(
                "{piece} did not change on {branch} since {since:.0}, so no session ran before it: --since AGO looks further back"
            )
        })?;
        let changed = &states[turn.at];
        let (at, commit) = changed
            .at
            .zip(changed.commit.clone())
            .context("a change that landed has a commit and a date")?;
        let sessions = sessions
            .into_iter()
            .map(|facts| {
                let met = facts
                    .harness
                    .as_ref()
                    .map_or(Met::Nothing(Unknown::StartNotRecorded), |harness| {
                        harness.met(piece)
                    });
                let side = turn.side_of(&met, facts.first_event);
                (facts, side)
            })
            .collect();
        Ok(Around {
            piece: piece.to_owned(),
            kind,
            change: changed.change,
            at,
            commit,
            branch,
            since,
            history_is_cut_short: line.cut_short,
            sessions,
            sessions_derived_another_way: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{Met, OnNeitherSide, Side, Turn};
    use crate::harness::pieces::Fingerprint;
    use crate::harness::{Change, State};

    fn day(day: i8) -> Timestamp {
        format!("2026-01-{day:02}T00:00:00Z").parse().unwrap()
    }

    fn worded(words: &str) -> Fingerprint {
        Fingerprint::over([words])
    }

    fn states(written: &[(Change, i8, Option<&str>)]) -> Vec<State> {
        written
            .iter()
            .map(|(change, on, words)| State {
                change: *change,
                at: (*change != Change::StoodBefore).then(|| day(*on)),
                commit: None,
                fingerprint: words.map(worded),
                sessions: 0,
            })
            .collect()
    }

    fn side(states: &[State], words: Option<&str>, began: i8) -> Result<Side, OnNeitherSide> {
        let known = words.map(worded);
        let met = known.as_ref().map_or(Met::Without, Met::Under);
        Turn::of(states).unwrap().side_of(&met, Some(day(began)))
    }

    #[test]
    fn a_piece_added_in_the_period_is_compared_in_all_its_states_with_none() {
        let states = states(&[
            (Change::Added, 5, Some("a")),
            (Change::Changed, 7, Some("b")),
            (Change::Removed, 9, None),
        ]);
        for (words, began, expected) in [
            (None, 1, Ok(Side::Before)),
            (None, 6, Ok(Side::Before)),
            (Some("a"), 6, Ok(Side::After)),
            (Some("b"), 8, Ok(Side::After)),
            (Some("on-a-branch"), 3, Ok(Side::After)),
            (None, 10, Err(OnNeitherSide::AfterItWasRemoved)),
        ] {
            assert_eq!(side(&states, words, began), expected, "{words:?} {began}");
        }
    }

    #[test]
    fn a_piece_that_stood_before_the_period_is_compared_across_its_last_change() {
        let states = states(&[
            (Change::StoodBefore, 0, Some("a")),
            (Change::Changed, 5, Some("b")),
            (Change::Changed, 7, Some("c")),
        ]);
        for (words, expected) in [
            (Some("a"), Err(OnNeitherSide::UnderAnotherState)),
            (Some("b"), Ok(Side::Before)),
            (Some("c"), Ok(Side::After)),
            (None, Err(OnNeitherSide::UnderAnotherState)),
        ] {
            assert_eq!(side(&states, words, 8), expected, "{words:?}");
        }
    }

    #[test]
    fn a_state_that_came_back_counts_only_from_when_it_did() {
        let states = states(&[
            (Change::StoodBefore, 0, Some("a")),
            (Change::Changed, 5, Some("b")),
            (Change::Changed, 7, Some("a")),
        ]);
        assert_eq!(
            side(&states, Some("a"), 2),
            Err(OnNeitherSide::UnderAnotherState)
        );
        assert_eq!(side(&states, Some("b"), 6), Ok(Side::Before));
        assert_eq!(side(&states, Some("a"), 8), Ok(Side::After));
    }

    #[test]
    fn a_piece_that_only_stood_has_no_change_to_compare_across() {
        assert!(Turn::of(&states(&[(Change::StoodBefore, 0, Some("a"))])).is_none());
    }
}
