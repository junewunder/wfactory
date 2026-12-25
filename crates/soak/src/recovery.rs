use std::fmt;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, params};

use crate::fault::{ACTIVE_WITH_NO_UNDO_FOR, REMOTE_AWAY};
use crate::plan::Number;

#[derive(Debug, Clone, Copy)]
pub struct Stood {
    pub injected: Timestamp,
    pub undone: Option<Timestamp>,
}

impl Stood {
    pub fn over(&self) -> Timestamp {
        self.undone.unwrap_or(self.injected)
    }

    pub fn active_until(&self) -> anyhow::Result<Timestamp> {
        Ok(match self.undone {
            Some(undone) => undone,
            None => self
                .injected
                .checked_add(SignedDuration::try_from(ACTIVE_WITH_NO_UNDO_FOR)?)?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Strike {
    pub number: Number,
    pub fault: &'static str,
    pub unit: i64,
    pub removed: Option<String>,
    pub rewound: Option<Timestamp>,
    pub bound: Option<SignedDuration>,
    pub stood: Option<Stood>,
    pub pair_over: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    After(SignedDuration),
    Stopped(SignedDuration),
    UnexpectedlyStuck(i64),
    DoneBeforeItWasOver,
    NotAgain,
}

#[derive(Debug)]
pub struct Recovery {
    strike: Strike,
    measured: Option<(Stood, Moved)>,
}

fn moves_the_work_on(event: Event) -> bool {
    match event {
        Event::Claim
        | Event::Resume
        | Event::HandOff
        | Event::Take
        | Event::Finish
        | Event::Land
        | Event::Settle
        | Event::Vouch => true,
        Event::Renew
        | Event::Release
        | Event::Expire
        | Event::Escalate
        | Event::Requeue
        | Event::Park
        | Event::Unpark
        | Event::Drop
        | Event::Refuse
        | Event::PutBack
        | Event::Recall
        | Event::Stop
        | Event::Suspend
        | Event::Note
        | Event::Edit => false,
    }
}

fn next_move(store: &Connection, unit: i64, over: Timestamp) -> anyhow::Result<Moved> {
    let over = over.as_millisecond();
    let mut statement = store.prepare(
        "SELECT at, event FROM transition WHERE machine = ?1 AND subject = ?2 ORDER BY id",
    )?;
    let mut rows = statement.query(params![State::NAME, unit])?;
    while let Some(row) = rows.next()? {
        let at: i64 = row.get(0)?;
        let event: String = row.get(1)?;
        let event: Event = event.parse().with_context(|| {
            format!("unit {unit} moved by {event}, which is no event of a unit")
        })?;
        if at >= over && moves_the_work_on(event) {
            return Ok(Moved::After(SignedDuration::from_millis(at - over)));
        }
        if at < over
            && matches!(
                event,
                Event::Finish | Event::Land | Event::Settle | Event::Vouch
            )
        {
            return Ok(Moved::DoneBeforeItWasOver);
        }
    }
    Ok(Moved::NotAgain)
}

pub fn last_before(
    recoveries: &[Recovery],
    unit: i64,
    at: Option<Timestamp>,
) -> Option<(&Strike, Timestamp)> {
    recoveries
        .iter()
        .map(Recovery::strike)
        .filter_map(|strike| Some((strike, strike.stood?.injected)))
        .filter(|(_, injected)| at.is_none_or(|at| *injected <= at))
        .max_by_key(|(strike, injected)| (strike.unit == unit, *injected))
}

impl Strike {
    fn recovered(
        &self,
        store: &Connection,
        stood: Stood,
        next_injection: Option<Timestamp>,
        was_removed: impl Fn(&str) -> bool,
    ) -> anyhow::Result<Moved> {
        let over = self.pair_over.unwrap_or(stood.over());
        let before_next_fault = |at: Timestamp| {
            next_injection.is_none_or(|next| at.as_millisecond() < next.as_millisecond())
        };
        if self.fault == REMOTE_AWAY
            && let Some(stuck) = tracker::stuck_units(store)?.into_iter().find(|stuck| {
                stuck.since.as_millisecond() >= stood.injected.as_millisecond()
                    && before_next_fault(stuck.since)
                    && stuck.cause != tracker::Cause::brings_back()
            })
        {
            return Ok(Moved::UnexpectedlyStuck(stuck.unit.0));
        }
        if let Some(rewound) = self.rewound
            && let Some(stuck) = tracker::stuck_units(store)?
                .into_iter()
                .find(|stuck| stuck.unit.0 == self.unit)
        {
            let by_the_guard = stuck.cause == tracker::Cause::brings_back();
            if by_the_guard
                && stuck.since.as_millisecond() >= rewound.as_millisecond()
                && stuck.why.split_whitespace().any(was_removed)
            {
                let elapsed = stuck.since.as_millisecond() - over.as_millisecond();
                return Ok(Moved::Stopped(SignedDuration::from_millis(elapsed.max(0))));
            }
            if self.removed.is_some() && (by_the_guard || before_next_fault(stuck.since)) {
                return Ok(Moved::UnexpectedlyStuck(self.unit));
            }
        }
        next_move(store, self.unit, over)
    }
}

impl Recovery {
    pub fn measure(
        strike: Strike,
        store: &Connection,
        next_injection: Option<Timestamp>,
        was_removed: impl Fn(&str) -> bool,
    ) -> anyhow::Result<Recovery> {
        let measured = match strike.stood {
            Some(stood) => Some((
                stood,
                strike.recovered(store, stood, next_injection, was_removed)?,
            )),
            None => None,
        };
        Ok(Recovery { strike, measured })
    }

    fn past_its_bound(&self, took: SignedDuration) -> Option<SignedDuration> {
        self.strike.bound.filter(|bound| took > *bound)
    }

    pub fn strike(&self) -> &Strike {
        &self.strike
    }

    pub fn fails(&self) -> bool {
        match self.measured {
            Some((_, Moved::After(took) | Moved::Stopped(took))) => {
                self.past_its_bound(took).is_some()
            }
            Some((_, Moved::NotAgain | Moved::UnexpectedlyStuck(_))) => true,
            Some((_, Moved::DoneBeforeItWasOver)) | None => false,
        }
    }
}

impl fmt::Display for Recovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Strike {
            number,
            fault,
            unit,
            pair_over,
            ..
        } = self.strike;
        write!(f, "fault {number}, {fault} on unit {unit}: ")?;
        let Some((stood, moved)) = self.measured else {
            return write!(f, "never injected");
        };
        write!(f, "injected at {}, ", stood.injected)?;
        if let Some(commit) = &self.strike.removed {
            write!(f, "removed {commit}, ")?;
        }
        match stood.undone {
            Some(undone) => write!(f, "undone at {undone}, ")?,
            None => write!(f, "nothing to undo, ")?,
        }
        let since = pair_over.map_or("", |_| " from the end of both faults");
        match moved {
            Moved::After(took) | Moved::Stopped(took) => {
                if matches!(moved, Moved::Stopped(_)) {
                    write!(f, "stuck as expected to keep the removed commit out, ")?;
                }
                match self.past_its_bound(took) {
                    Some(bound) => write!(
                        f,
                        "slow: recovered after {took:#}{since}, past its bound of {bound:#}"
                    ),
                    None => write!(f, "recovered after {took:#}{since}"),
                }
            }
            Moved::UnexpectedlyStuck(unit) => {
                write!(f, "not recovered: unit {unit} is unexpectedly stuck")
            }
            Moved::DoneBeforeItWasOver => {
                let over = pair_over.map_or("the undo", |_| "both faults were over");
                write!(f, "nothing to recover: the unit was done before {over}")
            }
            Moved::NotAgain => write!(
                f,
                "not recovered: the unit was not taken up, handed off, finished or landed again"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use store::Store;
    use tracker::{Tracker, UnitId};

    use super::*;

    const LEASE: SignedDuration = SignedDuration::from_secs(5);
    const LONG_LEASE: SignedDuration = SignedDuration::from_secs(60);

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn of(work: impl FnOnce(&mut Tracker<'_>, UnitId)) -> Fixture {
            let fixture = Fixture {
                dir: tempfile::tempdir().unwrap(),
            };
            let mut store = fixture.store();
            let mut tracker = Tracker::new(&mut store);
            let unit = tracker.add("Write a", "", "unit", at(0)).unwrap();
            work(&mut tracker, unit);
            fixture
        }

        fn store(&self) -> Store {
            Store::open(&self.dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap()
        }

        fn member_running_again(&self, second: i64) {
            self.store()
                .sql()
                .unwrap()
                .execute(
                    "INSERT INTO job (name, tag, state, spec, launched_at) VALUES ('lane-1', 'lane-1', 'running', '{}', ?1)",
                    [at(second).as_millisecond()],
                )
                .unwrap();
        }

        fn recovery(
            &self,
            injected: i64,
            undone: Option<i64>,
            bound: Option<SignedDuration>,
        ) -> Recovery {
            let strike = Strike {
                number: Number::alone(1),
                fault: "made-up",
                removed: None,
                rewound: None,
                unit: 1,
                bound,
                stood: Some(Stood {
                    injected: at(injected),
                    undone: undone.map(at),
                }),
                pair_over: None,
            };
            Recovery::measure(strike, self.store().sql().unwrap(), None, |_| false).unwrap()
        }
    }

    fn killed_at_10_running_at_15_and_claimed_at_19() -> Fixture {
        let fixture = Fixture::of(|tracker, _| {
            tracker.claim("lane-1", LEASE, at(9)).unwrap().unwrap();
            assert_eq!(tracker.expire(at(16), &|_| true).unwrap().len(), 1);
            tracker.claim("lane-1", LEASE, at(19)).unwrap().unwrap();
        });
        fixture.member_running_again(15);
        fixture
    }

    #[test]
    fn a_kill_is_recovered_from_when_the_unit_is_claimed_and_not_when_the_service_runs_again() {
        let recovery = killed_at_10_running_at_15_and_claimed_at_19().recovery(10, None, None);
        assert_eq!(
            recovery.to_string(),
            "fault 1, made-up on unit 1: injected at 2027-01-15T08:00:10Z, nothing to undo, recovered after 9s"
        );
        assert!(!recovery.fails());
    }

    #[test]
    fn a_recovery_past_the_bound_is_slow_and_fails_and_one_at_the_bound_does_not() {
        let fixture = killed_at_10_running_at_15_and_claimed_at_19();
        let slow = fixture.recovery(10, None, Some(SignedDuration::from_secs(5)));
        assert_eq!(
            slow.to_string(),
            "fault 1, made-up on unit 1: injected at 2027-01-15T08:00:10Z, nothing to undo, slow: recovered after 9s, past its bound of 5s"
        );
        assert!(slow.fails());
        assert!(
            !fixture
                .recovery(10, None, Some(SignedDuration::from_secs(9)))
                .fails()
        );
    }

    #[test]
    fn a_fault_with_an_undo_is_measured_from_the_undo() {
        let recovery = killed_at_10_running_at_15_and_claimed_at_19().recovery(10, Some(12), None);
        assert_eq!(
            recovery.to_string(),
            "fault 1, made-up on unit 1: injected at 2027-01-15T08:00:10Z, undone at 2027-01-15T08:00:12Z, recovered after 7s"
        );
    }

    #[test]
    fn a_fault_of_a_pair_is_measured_from_the_end_of_both() {
        let fixture = killed_at_10_running_at_15_and_claimed_at_19();
        let alone = fixture.recovery(10, None, Some(SignedDuration::from_secs(5)));
        assert!(alone.fails());
        let strike = Strike {
            pair_over: Some(at(16)),
            ..alone.strike
        };
        let paired =
            Recovery::measure(strike, fixture.store().sql().unwrap(), None, |_| false).unwrap();
        assert!(
            paired
                .to_string()
                .ends_with("nothing to undo, recovered after 3s from the end of both faults"),
            "{paired}"
        );
        assert!(!paired.fails());
    }

    #[test]
    fn a_unit_with_no_transition_after_the_undo_is_not_recovered_and_fails() {
        let fixture = Fixture::of(|tracker, _| {
            tracker.claim("lane-1", LONG_LEASE, at(9)).unwrap().unwrap();
        });
        let recovery = fixture.recovery(10, Some(12), None);
        assert!(recovery.to_string().contains("not recovered"), "{recovery}");
        assert!(recovery.fails());
    }

    #[test]
    fn a_renewed_lease_a_hand_back_and_a_unit_gone_stuck_are_no_recovery() {
        let fixture = Fixture::of(|tracker, unit| {
            tracker.claim("lane-1", LONG_LEASE, at(9)).unwrap().unwrap();
            tracker.renew(unit, 1, LONG_LEASE, at(13)).unwrap();
            tracker.release(unit, 1, "try again", at(14)).unwrap();
        });
        assert!(fixture.recovery(10, Some(12), None).fails());
        let stuck = Fixture::of(|tracker, unit| {
            tracker.claim("lane-1", LONG_LEASE, at(9)).unwrap().unwrap();
            tracker.escalate(unit, 1, "no way on", at(13)).unwrap();
        });
        assert!(stuck.recovery(10, Some(12), None).fails());
    }

    #[test]
    fn the_remote_being_back_is_no_recovery_if_another_unit_went_stuck() {
        let fixture = Fixture::of(|tracker, unit| {
            tracker.claim("lane-1", LONG_LEASE, at(9)).unwrap().unwrap();
            let other = tracker.add("Write b", "", "unit", at(10)).unwrap();
            tracker
                .claim("lane-2", LONG_LEASE, at(11))
                .unwrap()
                .unwrap();
            tracker.escalate(other, 1, "fetch failed", at(12)).unwrap();
            tracker.finish(unit, 1, "written", at(14)).unwrap();
        });
        let mut strike = fixture.recovery(10, Some(13), None).strike;
        strike.fault = REMOTE_AWAY;
        let recovery =
            Recovery::measure(strike, fixture.store().sql().unwrap(), None, |_| false).unwrap();
        assert!(recovery.fails(), "{recovery}");
        assert!(
            recovery
                .to_string()
                .contains("unit 2 is unexpectedly stuck"),
            "{recovery}"
        );
    }

    #[test]
    fn a_later_worker_failure_does_not_undo_a_remote_recovery() {
        let fixture = Fixture::of(|tracker, unit| {
            tracker
                .claim("lane-1", LONG_LEASE, at(13))
                .unwrap()
                .unwrap();
            tracker.escalate(unit, 1, "worker failed", at(15)).unwrap();
        });
        for (fault, removed) in [
            (REMOTE_AWAY, None),
            ("remote-rewound", Some(String::from("abc"))),
        ] {
            let mut strike = fixture
                .recovery(10, removed.is_none().then_some(12), None)
                .strike;
            strike.fault = fault;
            strike.rewound = removed.is_some().then(|| at(10));
            strike.removed = removed;
            let recovery =
                Recovery::measure(strike, fixture.store().sql().unwrap(), Some(at(14)), |_| {
                    false
                })
                .unwrap();
            assert!(
                !recovery.fails(),
                "count the claim before the later worker failure: {recovery}"
            );
        }
    }

    #[test]
    fn only_the_guard_naming_the_commit_removed_by_the_rewind_is_an_expected_stop() {
        for (cause, note, expected) in [
            (
                tracker::Cause::brings_back(),
                "dropped\nabc the landing",
                true,
            ),
            (
                tracker::Cause::brings_back(),
                "dropped\nabcdef another landing",
                false,
            ),
            (
                tracker::Cause::Unclassified,
                "other problem with abc",
                false,
            ),
        ] {
            let fixture = Fixture::of(|tracker, unit| {
                tracker.claim("lane-1", LONG_LEASE, at(9)).unwrap().unwrap();
                tracker
                    .escalate_with_cause(unit, 1, note, cause, at(13))
                    .unwrap();
            });
            let mut strike = fixture.recovery(10, None, None).strike;
            strike.fault = "remote-rewound";
            strike.removed = Some(String::from("abc"));
            strike.rewound = Some(at(10));
            let recovery =
                Recovery::measure(strike, fixture.store().sql().unwrap(), None, |commit| {
                    commit == "abc"
                })
                .unwrap();
            assert_eq!(!recovery.fails(), expected, "{recovery}");
            assert_eq!(
                recovery.to_string().contains("stuck as expected"),
                expected,
                "{recovery}"
            );
        }
    }

    #[test]
    fn a_unit_done_while_the_fault_stood_has_nothing_to_recover() {
        let fixture = Fixture::of(|tracker, unit| {
            tracker.claim("lane-1", LONG_LEASE, at(9)).unwrap().unwrap();
            tracker.finish(unit, 1, "written", at(11)).unwrap();
        });
        let recovery = fixture.recovery(10, Some(12), None);
        assert!(
            recovery.to_string().contains("done before the undo"),
            "{recovery}"
        );
        assert!(!recovery.fails());
    }
}
