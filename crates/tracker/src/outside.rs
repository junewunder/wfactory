use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, OptionalExtension, named_params};
use serde_json::Value;

use crate::added::{insert_unit, log_added, refuse_unfit};
use crate::branches::NamedBy;
use crate::brought::{log_brought, record_brought};
use crate::fences::{NewFence, record_fence};
use crate::needs::CLAIMABLE_BY_NAME;
use crate::parked_issues::{give_what_its_issue_kept, is_parked};
use crate::run_move::held_for_a_move;
use crate::wishes::opens_once_a_listing_offers_it;
use crate::{
    Claim, Error, Hold, Keeps, LabelFilter, NewUnit, Tracker, Unit, UnitId, Wait, apply,
    lease_until, load, queue_full, waiting_to_land,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Outside {
    pub key: String,
    pub title: String,
    pub body: String,
    pub kind: String,
    pub labels: Vec<String>,
    pub payload: Option<Value>,
    pub priority: i64,
}

impl Outside {
    pub fn new(key: &str, title: &str, kind: &str) -> Outside {
        Outside {
            key: key.to_owned(),
            title: title.to_owned(),
            body: String::new(),
            kind: kind.to_owned(),
            labels: Vec::new(),
            payload: None,
            priority: 0,
        }
    }

    fn as_new_unit(&self) -> NewUnit<'_> {
        NewUnit {
            title: &self.title,
            body: &self.body,
            kind: &self.kind,
            payload: self.payload.as_ref(),
            labels: &self.labels,
            priority: self.priority,
            ..NewUnit::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnderKey {
    NoUnit,
    Claimable(Box<Unit>),
    NotClaimable,
}

enum Found {
    New,
    Again { id: UnitId, kind: String },
    Taken,
    Parked,
    LeftRunning(crate::LeftRunning),
}

impl Tracker<'_> {
    pub fn with_issue_people(mut self, people: Option<crate::IssuePeople>) -> Self {
        self.issue_people = people;
        self
    }

    pub fn claim_outside(
        &mut self,
        holder: &str,
        ttl: SignedDuration,
        now: Timestamp,
        candidates: &[Outside],
    ) -> Result<Result<Claim, Wait>, Error> {
        self.claim_outside_with(holder, ttl, now, candidates, None)
    }

    pub(crate) fn claim_outside_with(
        &mut self,
        holder: &str,
        ttl: SignedDuration,
        now: Timestamp,
        candidates: &[Outside],
        fence: Option<&NewFence>,
    ) -> Result<Result<Claim, Wait>, Error> {
        let until = lease_until(now, ttl)?;
        for candidate in candidates {
            refuse_unfit(&candidate.as_new_unit(), Some(&candidate.key))?;
            if !self.labels.takes(&candidate.labels) {
                return Err(Error::OutsideLabels {
                    key: candidate.key.clone(),
                    labels: candidate.labels.join(" "),
                    filter: self.labels.to_string(),
                });
            }
        }
        let queue_cap = self.queue_cap;
        let too_long = self.too_long.clone();
        let only_units = self.only_units.clone();
        let held_by_level = self.held_by_level.clone();
        let works_on = self.works_on.clone();
        let takes_parked_issues = self.takes_parked_issues;
        let brings = self.brings.clone();
        let people = self.issue_people.clone();
        let mut change = self.begin()?;
        if let Some(moves) = held_for_a_move(change.sql(), works_on.as_ref())? {
            return Ok(Err(moves));
        }
        let mut wont_fit = 0u32;
        let mut under_their_level: Option<(u32, String)> = None;
        let mut chosen = None;
        for candidate in candidates {
            let found = found_under(change.sql(), &candidate.key, now)?;
            let kind = match &found {
                Found::Taken => continue,
                Found::Parked if !takes_parked_issues => continue,
                Found::LeftRunning(left) => {
                    tracing::info!(
                        name: "unit.left_running",
                        machine = State::NAME,
                        id = left.unit.0,
                        key = candidate.key,
                        attempt = left.attempt,
                        job = left.job.0,
                        "unit.left_running"
                    );
                    continue;
                }
                Found::Again { kind, .. } => kind,
                Found::New | Found::Parked => &candidate.kind,
            };
            let may_claim = only_units.as_ref().is_none_or(|units| match &found {
                Found::Again { id, .. } => units.contains(id),
                Found::New | Found::Taken | Found::Parked | Found::LeftRunning(_) => false,
            });
            if !may_claim {
                continue;
            }
            if too_long.contains(kind) {
                wont_fit = wont_fit.saturating_add(1);
                continue;
            }
            let unit = match &found {
                Found::Again { id, .. } => Some(*id),
                Found::New | Found::Taken | Found::Parked | Found::LeftRunning(_) => None,
            };
            if let Some(why) = held_by_level.why(unit, kind) {
                let (passed_over, _) = under_their_level.get_or_insert((0, why.to_owned()));
                *passed_over = passed_over.saturating_add(1);
                continue;
            }
            chosen = Some((candidate, unit));
            break;
        }
        let Some((candidate, found)) = chosen else {
            change.commit()?;
            return Ok(Err(match under_their_level {
                Some((queued, why)) => Wait::UnderTheirLevel { queued, why },
                None if wont_fit > 0 => Wait::NothingFits { queued: wont_fit },
                None => Wait::Empty,
            }));
        };
        let waiting = waiting_to_land(change.sql())?;
        if waiting.held_by.fills(queue_cap) {
            let full = queue_full(change.sql(), &waiting, queue_cap, now)?;
            change.commit()?;
            return Ok(Err(full));
        }
        let (id, added) = match found {
            Some(id) => (id, false),
            None => {
                let id = insert_unit(
                    change.sql(),
                    &candidate.as_new_unit(),
                    Some(&candidate.key),
                    NamedBy::OutsideKey(&candidate.key),
                    now,
                )?;
                give_what_its_issue_kept(&mut change, &candidate.key, id, now)?;
                (id, true)
            }
        };
        opens_once_a_listing_offers_it(&mut change, &candidate.key, holder, now)?;
        let lease = Hold {
            holder: holder.to_owned(),
            until,
        };
        let keeps = match people {
            Some(people) => Keeps::Issue(lease, people),
            None => Keeps::Lease(lease),
        };
        let unit = apply(&mut change, id, Event::Claim, holder, "", now, keeps)?;
        if let Some(fence) = fence {
            record_fence(change.sql(), id, fence, now)?;
        }
        if let Some(brings) = &brings {
            record_brought(change.sql(), id, unit.attempt, brings, now)?;
        }
        change.commit()?;
        if added {
            log_added(id, &candidate.as_new_unit(), Some(&candidate.key));
        }
        tracing::info!(
            name: "unit.claimed_outside",
            machine = State::NAME,
            id = id.0,
            key = candidate.key,
            attempt = unit.attempt,
            holder,
            added,
            fenced = fence.is_some(),
            "unit.claimed_outside"
        );
        log_brought(id, unit.attempt, brings.as_ref());
        Ok(Ok(Claim {
            attempt: unit.attempt,
            unit,
        }))
    }
}

pub fn under_key(conn: &Connection, key: &str, now: Timestamp) -> Result<UnderKey, Error> {
    Ok(match found_under(conn, key, now)? {
        Found::New => UnderKey::NoUnit,
        Found::Again { id, .. } => UnderKey::Claimable(Box::new(load(conn, id)?)),
        Found::Taken | Found::Parked | Found::LeftRunning(_) => UnderKey::NotClaimable,
    })
}

pub fn last_unit_under(conn: &Connection, key: &str) -> Result<Option<Unit>, Error> {
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM unit WHERE key = :key ORDER BY id DESC LIMIT 1",
            named_params! {":key": key},
            |row| row.get(0),
        )
        .optional()?;
    id.map(|id| load(conn, UnitId(id))).transpose()
}

fn found_under(conn: &Connection, key: &str, now: Timestamp) -> Result<Found, Error> {
    let open: Option<(i64, String, bool)> = conn
        .query_row(
            &format!(
                "SELECT id, kind, ({CLAIMABLE_BY_NAME}) FROM unit WHERE key = :key AND state != 'dropped' ORDER BY id DESC LIMIT 1"
            ),
            named_params! {":key": key, ":now": now.as_millisecond()},
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    Ok(match open {
        None if is_parked(conn, key, now)? => Found::Parked,
        None => Found::New,
        Some((id, kind, true)) => Found::Again {
            id: UnitId(id),
            kind,
        },
        Some((id, _, false)) => match crate::left_running::left_running_of(conn, UnitId(id))? {
            Some(left) => Found::LeftRunning(left),
            None => Found::Taken,
        },
    })
}

impl LabelFilter {
    pub fn only<S: Into<String>>(labels: impl IntoIterator<Item = S>) -> LabelFilter {
        LabelFilter {
            only: labels.into_iter().map(Into::into).collect(),
            not: Vec::new(),
        }
    }

    pub fn not<S: Into<String>>(labels: impl IntoIterator<Item = S>) -> LabelFilter {
        LabelFilter {
            only: Vec::new(),
            not: labels.into_iter().map(Into::into).collect(),
        }
    }

    pub fn takes(&self, labels: &[String]) -> bool {
        (self.only.is_empty() || labels.iter().any(|label| self.only.contains(label)))
            && !labels.iter().any(|label| self.not.contains(label))
    }

    pub fn narrowed_by(&self, kind: &LabelFilter) -> Option<LabelFilter> {
        let only = match (self.only.is_empty(), kind.only.is_empty()) {
            (true, _) => kind.only.clone(),
            (false, true) => self.only.clone(),
            (false, false) => {
                let both: Vec<String> = self
                    .only
                    .iter()
                    .filter(|label| kind.only.contains(label))
                    .cloned()
                    .collect();
                if both.is_empty() {
                    return None;
                }
                both
            }
        };
        let mut not = self.not.clone();
        not.extend(
            kind.not
                .iter()
                .filter(|label| !self.not.contains(label))
                .cloned(),
        );
        Some(LabelFilter { only, not })
    }
}
