use std::fmt::Display;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::named_params;

use crate::brought::{log_brought, record_brought};
use crate::needs::CLAIMABLE_BY_NAME;
use crate::waits::wait_of;
use crate::{
    Claim, Error, Hold, Keeps, OWNER_ACTOR, On, Tracker, UnitId, apply, lease_until, load,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotTaken {
    ClosingDraft {
        url: String,
    },
    HeldBy {
        holder: String,
        until: Option<Timestamp>,
    },
    Needs {
        unmet: Vec<String>,
    },
    WaitNotOver {
        since: Timestamp,
        on: Vec<String>,
        only_an_answer_ends_it: bool,
    },
    PastTheWork {
        state: State,
    },
    LeftRunning {
        job: jobs::JobId,
        attempt: u32,
    },
    GoesOnInItsTree {
        attempt: u32,
    },
}

impl Display for NotTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotTaken::ClosingDraft { url } => write!(
                f,
                "wf is still closing its previous draft at {url}. Take the unit once a lane or lander closes it."
            ),
            NotTaken::HeldBy { holder, until } => match until {
                Some(until) => write!(
                    f,
                    "it is claimed by {holder}, whose lease runs until {until}"
                ),
                None => write!(f, "it is claimed by {holder}"),
            },
            NotTaken::Needs { unmet } => write!(
                f,
                "it needs what is not met yet: {}; take it once that is met",
                unmet.join("; ")
            ),
            NotTaken::WaitNotOver { since, on, .. } => write!(
                f,
                "its program waits since {since}, and the wait is not over: {}; once it is, take it, unless a lane resumed it first",
                on.join("; ")
            ),
            NotTaken::LeftRunning { job, attempt } => write!(
                f,
                "job {job}, which its attempt {attempt} left running, may still write in that attempt's work tree; take it once the job ends, at its limit at the latest, or stop it with job stop {job}"
            ),
            NotTaken::GoesOnInItsTree { attempt } => write!(
                f,
                "its attempt {attempt} waits and goes on in the work tree it has, so no commits can be brought into it: take it without bring_commits, then merge them there"
            ),
            NotTaken::PastTheWork { state } => match state {
                State::ReadyToLand | State::Landing | State::Recalling => {
                    write!(f, "it is {state}: its work is done and the lander has it")
                }
                State::Parking | State::Dropping | State::Requeueing => {
                    write!(
                        f,
                        "it is {state}: its attempt was called off and is being stopped"
                    )
                }
                State::Done => write!(f, "it is done"),
                _ => write!(f, "it is {state}"),
            },
        }
    }
}

impl Tracker<'_> {
    pub fn take_unit(
        &mut self,
        id: UnitId,
        holder: &str,
        ttl: SignedDuration,
        now: Timestamp,
    ) -> Result<Result<Claim, NotTaken>, Error> {
        let until = lease_until(now, ttl)?;
        let hold = || {
            Keeps::Lease(Hold {
                holder: holder.to_owned(),
                until,
            })
        };
        let brings = self.brings.clone();
        let mut change = self.begin()?;
        let unit = load(change.sql(), id)?;
        let mut events = Vec::new();
        match unit.state {
            State::Queued => {}
            State::Stuck => events.push(Event::Requeue),
            State::Parked => events.push(Event::Unpark),
            State::Waiting if brings.is_some() => {
                return Ok(Err(NotTaken::GoesOnInItsTree {
                    attempt: unit.attempt,
                }));
            }
            State::Waiting => {
                let waiting = wait_of(change.sql(), id, now)?;
                match waiting {
                    Some(waiting) if !waiting.over => {
                        return Ok(Err(NotTaken::WaitNotOver {
                            since: waiting.since,
                            only_an_answer_ends_it: waiting
                                .things
                                .iter()
                                .all(|thing| matches!(thing.on, On::Question(_))),
                            on: waiting
                                .things
                                .iter()
                                .filter(|thing| !thing.stands.ended())
                                .map(crate::Standing::for_the_operator)
                                .collect(),
                        }));
                    }
                    _ => {}
                }
                let unit = apply(&mut change, id, Event::Resume, holder, "", now, hold())?;
                change.commit()?;
                log_taken(id, unit.attempt, holder, Event::Resume);
                return Ok(Ok(Claim {
                    attempt: unit.attempt,
                    unit,
                }));
            }
            State::Claimed => {
                return Ok(Err(NotTaken::HeldBy {
                    holder: unit.holder.unwrap_or_default(),
                    until: unit.lease_until,
                }));
            }
            state @ (State::Parking
            | State::Dropping
            | State::Requeueing
            | State::ReadyToLand
            | State::Landing
            | State::Recalling
            | State::Done
            | State::Dropped) => return Ok(Err(NotTaken::PastTheWork { state })),
        }
        for event in &events {
            apply(
                &mut change,
                id,
                *event,
                OWNER_ACTOR,
                "",
                now,
                Keeps::Nothing,
            )?;
        }
        let claimable: bool = change.sql().query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM unit WHERE id = :id AND {CLAIMABLE_BY_NAME})"),
            named_params! {":id": id.0, ":now": now.as_millisecond()},
            |row| row.get(0),
        )?;
        if !claimable {
            if let Some(url) = crate::needs::draft_being_closed(change.sql(), id)? {
                return Ok(Err(NotTaken::ClosingDraft { url }));
            }
            if let Some(left) = crate::left_running::left_running_of(change.sql(), id)? {
                drop(change);
                return Ok(Err(NotTaken::LeftRunning {
                    job: left.job,
                    attempt: left.attempt,
                }));
            }
            drop(change);
            let unmet = self
                .needs(id, now)?
                .into_iter()
                .filter(|need| !need.met)
                .map(|need| need.on.to_string())
                .collect();
            return Ok(Err(NotTaken::Needs { unmet }));
        }
        let unit = apply(&mut change, id, Event::Claim, holder, "", now, hold())?;
        if let Some(brings) = &brings {
            record_brought(change.sql(), id, unit.attempt, brings, now)?;
        }
        change.commit()?;
        log_taken(id, unit.attempt, holder, Event::Claim);
        log_brought(id, unit.attempt, brings.as_ref());
        Ok(Ok(Claim {
            attempt: unit.attempt,
            unit,
        }))
    }
}

fn log_taken(id: UnitId, attempt: u32, holder: &str, event: Event) {
    tracing::info!(
        name: "unit.taken_by_hand",
        machine = State::NAME,
        id = id.0,
        attempt,
        holder,
        event = %event,
        "unit.taken_by_hand"
    );
}
