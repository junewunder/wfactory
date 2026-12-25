use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::Machine;
use machines::hand_hold::{Event, State};
use serde::{Deserialize, Serialize};
use tracker::{Acting, HoldChanged, OwnerAction, RunId, log_hold_changed};

use crate::Error;
use crate::claim_hold::CLAIM_HOLD_DIR;
use crate::github::{hold_github, write_github};

const RECORD: &str = "by-hand.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldByHand {
    pub run: RunId,
    pub by: String,
    pub why: String,
    pub since: Timestamp,
    pub until: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
}

impl HeldByHand {
    fn state(&self) -> State {
        match self.ended_at {
            Some(_) => State::NotHeld,
            None => State::Held,
        }
    }

    fn stands(&self, run: RunId, now: Timestamp) -> bool {
        self.ends_by_itself(run, now).is_none() && self.ended_at.is_none()
    }

    fn ends_by_itself(&self, run: RunId, now: Timestamp) -> Option<(Event, Timestamp)> {
        if self.ended_at.is_some() {
            return None;
        }
        match self.until {
            Some(until) if now >= until => Some((Event::TimeIsUp, until)),
            _ if self.run != run => Some((Event::RunEnded, now)),
            _ => None,
        }
    }

    pub fn ends(&self) -> String {
        self.until
            .map_or_else(|| String::from("go-on"), |until| until.to_string())
    }
}

fn record_of(state_dir: &Path) -> PathBuf {
    state_dir.join(CLAIM_HOLD_DIR).join(RECORD)
}

fn read(state_dir: &Path) -> Result<Option<HeldByHand>, Error> {
    crate::claim_hold::read_record(&record_of(state_dir))
}

struct Record {
    path: PathBuf,
    last: Option<HeldByHand>,
    _lock: std::fs::File,
}

impl Record {
    fn open(state_dir: &Path) -> Result<Record, Error> {
        let path = record_of(state_dir);
        let lock = hold_github(&path).map_err(|source| Error::Io {
            what: "lock",
            path: path.clone(),
            source,
        })?;
        Ok(Record {
            last: read(state_dir)?,
            path,
            _lock: lock,
        })
    }

    fn on(&mut self, event: Event, record: HeldByHand) -> Result<(), Error> {
        let from = self.last.as_ref().map_or(State::INITIAL, HeldByHand::state);
        let to = machines::step(from, event)?;
        write_github(&self.path, &record).map_err(|source| Error::Io {
            what: "write",
            path: self.path.clone(),
            source,
        })?;
        tracing::info!(
            name: "claims.hand_hold",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %to,
            run = record.run.0,
            by = record.by,
            why = record.why,
            until = record.until.map(|until| until.to_string()),
            "claims.hand_hold"
        );
        self.last = Some(record);
        Ok(())
    }

    fn end_what_ended_by_itself(&mut self, run: RunId, now: Timestamp) -> Result<(), Error> {
        let ended = self
            .last
            .as_ref()
            .and_then(|last| Some((last.ends_by_itself(run, now)?, last.clone())));
        match ended {
            Some(((event, at), last)) => self.on(
                event,
                HeldByHand {
                    ended_at: Some(at),
                    ..last
                },
            ),
            None => Ok(()),
        }
    }

    fn standing(&self) -> Option<&HeldByHand> {
        self.last.as_ref().filter(|last| last.ended_at.is_none())
    }
}

pub fn hold_by_hand(
    state_dir: &Path,
    run: RunId,
    acting: &Acting,
    until: Option<Timestamp>,
    now: Timestamp,
) -> Result<HeldByHand, Error> {
    let mut record = Record::open(state_dir)?;
    record.end_what_ended_by_itself(run, now)?;
    let before = record.standing().cloned();
    let held = HeldByHand {
        run,
        by: acting.name().to_owned(),
        why: acting.reason().to_owned(),
        since: before.as_ref().map_or(now, |before| before.since),
        until,
        ended_at: None,
    };
    record.on(Event::Hold, held.clone())?;
    let changed = HoldChanged {
        run,
        before: before.as_ref().map(HeldByHand::ends),
        after: Some(held.ends()),
    };
    log_hold_changed(acting, OwnerAction::Hold, &changed);
    Ok(held)
}

pub fn go_on(
    state_dir: &Path,
    run: RunId,
    acting: &Acting,
    now: Timestamp,
) -> Result<HeldByHand, Error> {
    let mut record = Record::open(state_dir)?;
    record.end_what_ended_by_itself(run, now)?;
    let before = record.standing().cloned().ok_or(Error::NotHeldByHand)?;
    let ended = HeldByHand {
        ended_at: Some(now),
        ..before.clone()
    };
    record.on(
        Event::GoOn,
        HeldByHand {
            by: acting.name().to_owned(),
            why: acting.reason().to_owned(),
            ..ended.clone()
        },
    )?;
    let changed = HoldChanged {
        run,
        before: Some(before.ends()),
        after: None,
    };
    log_hold_changed(acting, OwnerAction::GoOn, &changed);
    Ok(ended)
}

pub(crate) fn end_a_hand_hold_that_is_over(
    state_dir: &Path,
    run: RunId,
    now: Timestamp,
) -> Result<(), Error> {
    let over = |last: HeldByHand| last.ends_by_itself(run, now).is_some();
    if read(state_dir)?.is_some_and(over) {
        Record::open(state_dir)?.end_what_ended_by_itself(run, now)?;
    }
    Ok(())
}

pub(crate) fn held_by_hand(
    state_dir: &Path,
    run: RunId,
    now: Timestamp,
) -> Result<Option<HeldByHand>, Error> {
    Ok(read(state_dir)?.filter(|last| last.stands(run, now)))
}

pub(crate) fn last_held_by_hand_at(
    state_dir: &Path,
    run: RunId,
    now: Timestamp,
) -> Result<Option<Timestamp>, Error> {
    let of_this_run = read(state_dir)?.filter(|last| last.run == run);
    Ok(of_this_run.map(|last| {
        let ended = last.ended_at.or(last.until);
        ended.map_or(now, |ended| ended.min(now))
    }))
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use tracker::{Acting, RunId};

    use super::{
        end_a_hand_hold_that_is_over, go_on, held_by_hand, hold_by_hand, last_held_by_hand_at, read,
    };
    use crate::{ClaimHold, Clock, Error, VirtualClock, claim_holds};

    const RUN: RunId = RunId(4);

    fn at(minute: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + 60 * minute).unwrap()
    }

    fn overseer(why: &str) -> Acting {
        Acting::new("overseer-1", why).unwrap()
    }

    #[test]
    fn a_hold_names_who_and_why_until_go_on_and_a_second_one_replaces_its_length_and_reason() {
        let dir = tempfile::tempdir().unwrap();
        let held = |minute| held_by_hand(dir.path(), RUN, at(minute)).unwrap();
        assert_eq!(held(0), None);
        assert!(matches!(
            go_on(dir.path(), RUN, &overseer("free"), at(0)),
            Err(Error::NotHeldByHand)
        ));
        hold_by_hand(dir.path(), RUN, &overseer("a game"), None, at(1)).unwrap();
        let stands = held(100_000).unwrap();
        assert_eq!(
            (stands.by.as_str(), stands.why.as_str(), stands.until),
            ("overseer-1", "a game", None)
        );
        hold_by_hand(
            dir.path(),
            RUN,
            &overseer("a short game"),
            Some(at(9)),
            at(5),
        )
        .unwrap();
        let stands = held(8).unwrap();
        assert_eq!(
            (stands.why.as_str(), stands.since, stands.until),
            ("a short game", at(1), Some(at(9)))
        );
        go_on(dir.path(), RUN, &overseer("game over"), at(6)).unwrap();
        assert_eq!(held(6), None);
        assert_eq!(
            last_held_by_hand_at(dir.path(), RUN, at(8)).unwrap(),
            Some(at(6))
        );
        let last = read(dir.path()).unwrap().unwrap();
        assert_eq!(last.why, "game over", "it records why lanes go on");
    }

    #[test]
    fn a_hold_ends_at_its_length_and_with_its_run_whether_or_not_a_keeper_has_seen_it() {
        for keeper_looks in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            hold_by_hand(dir.path(), RUN, &overseer("a game"), Some(at(9)), at(1)).unwrap();
            let look = |run, minute| {
                if keeper_looks {
                    end_a_hand_hold_that_is_over(dir.path(), run, at(minute)).unwrap();
                }
                held_by_hand(dir.path(), run, at(minute)).unwrap().is_some()
            };
            assert!(look(RUN, 8));
            assert!(!look(RUN, 9));
            assert_eq!(
                last_held_by_hand_at(dir.path(), RUN, at(20)).unwrap(),
                Some(at(9))
            );
            assert!(matches!(
                go_on(dir.path(), RUN, &overseer("free"), at(20)),
                Err(Error::NotHeldByHand)
            ));
            hold_by_hand(dir.path(), RUN, &overseer("a game"), None, at(30)).unwrap();
            assert!(look(RUN, 31));
            assert!(!look(RunId(5), 32), "the next run starts with no hold");
            assert_eq!(
                last_held_by_hand_at(dir.path(), RunId(5), at(33)).unwrap(),
                None
            );
        }
    }

    #[test]
    fn a_hold_set_by_hand_stands_after_the_hold_of_an_up_ends_and_the_other_way_round() {
        let dir = tempfile::tempdir().unwrap();
        let clock = VirtualClock::new(at(0));
        let mut store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
        let one_lane = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        let run = tracker::Runs::new(&mut store)
            .up(&one_lane, at(0))
            .unwrap()
            .run;
        let holds = || {
            let holds = claim_holds(dir.path(), Some(&run), at(2), &clock.zone());
            (holds.by_up.is_some(), holds.by_hand.is_some())
        };
        let up = ClaimHold::begin(dir.path(), "a move", at(60), &clock).unwrap();
        hold_by_hand(dir.path(), run.id, &overseer("a game"), None, at(1)).unwrap();
        assert_eq!(holds(), (true, true));
        drop(up);
        assert_eq!(holds(), (false, true));
        let up = ClaimHold::begin(dir.path(), "a move", at(60), &clock).unwrap();
        go_on(dir.path(), run.id, &overseer("free"), at(2)).unwrap();
        assert_eq!(holds(), (true, false));
        drop(up);
        assert_eq!(holds(), (false, false));
    }
}
