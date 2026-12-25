use jiff::Timestamp;
use machines::Machine;
use machines::parked_issue::{Event, State};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use store::Change;

use crate::acting::{Stood, log_owner_action};
use crate::latest_moves::latest_moves;
use crate::priorities::{give_kept_priority, unit_under};
use crate::{Error, OwnerAction, TRACKER_ACTOR, Tracker, Unit, UnitId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParkedIssue {
    pub key: String,
    pub by: String,
    pub at: Timestamp,
    pub until: Option<Timestamp>,
    pub why: String,
}

impl ParkedIssue {
    fn time_is_up(&self, now: Timestamp) -> bool {
        self.until.is_some_and(|until| until <= now)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnitOrParkedIssue {
    Unit(Box<Unit>),
    Issue(ParkedIssue),
}

#[derive(Serialize, Deserialize)]
struct Detail {
    key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    until: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unit: Option<i64>,
}

struct Known {
    subject: i64,
    state: State,
    issue: ParkedIssue,
}

impl Known {
    fn moves(
        &self,
        change: &mut Change<'_>,
        event: Event,
        (actor, note): (&str, &str),
        unit: Option<UnitId>,
        now: Timestamp,
    ) -> Result<(), Error> {
        change.transition(
            self.subject,
            self.state,
            event,
            actor,
            note,
            serde_json::to_value(Detail {
                key: self.issue.key.clone(),
                until: self.issue.until,
                unit: unit.map(|id| id.0),
            })?,
            now,
        )?;
        Ok(())
    }
}

fn known(conn: &Connection) -> Result<Vec<Known>, Error> {
    latest_moves(conn, State::NAME)?
        .into_iter()
        .map(|moved| {
            let Detail { key, until, .. } = serde_json::from_str(&moved.detail)
                .map_err(|_| moved.unread("detail", &moved.detail))?;
            Ok(Known {
                subject: moved.subject,
                state: moved.state()?,
                issue: ParkedIssue {
                    key,
                    by: moved.actor.clone(),
                    at: moved.at()?,
                    until,
                    why: moved.note.clone(),
                },
            })
        })
        .collect()
}

pub fn parked_issues(conn: &Connection, now: Timestamp) -> Result<Vec<ParkedIssue>, Error> {
    Ok(known(conn)?
        .into_iter()
        .filter(|known| known.state == State::Parked && !known.issue.time_is_up(now))
        .map(|known| known.issue)
        .collect())
}

pub(crate) fn is_parked(conn: &Connection, key: &str, now: Timestamp) -> Result<bool, Error> {
    Ok(parked_issues(conn, now)?
        .iter()
        .any(|issue| issue.key == key))
}

pub(crate) fn give_what_its_issue_kept(
    change: &mut Change<'_>,
    key: &str,
    id: UnitId,
    now: Timestamp,
) -> Result<Option<i64>, Error> {
    if let Some(parked) = known(change.sql())?
        .into_iter()
        .find(|known| known.state == State::Parked && known.issue.key == key)
    {
        parked.moves(change, Event::GetsAUnit, (TRACKER_ACTOR, ""), Some(id), now)?;
    }
    give_kept_priority(change, key, id, now)
}

fn stands(conn: &Connection, key: &str, now: Timestamp) -> Result<Known, Error> {
    let mut standing: Vec<Known> = known(conn)?
        .into_iter()
        .filter(|known| known.state == State::Parked && !known.issue.time_is_up(now))
        .collect();
    match standing.iter().position(|known| known.issue.key == key) {
        Some(at) => Ok(standing.swap_remove(at)),
        None => Err(Error::IssueNotParked {
            key: key.to_owned(),
            parked: if standing.is_empty() {
                String::from("none")
            } else {
                standing
                    .iter()
                    .map(|known| known.issue.key.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            },
        }),
    }
}

impl Tracker<'_> {
    pub fn parked_issues(&self, now: Timestamp) -> Result<Vec<ParkedIssue>, Error> {
        parked_issues(self.store.sql()?, now)
    }

    pub fn check_unpark_issue(&self, key: &str, now: Timestamp) -> Result<(), Error> {
        stands(self.store.sql()?, key, now).map(drop)
    }

    pub fn park_issue(
        &mut self,
        key: &str,
        until: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<UnitOrParkedIssue, Error> {
        let acting = self.acting.clone();
        let mut change = self.begin()?;
        if let Some(id) = unit_under(change.sql(), key)? {
            if until.is_some() {
                return Err(Error::UnitParkedForALength(id));
            }
            drop(change);
            let unit = self.park(id, acting.reason(), now)?;
            return Ok(UnitOrParkedIssue::Unit(Box::new(unit)));
        }
        let all = known(change.sql())?;
        let before = all.iter().find(|known| known.issue.key == key);
        let parked = Known {
            subject: before.map_or_else(
                || all.iter().map(|known| known.subject).max().unwrap_or(0) + 1,
                |known| known.subject,
            ),
            state: before.map_or(State::INITIAL, |known| known.state),
            issue: ParkedIssue {
                key: key.to_owned(),
                by: acting.name().to_owned(),
                at: now,
                until,
                why: acting.reason().to_owned(),
            },
        };
        let said = (acting.name(), acting.reason());
        parked.moves(&mut change, Event::Park, said, None, now)?;
        change.commit()?;
        log_owner_action(
            acting.name(),
            OwnerAction::Park,
            acting.reason(),
            &[],
            &Stood::ParkedIssue(&parked.issue),
        );
        Ok(UnitOrParkedIssue::Issue(parked.issue))
    }

    pub fn unpark_issue(&mut self, key: &str, now: Timestamp) -> Result<UnitOrParkedIssue, Error> {
        let acting = self.acting.clone();
        let mut change = self.begin()?;
        if let Some(id) = unit_under(change.sql(), key)? {
            drop(change);
            let unit = self.unpark(id, acting.reason(), now)?;
            return Ok(UnitOrParkedIssue::Unit(Box::new(unit)));
        }
        let parked = stands(change.sql(), key, now)?;
        let said = (acting.name(), acting.reason());
        parked.moves(&mut change, Event::Unpark, said, None, now)?;
        change.commit()?;
        log_owner_action(
            acting.name(),
            OwnerAction::Unpark,
            acting.reason(),
            &[],
            &Stood::ParkedIssue(&parked.issue),
        );
        Ok(UnitOrParkedIssue::Issue(parked.issue))
    }

    pub fn end_parks_whose_time_is_up(&mut self, now: Timestamp) -> Result<Vec<String>, Error> {
        let is_over = |known: &Known| known.state == State::Parked && known.issue.time_is_up(now);
        if !known(self.store.sql()?)?.iter().any(is_over) {
            return Ok(Vec::new());
        }
        let mut change = self.begin()?;
        let mut ended = Vec::new();
        for over in known(change.sql())?.into_iter().filter(is_over) {
            over.moves(&mut change, Event::TimeIsUp, (TRACKER_ACTOR, ""), None, now)?;
            ended.push(over.issue.key);
        }
        change.commit()?;
        Ok(ended)
    }
}
