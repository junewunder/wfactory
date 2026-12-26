use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::SignedDuration;
use jiff::civil::Date;
use machines::improvement::{Event, State};
use machines::{Machine, step};
use mining::Cost;
use serde::{Deserialize, Serialize};

use crate::cost_before::CostBefore;

pub const FILE: &str = "improvements.toml";
const HEADING: &str = "# What people here answered to the suggestions of the improve command, oldest first.\n# Commit this file, so that a no holds for everyone. It names a pattern only by its kind and a hash.\n\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    #[serde(with = "as_text")]
    pub answer: Event,
    pub on: Date,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Date>,
    pub cost: Cost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declined {
    pub answer: Answer,
    pub lost_then: SignedDuration,
    pub doubled_since: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing<'a> {
    pub state: State,
    pub last: Option<&'a Answer>,
    pub declined: Option<Declined>,
    pub came_back_by: Option<Event>,
}

#[derive(Debug, thiserror::Error)]
#[error("{id} is {state} already, {last}, and that stands: {way_on}")]
pub struct Refused {
    id: String,
    state: State,
    last: String,
    way_on: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answers {
    by_pattern: BTreeMap<String, Vec<Answer>>,
}

mod as_text {
    use std::fmt::Display;
    use std::str::FromStr;

    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<T: Display, S: Serializer>(it: &T, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(it)
    }

    pub fn deserialize<'de, T: FromStr, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
        let text = String::deserialize(from)?;
        text.parse()
            .map_err(|_| D::Error::custom(format!("{text:?} is no answer")))
    }
}

impl Answer {
    pub fn in_words(&self) -> String {
        let why = self.why.iter().map(|why| format!(", because: {why}"));
        let until = self.until.iter().map(|until| format!(", until {until}"));
        std::iter::once(format!("on {}", self.on))
            .chain(until)
            .chain(why)
            .collect()
    }
}

impl Answers {
    pub fn path(root: &Path) -> PathBuf {
        root.join(FILE)
    }

    pub fn read(root: &Path) -> anyhow::Result<Answers> {
        let path = Answers::path(root);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Answers::default()),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let by_pattern = toml::from_str(&text)
            .with_context(|| format!("{} cannot be read as answers: mend it", path.display()))?;
        let answers = Answers { by_pattern };
        for (id, given) in &answers.by_pattern {
            state_after(given).with_context(|| {
                format!(
                    "the answers to {id} in {} do not follow from each other. If a merge joined two people's answers, keep the later one",
                    path.display()
                )
            })?;
        }
        Ok(answers)
    }

    pub fn standing(
        &self,
        id: &str,
        cost: &Cost,
        today: Date,
        before: &CostBefore<'_>,
    ) -> anyhow::Result<Standing<'_>> {
        let given = self.by_pattern.get(id).map_or(&[][..], Vec::as_slice);
        let state = state_after(given)?;
        let last = given.last();
        let mut declined = given
            .iter()
            .rfind(|answer| answer.answer == Event::Decline)
            .map(|no| Declined {
                answer: no.clone(),
                lost_then: no.cost.lost(),
                doubled_since: false,
            });
        let comes_back = match (state, last) {
            (State::Declined, Some(no)) => {
                let twice = |lost: SignedDuration| cost.lost() >= lost.saturating_mul(2);
                let mut lost_then = no.cost.lost();
                if cost.calls > 0 && twice(lost_then) {
                    lost_then = lost_then.max(before.lost_here_by(id, no.on)?);
                }
                let doubled_since = cost.calls > 0 && twice(lost_then);
                declined = declined.map(|declined| Declined {
                    lost_then,
                    doubled_since,
                    ..declined
                });
                doubled_since.then_some(Event::CostDoubled)
            }
            (State::Later, Some(later)) => later
                .until
                .is_none_or(|until| today >= until)
                .then_some(Event::TimeIsUp),
            _ => None,
        };
        let state = comes_back.map_or(Ok(state), |event| step(state, event))?;
        Ok(Standing {
            state,
            last,
            declined,
            came_back_by: comes_back,
        })
    }

    pub fn last_cost(&self, id: &str) -> Option<Cost> {
        Some(self.by_pattern.get(id)?.last()?.cost)
    }

    pub fn may_take(
        &self,
        id: &str,
        answer: &Answer,
        before: &CostBefore<'_>,
    ) -> anyhow::Result<State> {
        let standing = self.standing(id, &answer.cost, answer.on, before)?;
        step(standing.state, answer.answer).map_err(|_| {
            Refused {
                id: id.to_owned(),
                state: standing.state,
                last: standing.last.map(Answer::in_words).unwrap_or_default(),
                way_on: match standing.state {
                    State::Accepted => {
                        "decline it if the fix is not wanted after all, and accept it again later for a new draft"
                    }
                    _ => "it comes back by itself once its cost has doubled, or accept it now",
                },
            }
            .into()
        })
    }

    pub fn take(
        &mut self,
        id: &str,
        answer: Answer,
        root: &Path,
        before: &CostBefore<'_>,
    ) -> anyhow::Result<()> {
        let to = self.may_take(id, &answer, before)?;
        let Standing {
            state,
            came_back_by,
            ..
        } = self.standing(id, &answer.cost, answer.on, before)?;
        let mut moves = Vec::new();
        let mut given = self.by_pattern.get(id).cloned().unwrap_or_default();
        if let Some(event) = came_back_by {
            moves.push((state_after(&given)?, event, state));
            given.push(Answer {
                answer: event,
                why: None,
                until: None,
                ..answer.clone()
            });
        }
        moves.push((state, answer.answer, to));
        given.push(answer);
        self.by_pattern.insert(id.to_owned(), given);
        self.write(root)?;
        for (from, event, to) in moves {
            tracing::info!(
                name: "transition",
                machine = State::NAME,
                id,
                from = %from,
                event = %event,
                to = %to,
                "transition"
            );
        }
        Ok(())
    }

    fn write(&self, root: &Path) -> anyhow::Result<()> {
        let path = Answers::path(root);
        let text = format!("{HEADING}{}", toml::to_string(&self.by_pattern)?);
        let write = || -> std::io::Result<()> {
            let mut file = tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o666))
                .tempfile_in(root)?;
            file.write_all(text.as_bytes())?;
            file.persist(&path)?;
            Ok(())
        };
        write().with_context(|| format!("cannot write {}", path.display()))
    }
}

fn state_after(given: &[Answer]) -> Result<State, machines::Illegal> {
    given
        .iter()
        .try_fold(State::INITIAL, |state, answer| step(state, answer.answer))
}
