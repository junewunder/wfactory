use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use rusqlite::Connection;
use serde::Serialize;

use crate::lane_waits::level_named_in;
use crate::lengths::{LEAST_FINISHED, Length, finished_lengths, left_after, length_so_far};
use crate::play::{Begins, Lane, Pause, Work, by_which, play};
use crate::types::as_text;
use crate::waits::wait_of;
use crate::wishes::kept_for_their_sessions;
use crate::{
    Error, HeldByLevel, Need, Needed, On, Run, Stands, Tracker, Unit, UnitId, WaitsOn,
    lane_of_holder, load, open_lane_waits,
};

const DAYS_OF_HOURS_PLAYED: i64 = 60;

#[derive(Debug, Clone, Default)]
pub struct ClaimRules {
    pub in_order: Vec<Unit>,
    pub kinds_by_lane: BTreeMap<u32, Vec<String>>,
    pub expected: BTreeMap<String, SignedDuration>,
    pub held_back: BTreeMap<String, String>,
    pub held_by_level: HeldByLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Foreseen {
    By {
        half: Timestamp,
        nine_in_ten: Option<Timestamp>,
    },
    NotBeforeTheRunStops {
        until: Option<Timestamp>,
    },
    TooLittleToGoBy {
        needed: usize,
    },
    WaitsOn {
        on: Vec<String>,
    },
    NoLaneTakesIt,
    AtRest {
        #[serde(serialize_with = "as_text")]
        state: State,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitForeseen {
    pub unit: UnitId,
    pub title: String,
    pub kind: String,
    pub finished: usize,
    #[serde(flatten)]
    pub foreseen: Foreseen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Together {
    pub units: usize,
    #[serde(flatten)]
    pub foreseen: Foreseen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct When {
    pub lanes: usize,
    pub until: Option<Timestamp>,
    pub units: Vec<UnitForeseen>,
    pub together: Option<Together>,
    pub played_at_every_kinds_length: Vec<String>,
}

struct Lanes {
    seats: Vec<u32>,
    lanes: Vec<Lane>,
    run: Option<Run>,
}

impl Lanes {
    fn now_in(conn: &Connection, now: Timestamp) -> Result<Lanes, Error> {
        let mut lanes = Lanes {
            seats: Vec::new(),
            lanes: Vec::new(),
            run: crate::open_run_in(conn)?,
        };
        let Some(run) = &lanes.run else {
            return Ok(lanes);
        };
        let paused: BTreeMap<u32, Pause> = open_lane_waits(conn)?
            .into_iter()
            .filter(|wait| wait.waits_on == WaitsOn::Usage)
            .filter_map(|wait| {
                let pause = Pause {
                    until: wait.until?.as_millisecond(),
                    is_for_a_level: level_named_in(&wait.why).is_some(),
                };
                Some((lane_of_holder(&wait.holder)?, pause))
            })
            .collect();
        for seat in run.wanted_lanes() {
            let free_at = if run.left_down.contains_key(&seat) {
                run.next_try(seat, now)
            } else {
                Some(now)
            };
            if let Some(free_at) = free_at {
                lanes.seats.push(seat);
                lanes.lanes.push(Lane {
                    free_at: free_at.max(now).as_millisecond(),
                    paused: paused.get(&seat).copied(),
                });
            }
        }
        Ok(lanes)
    }

    fn closed(&self, now: Timestamp, zone: &TimeZone) -> Vec<Range<i64>> {
        self.run
            .as_ref()
            .and_then(|run| run.hours)
            .map(|hours| hours.closed(now, zone, DAYS_OF_HOURS_PLAYED))
            .unwrap_or_default()
            .into_iter()
            .map(|closed| closed.from.as_millisecond()..closed.until.as_millisecond())
            .collect()
    }

    fn held_by(&self, holder: Option<&str>) -> Option<usize> {
        let seat = lane_of_holder(holder?)?;
        self.seats.iter().position(|held| *held == seat)
    }

    fn that_take(&self, unit: &Unit, rules: &ClaimRules) -> Vec<usize> {
        let Some(run) = &self.run else {
            return Vec::new();
        };
        let takes_kind = |seat: &u32| {
            unit.state != State::Queued
                || rules
                    .kinds_by_lane
                    .get(seat)
                    .is_none_or(|kinds| kinds.contains(&unit.kind))
        };
        self.seats
            .iter()
            .enumerate()
            .filter(|(_, seat)| run.labels_of(**seat).takes(&unit.labels) && takes_kind(seat))
            .map(|(lane, _)| lane)
            .collect()
    }

    fn last_claim(&self, unit: &Unit, rules: &ClaimRules) -> Option<i64> {
        let run = self.run.as_ref()?;
        let until = run.until?;
        let before = |at: Timestamp| at.as_millisecond().saturating_sub(1);
        if unit.state != State::Queued {
            return run.grace_ends().map(before);
        }
        let expected = rules.expected.get(&unit.kind).copied().unwrap_or_default();
        Some(
            until
                .saturating_sub(expected)
                .unwrap_or(until)
                .as_millisecond()
                .min(before(until)),
        )
    }
}

enum Start {
    AtWork { from: i64 },
    OnceAll { done: Vec<UnitId>, at: i64 },
    OnceAny { done: Vec<UnitId>, at: Option<i64> },
}

struct Foresight<'a> {
    conn: &'a Connection,
    now: Timestamp,
    rules: &'a ClaimRules,
    lanes: Lanes,
    needs: BTreeMap<UnitId, Vec<Need>>,
    lengths: BTreeMap<String, Vec<Length>>,
    kept_for: BTreeMap<UnitId, String>,
    judged: BTreeMap<UnitId, Option<Foreseen>>,
    starts: BTreeMap<UnitId, Start>,
}

impl Foresight<'_> {
    fn no_time_because(&mut self, unit: &Unit) -> Result<Option<Foreseen>, Error> {
        if let Some(judged) = self.judged.get(&unit.id) {
            return Ok(judged.clone());
        }
        let until_judged = Foreseen::AtRest { state: unit.state };
        self.judged.insert(unit.id, Some(until_judged));
        let judged = self.judged_afresh(unit)?;
        self.judged.insert(unit.id, judged.clone());
        Ok(judged)
    }

    fn judged_afresh(&mut self, unit: &Unit) -> Result<Option<Foreseen>, Error> {
        if let (State::Queued | State::Waiting, Some(session)) =
            (unit.state, self.kept_for.get(&unit.id))
        {
            return Ok(Some(Foreseen::WaitsOn {
                on: vec![format!(
                    "the session {session}, which asked for it, to take it again"
                )],
            }));
        }
        let start = match unit.state {
            State::Queued => self.start_of_queued(unit)?,
            State::Claimed | State::Waiting => self.start_of_begun(unit)?,
            State::ReadyToLand => Ok(Start::AtWork {
                from: self.held_until(unit).as_millisecond(),
            }),
            State::Landing => Ok(Start::AtWork {
                from: self.now.as_millisecond(),
            }),
            state @ (State::Parking
            | State::Dropping
            | State::Requeueing
            | State::Recalling
            | State::Done
            | State::Stuck
            | State::Parked
            | State::Dropped) => return Ok(Some(Foreseen::AtRest { state })),
        };
        let start = match start {
            Ok(start) => start,
            Err(on) => return Ok(Some(Foreseen::WaitsOn { on })),
        };
        let takes_a_lane = !matches!(start, Start::AtWork { .. });
        self.starts.insert(unit.id, start);
        if self.finished(&unit.kind) < LEAST_FINISHED {
            return Ok(Some(Foreseen::TooLittleToGoBy {
                needed: LEAST_FINISHED,
            }));
        }
        if takes_a_lane && self.lanes.that_take(unit, self.rules).is_empty() {
            return Ok(Some(Foreseen::NoLaneTakesIt));
        }
        Ok(None)
    }

    fn held_until(&self, unit: &Unit) -> Timestamp {
        self.rules
            .held_by_level
            .held_until(unit.id, &unit.kind)
            .map_or(self.now, |until| until.max(self.now))
    }

    fn start_of_queued(&mut self, unit: &Unit) -> Result<Result<Start, Vec<String>>, Error> {
        let mut done = Vec::new();
        let mut at = self.held_until(unit);
        let mut on = Vec::new();
        for need in self.needs.remove(&unit.id).unwrap_or_default() {
            match &need.on {
                _ if need.met => {}
                Needed::Unit { id, .. } => match self.what_holds(*id)? {
                    None => done.push(*id),
                    Some(why) => on.push(format!("{}{why}", need.on)),
                },
                Needed::Time { at: after, .. } => at = at.max(*after),
                Needed::Question { .. } | Needed::Probe { .. } => on.push(need.on.to_string()),
            }
        }
        if let Some(why) = unit
            .key
            .as_ref()
            .and_then(|key| self.rules.held_back.get(key))
        {
            on.push(why.clone());
        }
        Ok(if on.is_empty() {
            Ok(Start::OnceAll {
                done,
                at: at.as_millisecond(),
            })
        } else {
            Err(on)
        })
    }

    fn start_of_begun(&mut self, unit: &Unit) -> Result<Result<Start, Vec<String>>, Error> {
        let now = self.now.as_millisecond();
        let waiting = wait_of(self.conn, unit.id, self.now)?;
        let waiting = match waiting {
            Some(waiting) if !waiting.over => waiting,
            _ if unit.state == State::Claimed => return Ok(Ok(Start::AtWork { from: now })),
            _ => {
                return Ok(Ok(Start::OnceAll {
                    done: Vec::new(),
                    at: now,
                }));
            }
        };
        let mut done = Vec::new();
        let mut at = waiting.give_up_at.map(Timestamp::as_millisecond);
        let mut on = Vec::new();
        let mut sooner = |other: i64| at = Some(at.map_or(other, |at| at.min(other)));
        for thing in &waiting.things {
            match &thing.on {
                _ if matches!(thing.stands, Stands::Stalled { .. })
                    || thing.waits_on_the_operator()
                    || matches!(thing.stands, Stands::TakesDefaultLater { .. }) =>
                {
                    on.push(thing.for_the_operator());
                }
                On::Unit(id) => match self.what_holds(*id)? {
                    None => done.push(*id),
                    Some(why) => on.push(format!("{} {:?}{why}", thing.on, thing.title)),
                },
                On::Time(time) => sooner(time.as_millisecond()),
                On::Job(_) | On::Probe { .. } | On::Question(_) => sooner(now),
            }
        }
        Ok(if done.is_empty() && at.is_none() {
            Err(on)
        } else {
            Ok(Start::OnceAny { done, at })
        })
    }

    fn what_holds(&mut self, id: UnitId) -> Result<Option<String>, Error> {
        let unit = load(self.conn, id)?;
        Ok(match self.no_time_because(&unit)? {
            None => None,
            Some(Foreseen::WaitsOn { on }) => {
                Some(format!(", which waits on {}", on.join(" and ")))
            }
            Some(Foreseen::TooLittleToGoBy { .. }) => Some(format!(
                ", and only {} units of its kind {} have finished, too few to tell when it ends",
                self.finished(&unit.kind),
                unit.kind
            )),
            Some(Foreseen::NoLaneTakesIt) => {
                Some(String::from(", which no lane running now takes"))
            }
            Some(
                Foreseen::AtRest { .. }
                | Foreseen::By { .. }
                | Foreseen::NotBeforeTheRunStops { .. },
            ) => Some(String::new()),
        })
    }

    fn finished(&self, kind: &str) -> usize {
        self.lengths.get(kind).map_or(0, Vec::len)
    }

    fn is_played(&self, unit: &Unit) -> bool {
        self.starts.contains_key(&unit.id)
            && !matches!(
                self.judged.get(&unit.id),
                Some(Some(Foreseen::NoLaneTakesIt)) | None
            )
    }

    fn work(
        &self,
        unit: &Unit,
        places: &BTreeMap<UnitId, usize>,
        every_kinds: &[Length],
    ) -> Result<Work, Error> {
        let of_kind = self.lengths.get(&unit.kind).map_or(&[][..], Vec::as_slice);
        let lengths = if of_kind.len() < LEAST_FINISHED {
            every_kinds
        } else {
            of_kind
        };
        let place_of = |done: &[UnitId]| -> Vec<usize> {
            done.iter()
                .filter_map(|id| places.get(id).copied())
                .collect()
        };
        let held_lane = self.lanes.held_by(unit.holder.as_deref());
        let begins = match self.starts.get(&unit.id) {
            Some(Start::OnceAll { done, at }) => Begins::OnceAll {
                done: place_of(done),
                at: *at,
            },
            Some(Start::OnceAny { done, at }) => Begins::OnceAny {
                done: place_of(done),
                at: *at,
            },
            Some(Start::AtWork { from }) => Begins::Already {
                lane: held_lane,
                from: *from,
            },
            None => Begins::Already {
                lane: held_lane,
                from: self.now.as_millisecond(),
            },
        };
        let lengths = if unit.state == State::Queued {
            lengths.to_vec()
        } else {
            let so_far = length_so_far(self.conn, unit.id, self.now)?;
            left_after(lengths, so_far, unit.state == State::Claimed)
        };
        Ok(Work {
            seed: unit.id.0.unsigned_abs(),
            is_new: unit.state == State::Queued,
            starts_past_a_pause: self
                .rules
                .held_by_level
                .starts_past_a_pause(unit.id, &unit.kind),
            was_started: unit.attempt > 0,
            begins,
            lanes: self.lanes.that_take(unit, self.rules),
            last_claim: self.lanes.last_claim(unit, self.rules),
            lengths,
        })
    }

    fn foreseen_in(&self, ends: Vec<Option<i64>>) -> Foreseen {
        let at = |end: i64| Timestamp::from_millisecond(end).unwrap_or(Timestamp::MAX);
        match by_which(ends.clone(), 5) {
            Some(half) => Foreseen::By {
                half: at(half),
                nine_in_ten: by_which(ends, 9).map(at),
            },
            None => Foreseen::NotBeforeTheRunStops {
                until: self.lanes.run.as_ref().and_then(|run| run.until),
            },
        }
    }
}

fn claim_turn(unit: &Unit) -> u8 {
    match unit.state {
        State::Queued => 1,
        _ => 0,
    }
}

impl Tracker<'_> {
    pub fn when(
        &self,
        asked: &[UnitId],
        rules: &ClaimRules,
        now: Timestamp,
    ) -> Result<When, Error> {
        let conn = self.store.sql()?;
        let mut needs: BTreeMap<UnitId, Vec<Need>> = BTreeMap::new();
        for need in self.all_needs(now)? {
            needs.entry(need.unit).or_default().push(need);
        }
        let mut foresight = Foresight {
            conn,
            now,
            rules,
            lanes: Lanes::now_in(conn, now)?,
            needs,
            lengths: finished_lengths(conn)?,
            kept_for: kept_for_their_sessions(conn)?,
            judged: BTreeMap::new(),
            starts: BTreeMap::new(),
        };
        let mut in_order: Vec<&Unit> = rules.in_order.iter().collect();
        in_order.sort_by_key(|unit| claim_turn(unit));
        for unit in &in_order {
            foresight.no_time_because(unit)?;
        }
        let mut every_kinds: Vec<Length> = foresight.lengths.values().flatten().copied().collect();
        every_kinds.sort_unstable();
        let played: Vec<&Unit> = in_order
            .into_iter()
            .filter(|unit| !every_kinds.is_empty() && foresight.is_played(unit))
            .collect();
        let places: BTreeMap<UnitId, usize> = played
            .iter()
            .enumerate()
            .map(|(place, unit)| (unit.id, place))
            .collect();
        let works: Vec<Work> = played
            .iter()
            .map(|unit| foresight.work(unit, &places, &every_kinds))
            .collect::<Result<_, _>>()?;
        let ends = play(
            &works,
            &foresight.lanes.lanes,
            &foresight.lanes.closed(now, &TimeZone::system()),
            now.as_millisecond(),
        );
        let mut units = Vec::new();
        let mut last_ends: Option<Vec<Option<i64>>> = None;
        let mut with_a_time = 0;
        for id in asked {
            let unit = load(conn, *id)?;
            let foreseen = match (foresight.no_time_because(&unit)?, places.get(id)) {
                (Some(foreseen), _) => foreseen,
                (None, None) => Foreseen::NoLaneTakesIt,
                (None, Some(place)) => {
                    let ends = &ends[*place];
                    let foreseen = foresight.foreseen_in(ends.clone());
                    if matches!(foreseen, Foreseen::By { .. }) {
                        with_a_time += 1;
                        last_ends = Some(match last_ends {
                            None => ends.clone(),
                            Some(last) => last
                                .into_iter()
                                .zip(ends)
                                .map(|(last, end)| Some(last?.max((*end)?)))
                                .collect(),
                        });
                    }
                    foreseen
                }
            };
            units.push(UnitForeseen {
                unit: unit.id,
                finished: foresight.finished(&unit.kind),
                title: unit.title,
                kind: unit.kind,
                foreseen,
            });
        }
        let borrowed: BTreeSet<&str> = played
            .iter()
            .filter(|unit| foresight.finished(&unit.kind) < LEAST_FINISHED)
            .map(|unit| unit.kind.as_str())
            .collect();
        Ok(When {
            lanes: foresight.lanes.seats.len(),
            until: foresight.lanes.run.as_ref().and_then(|run| run.until),
            units,
            together: last_ends.filter(|_| with_a_time > 1).map(|ends| Together {
                units: with_a_time,
                foreseen: foresight.foreseen_in(ends),
            }),
            played_at_every_kinds_length: borrowed.into_iter().map(str::to_owned).collect(),
        })
    }
}
