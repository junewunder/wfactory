use std::fmt;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, params};

#[derive(Debug, Clone, Copy)]
pub struct Stood {
    pub injected: Timestamp,
    pub undone: Option<Timestamp>,
}

impl Stood {
    fn over(&self) -> Timestamp {
        self.undone.unwrap_or(self.injected)
    }
}

#[derive(Debug, Clone)]
pub struct Strike {
    pub number: usize,
    pub fault: &'static str,
    pub unit: i64,
    pub bound: Option<SignedDuration>,
    pub stood: Option<Stood>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    After(SignedDuration),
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
        | Event::Land => true,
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
        | Event::Note => false,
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
        if at < over && matches!(event, Event::Finish | Event::Land) {
            return Ok(Moved::DoneBeforeItWasOver);
        }
    }
    Ok(Moved::NotAgain)
}

impl Recovery {
    pub fn measure(strike: Strike, store: &Connection) -> anyhow::Result<Recovery> {
        let measured = match strike.stood {
            Some(stood) => Some((stood, next_move(store, strike.unit, stood.over())?)),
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
            Some((_, Moved::After(took))) => self.past_its_bound(took).is_some(),
            Some((_, Moved::NotAgain)) => true,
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
            ..
        } = self.strike;
        write!(f, "fault {number}, {fault} on unit {unit}: ")?;
        let Some((stood, moved)) = self.measured else {
            return write!(f, "never injected");
        };
        write!(f, "injected at {}, ", stood.injected)?;
        match stood.undone {
            Some(undone) => write!(f, "undone at {undone}, ")?,
            None => write!(f, "nothing to undo, ")?,
        }
        match moved {
            Moved::After(took) => match self.past_its_bound(took) {
                Some(bound) => write!(
                    f,
                    "slow: recovered after {took:#}, past its bound of {bound:#}"
                ),
                None => write!(f, "recovered after {took:#}"),
            },
            Moved::DoneBeforeItWasOver => {
                write!(f, "nothing to recover: the unit was done before the undo")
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
                number: 1,
                fault: "made-up",
                unit: 1,
                bound,
                stood: Some(Stood {
                    injected: at(injected),
                    undone: undone.map(at),
                }),
            };
            Recovery::measure(strike, self.store().sql().unwrap()).unwrap()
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
