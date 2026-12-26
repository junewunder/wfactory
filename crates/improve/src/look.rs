use std::collections::BTreeMap;

use anyhow::Context;
use facts::harness::{Around, Change, Holds, NoTurn, Side, Sought, Which};
use facts::{Facts, Keeping, Sessions};
use guides::Guide;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use machines::improvement::Event;
use mining::{AssignmentFiles, CountedIn, Effect, Effected, HadIt, names_of_the_draft};
use serde::{Deserialize, Serialize};
use wf::Hand;
use wf::guard::Guard;

use crate::answers::Accepted;
use crate::cost_before::LOOKS_BACK;

pub const ENOUGH: usize = 20;
pub const CANNOT_TELL_STANDS_AT: usize = 40;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upkeep {
    pub words_in_every_session: usize,
    pub words_each_time: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Looked {
    pub piece: String,
    pub commit: String,
    pub in_use_since: Date,
    pub is_new_there: bool,
    pub ran_with_it: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub because: Option<String>,
    pub counted_in: CountedIn,
    pub before: HadIt,
    pub after: HadIt,
    pub costs: Upkeep,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    TooEarly(String),
    Told(Event, Looked),
}

pub struct Looking {
    sessions: Sessions,
    guides: Vec<Guide>,
    files: AssignmentFiles,
}

pub fn is_a_guide(piece: &str) -> bool {
    matches!(guides::PART.holds, Holds::Where(is_one) if is_one(piece))
}

pub fn stands(effected: &Effected, ran_with_it: usize) -> bool {
    match effected {
        Effected::Better | Effected::Worse | Effected::StoppedBefore => ran_with_it >= ENOUGH,
        Effected::NoClearDifference | Effected::CannotTell(_) => {
            ran_with_it >= CANNOT_TELL_STANDS_AT
        }
    }
}

fn verdict(effected: Effected) -> (Event, Option<String>) {
    match effected {
        Effected::Better => (Event::FoundWorked, None),
        Effected::Worse => (Event::FoundWorse, None),
        Effected::StoppedBefore => (
            Event::FoundNoClearEffect,
            Some(String::from("it had stopped before the piece was there")),
        ),
        Effected::NoClearDifference => (Event::FoundNoClearEffect, None),
        Effected::CannotTell(why) => (
            Event::FoundNoClearEffect,
            Some(format!("whether it helped cannot be told: {why}")),
        ),
    }
}

impl Looking {
    pub fn of<K: Keeping>(hand: &Hand<'_>, files: AssignmentFiles) -> anyhow::Result<Looking> {
        Ok(Looking {
            sessions: Sessions::find(hand, &[])?.with_harness::<K>(hand)?,
            guides: guides::in_checkout(hand.root()?)?.guides,
            files,
        })
    }

    pub fn is_there(&self, piece: &str, hand: &Hand<'_>) -> anyhow::Result<()> {
        let sought = Sought {
            piece: Which::At(piece),
            since: hand.now(),
            changed_from: None,
        };
        match self.sessions.around(hand, sought) {
            Err(error)
                if !matches!(
                    error.downcast_ref::<NoTurn>(),
                    Some(NoTurn::DidNotChange { .. })
                ) =>
            {
                Err(error)
            }
            _ => Ok(()),
        }
    }

    pub fn at(
        &self,
        accepted: &Accepted<'_>,
        placed: Option<&str>,
        hand: &Hand<'_>,
    ) -> anyhow::Result<Look> {
        let id = accepted.id;
        let names = names_of_the_draft(id);
        let on = accepted
            .on()
            .with_context(|| format!("nothing says when {id} was accepted"))?;
        let accepted_at = TimeZone::UTC.to_timestamp(on.at(0, 0, 0, 0))?;
        let sought = Sought {
            piece: placed.map_or(Which::CalledOneOf(&names), Which::At),
            since: accepted_at.checked_sub(LOOKS_BACK)?,
            changed_from: Some(accepted_at),
        };
        let around = match self.sessions.around(hand, sought) {
            Ok(around) => around,
            Err(error) => {
                return match error.downcast_ref::<NoTurn>() {
                    Some(why) => Ok(Look::TooEarly(not_there(why, id))),
                    None => Err(error),
                };
            }
        };
        let with_it: Vec<&Facts> = around
            .sessions
            .iter()
            .filter(|(_, side)| *side == Ok(Side::After))
            .map(|(facts, _)| facts)
            .collect();
        let ran = with_it.len();
        if ran < ENOUGH {
            return Ok(Look::TooEarly(format!(
                "{ran} of {ENOUGH} sessions ran with {} so far",
                around.piece
            )));
        }
        let Effect {
            effected,
            counted_in,
            before,
            after,
        } = mining::effect(hand, &self.sessions, &around, id, self.files.clone())?;
        if !stands(&effected, ran) {
            let so_far = match effected {
                Effected::CannotTell(why) => format!("it cannot be told yet, since {why}"),
                _ => String::from("no clear effect yet"),
            };
            return Ok(Look::TooEarly(format!(
                "after {ran} sessions with {}, {so_far}. After {CANNOT_TELL_STANDS_AT} that stands",
                around.piece
            )));
        }
        let costs = self.costs(accepted, &names, &around, &with_it, hand.guards());
        let (event, because) = verdict(effected);
        Ok(Look::Told(
            event,
            Looked {
                in_use_since: TimeZone::UTC.to_datetime(around.at).date(),
                is_new_there: around.change == Change::Added,
                piece: around.piece,
                commit: around.commit,
                ran_with_it: ran,
                because,
                counted_in,
                before,
                after,
                costs,
            },
        ))
    }

    fn costs(
        &self,
        accepted: &Accepted<'_>,
        drafted_names: &[String],
        around: &Around,
        with_it: &[&Facts],
        guards: &[Guard],
    ) -> Upkeep {
        let stem = std::path::Path::new(&around.piece)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        let is_its = |name: &str| {
            drafted_names.iter().any(|drafted| drafted == name)
                || (around.change == Change::Added
                    && name.replace('_', "-") == stem.replace('_', "-"))
        };
        let words = |text: &str| text.split_whitespace().count();
        let times = |of: fn(&Facts) -> Option<&BTreeMap<String, u64>>, name: &str| {
            let known: Vec<&BTreeMap<String, u64>> =
                with_it.iter().filter_map(|facts| of(facts)).collect();
            let counted = known.iter().filter_map(|counted| counted.get(name));
            (!known.is_empty()).then(|| counted.sum())
        };
        if let Some(guide) = self.guides.iter().find(|guide| is_its(&guide.name)) {
            return Upkeep {
                words_in_every_session: 0,
                words_each_time: words(&guide.body),
                times: times(|facts| facts.guides.as_ref(), &guide.name),
            };
        }
        if let Some(guard) = guards.iter().find(|guard| is_its(&guard.name)) {
            return Upkeep {
                words_in_every_session: 0,
                words_each_time: words(&guard.advice.reason) + words(&guard.advice.instead),
                times: times(|facts| facts.guards.as_ref(), &guard.name),
            };
        }
        accepted
            .drafted()
            .map_or_else(Upkeep::default, |drafted| Upkeep {
                words_in_every_session: drafted.words_in_every_session,
                words_each_time: drafted.words_where_it_applies,
                times: None,
            })
    }
}

fn not_there(why: &NoTurn, id: &str) -> String {
    match why {
        NoTurn::NoSuchPiece { named, branch, .. } => format!(
            "no piece of the harness is named {named} on {branch}. If it landed elsewhere, name that file: improve look {id} --piece PATH"
        ),
        NoTurn::DidNotChange { piece, branch, .. } => {
            format!("{piece} did not change on {branch} since it was accepted")
        }
    }
}

#[cfg(test)]
mod tests {
    use mining::Effected;

    use super::{CANNOT_TELL_STANDS_AT, ENOUGH, stands};

    #[test]
    fn a_clear_answer_stands_early_and_an_unclear_one_only_after_the_stated_number() {
        let unclear = Effected::CannotTell(String::from("the model changed too"));
        for (effected, first_at) in [
            (Effected::Better, ENOUGH),
            (Effected::Worse, ENOUGH),
            (Effected::StoppedBefore, ENOUGH),
            (Effected::NoClearDifference, CANNOT_TELL_STANDS_AT),
            (unclear, CANNOT_TELL_STANDS_AT),
        ] {
            assert!(!stands(&effected, first_at - 1), "{effected:?}");
            assert!(stands(&effected, first_at), "{effected:?}");
        }
    }
}
