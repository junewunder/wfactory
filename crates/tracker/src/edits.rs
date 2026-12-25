use jiff::Timestamp;
use machines::unit::{Event, State};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;
use store::Unlogged;

use crate::acting::{Stood, UnitStood, log_owner_action};
use crate::{ATTEMPT, Error, OwnerAction, Tracker, Unit, UnitId, load};

pub(crate) const WAS: &str = Unlogged::EarlierText.field();

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NewText<'a> {
    pub title: Option<&'a str>,
    pub body: Option<&'a str>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierText {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Edited {
    Changed { unit: Box<Unit>, was: EarlierText },
    AlreadySo(Box<Unit>),
}

fn replaced(new: Option<&str>, old: &str) -> Option<String> {
    new.filter(|new| *new != old).map(|_| old.to_owned())
}

pub(crate) fn instead_of_an_edit(id: UnitId, state: State) -> String {
    let set_aside = |by: &str| {
        format!("`tracker {by} {id}`, edit it once it is parked, and then `tracker unpark {id}`")
    };
    match state {
        State::Claimed => format!(
            "a lane works on it from the text it was claimed with. `tracker tell {id} TEXT` says it to the running session now. Or stop the attempt with {}",
            set_aside("park")
        ),
        State::Waiting => format!(
            "its attempt goes on from the text it was claimed with. `tracker note {id} TEXT` keeps a note for its next attempt. Or end this one with {}",
            set_aside("park")
        ),
        State::ReadyToLand => format!(
            "its work is done and waits to land. To have it done anew, use {}",
            set_aside("park")
        ),
        State::Landing => format!(
            "its work is being landed. To have it done anew, use {}",
            set_aside("recall")
        ),
        State::Parking | State::Recalling => {
            format!("edit it once it is parked, and then `tracker unpark {id}`")
        }
        State::Requeueing => {
            String::from("edit it once its lane has stopped the attempt and it is queued")
        }
        State::Dropping | State::Done | State::Dropped => format!(
            "it is not worked again. `tracker add --like {id}` adds a unit like it, and takes another title and --body"
        ),
        State::Queued | State::Stuck | State::Parked => String::from("edit it as it stands"),
    }
}

impl Tracker<'_> {
    pub fn edit(
        &mut self,
        id: UnitId,
        new: &NewText<'_>,
        note: &str,
        now: Timestamp,
    ) -> Result<Edited, Error> {
        if new.title.is_some_and(str::is_empty) {
            return Err(Error::EmptyTitle);
        }
        let acting = self.acting.clone();
        let mut change = self.begin()?;
        let before = load(change.sql(), id)?;
        if machines::step(before.state, Event::Edit).is_err() {
            return Err(Error::TextInUse {
                id,
                state: before.state,
            });
        }
        let was = EarlierText {
            title: replaced(new.title, &before.title),
            body: replaced(new.body, &before.body),
        };
        if was == EarlierText::default() {
            return Ok(Edited::AlreadySo(Box::new(before)));
        }
        let stood = UnitStood::read(change.sql(), id)?;
        change.transition(
            id.0,
            before.state,
            Event::Edit,
            acting.name(),
            note,
            json!({ ATTEMPT: before.attempt, WAS: was }),
            now,
        )?;
        change.keep_out_of_the_log(Unlogged::EarlierText);
        change.sql().execute(
            "UPDATE unit SET title = coalesce(?1, title), body = coalesce(?2, body) WHERE id = ?3",
            params![new.title, new.body, id.0],
        )?;
        let unit = Box::new(load(change.sql(), id)?);
        change.commit()?;
        log_owner_action(
            acting.name(),
            OwnerAction::Edit,
            note,
            &[],
            &Stood::Unit(&stood),
        );
        Ok(Edited::Changed { unit, was })
    }
}
