use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::SignedDuration;
use jiff::civil::Date;
use machines::improvement::{Event, State};
use machines::{Machine, step};
use mining::{Cost, InSessions};
use serde::{Deserialize, Serialize};

use crate::cost_before::CostBefore;
use crate::look::Looked;

pub const FILE: &str = "improvements.toml";
const HEADING: &str = "# What people here answered to the suggestions of the improve command, oldest first,\n# and how the pieces they accepted did.\n# Commit this file, so that a no holds for everyone. It names a pattern only by its kind and a hash.\n\n";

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub cost: Cost,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafted: Option<InSessions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looked: Option<Looked>,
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
#[error("{id} is {} already, {last}, and that stands: {way_on}", in_words(*.state))]
pub struct Refused {
    id: String,
    state: State,
    last: String,
    way_on: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed<'a> {
    pub piece: &'a str,
    pub commit: Option<&'a str>,
}

pub struct Accepted<'a> {
    pub id: &'a str,
    pub state: State,
    given: &'a [Answer],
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

pub fn in_words(state: State) -> String {
    state.to_string().replace('_', " ")
}

fn way_on(state: State, answer: Event) -> &'static str {
    match (state, answer) {
        (State::Open, _) => "accept it first",
        (State::Declined, _) => {
            "it comes back by itself once its cost has doubled, or accept it now"
        }
        (State::Accepted, Event::Keep) => "it has no verdict yet, which improve list gives",
        (State::Accepted, _) => {
            "decline it if the fix is not wanted after all, and accept it again later for a new draft"
        }
        (State::TakenOut, _) => "accept it again for a new draft",
        (_, Event::Keep) => {
            "only a piece with no clear effect, or that made things worse, is asked about"
        }
        _ => "say with improve take-out that it goes",
    }
}

impl Answer {
    pub fn of(answer: Event, on: Date, cost: Cost) -> Answer {
        Answer {
            answer,
            on,
            why: None,
            until: None,
            piece: None,
            commit: None,
            cost,
            drafted: None,
            looked: None,
        }
    }

    pub fn in_words(&self) -> String {
        let why = self.why.iter().map(|why| format!(", because: {why}"));
        let until = self.until.iter().map(|until| format!(", until {until}"));
        std::iter::once(format!("on {}", self.on))
            .chain(until)
            .chain(why)
            .collect()
    }
}

impl<'a> Accepted<'a> {
    fn since_it_was_accepted(&self) -> &'a [Answer] {
        let at = self
            .given
            .iter()
            .rposition(|answer| answer.answer == Event::Accept);
        &self.given[at.unwrap_or_default()..]
    }

    pub fn on(&self) -> Option<Date> {
        self.since_it_was_accepted().first().map(|answer| answer.on)
    }

    pub fn drafted(&self) -> Option<InSessions> {
        self.since_it_was_accepted().first()?.drafted
    }

    pub fn placed(&self) -> Option<Placed<'a>> {
        self.since_it_was_accepted()
            .iter()
            .rev()
            .find_map(|answer| {
                Some(Placed {
                    piece: answer.piece.as_deref()?,
                    commit: answer.commit.as_deref(),
                })
            })
    }

    pub fn looked(&self) -> Option<(Event, &'a Looked)> {
        self.since_it_was_accepted()
            .iter()
            .rev()
            .take_while(|answer| answer.answer != Event::Place)
            .find_map(|answer| Some((answer.answer, answer.looked.as_ref()?)))
    }

    pub fn last(&self) -> Option<&'a Answer> {
        self.given.last()
    }
}

impl Answers {
    pub fn accepted(&self) -> anyhow::Result<Vec<Accepted<'_>>> {
        let mut accepted = Vec::new();
        for (id, given) in &self.by_pattern {
            let state = state_after(given)?;
            if !matches!(state, State::Open | State::Declined | State::Later) {
                accepted.push(Accepted { id, state, given });
            }
        }
        Ok(accepted)
    }

    pub fn accepted_as(&self, id: &str) -> anyhow::Result<Accepted<'_>> {
        self.accepted()?
            .into_iter()
            .find(|accepted| accepted.id == id)
            .with_context(|| {
                format!("no improvement named {id} was accepted here: improve list shows those that were")
            })
    }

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

    pub fn about_the_accepted(&self, id: &str, answer: Event, on: Date) -> anyhow::Result<Answer> {
        self.accepted_as(id)?;
        let cost = self.last_cost(id).unwrap_or_default();
        Ok(Answer::of(answer, on, cost))
    }

    pub fn keep_verdict(
        &mut self,
        id: &str,
        (verdict, looked): (Event, Looked),
        on: Date,
        root: &Path,
    ) -> anyhow::Result<()> {
        let answer = Answer {
            looked: Some(looked),
            ..self.about_the_accepted(id, verdict, on)?
        };
        self.take(id, answer, root, &CostBefore::never_read())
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
                way_on: way_on(standing.state, answer.answer),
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
            given.push(Answer::of(event, answer.on, answer.cost));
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
