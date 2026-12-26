#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use rusqlite::Connection;
use wf::{SignedDuration, Timestamp, Tracker, Value, json};

use super::share::{ENOUGH, LATEST, Record, Records, Share, now, takes};
use super::*;
use crate::handed_over::FINDINGS_STEP;
use crate::providers::tests::support::seeded;
use crate::{cargo_jobs, check};

const MINUTE_MS: i64 = 60_000;

pub struct Journal {
    pub dir: PathBuf,
    _made: Option<tempfile::TempDir>,
    pub store: Store,
    pub now: Timestamp,
}

pub type Step = (&'static str, Value, Value);

impl Journal {
    pub fn new() -> Journal {
        let made = tempfile::tempdir().unwrap();
        seeded::store_at(&made.path().join(wf::DATABASE_FILE));
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let kept = Journal::kept_in(made.path(), now);
        Journal {
            _made: Some(made),
            ..kept
        }
    }

    pub fn kept_in(dir: &Path, now: Timestamp) -> Journal {
        let path = dir.join(wf::DATABASE_FILE);
        Journal {
            dir: dir.to_owned(),
            _made: None,
            store: Store::open(&path, uuid::Uuid::from_u128(1)).unwrap(),
            now,
        }
    }

    pub fn conn(&self) -> &Connection {
        self.store.sql().unwrap()
    }

    pub fn taken(&mut self, number: i64) -> UnitId {
        self.now += SignedDuration::from_mins(1);
        let payload = json!({"repo": "o/r", "number": number});
        let new = wf::NewUnit {
            title: "Say hello",
            kind: crate::KIND,
            payload: Some(&payload),
            ..wf::NewUnit::default()
        };
        let mut tracker = Tracker::new(&mut self.store);
        let unit = tracker.add_unit(&new, self.now).unwrap();
        let claim = tracker
            .claim("lane", SignedDuration::from_hours(9), self.now)
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, unit);
        unit
    }

    pub fn steps(&mut self, unit: UnitId, steps: &[Step]) {
        for (kind, input, result) in steps {
            self.now += SignedDuration::from_mins(1);
            let at = self.now.as_millisecond();
            let sql = self.store.sql().unwrap();
            sql.execute(
                "INSERT INTO effect(unit, attempt, seq, kind, input, started_at)
                 SELECT ?1, 1, count(*), ?2, ?3, ?4 FROM effect WHERE unit = ?1",
                (unit.0, *kind, input.to_string(), at),
            )
            .unwrap();
            sql.execute(
                "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = last_insert_rowid()",
                (result.to_string(), at),
            )
            .unwrap();
        }
    }

    pub fn gets_stuck(&mut self, unit: UnitId) {
        self.now += SignedDuration::from_mins(1);
        Tracker::new(&mut self.store)
            .escalate(unit, 1, "gave up", self.now)
            .unwrap();
    }

    pub fn lands(&mut self, unit: UnitId, commit: &str) {
        let landed = json!({"commit": commit});
        self.steps(
            unit,
            &[(tracker::PULL_REQUEST_LANDED_STEP, landed, json!({}))],
        );
        self.now += SignedDuration::from_mins(1);
        let landed = format!("landed {commit}");
        Tracker::new(&mut self.store)
            .finish(unit, 1, &landed, self.now)
            .unwrap();
    }

    pub fn picks(&mut self, unit: UnitId, compared: &Compared) -> Picked {
        let picked = pick(self.conn(), unit, Some(compared)).unwrap().unwrap();
        self.steps(unit, &[picks(&picked)]);
        picked
    }

    pub fn works_and_sends_back_only_the_second_arm(&mut self, number: i64) -> Picked {
        let unit = self.taken(number);
        let compared = second(50).beside(ChosenTests::Off, unit).unwrap();
        let picked = self.picks(unit, &compared);
        if picked.arm == CURRENT {
            self.steps(unit, &[session(), gate("pass"), review("pass")]);
            self.lands(unit, &format!("{number:040x}"));
        } else {
            self.steps(unit, &[session(), gate("fail"), session(), gate("fail")]);
            self.gets_stuck(unit);
        }
        picked
    }

    pub fn records(&self, set: &SecondArm) -> Records {
        journal::records(self.conn(), set).unwrap()
    }
}

pub fn picks(picked: &Picked) -> Step {
    (
        lane::OBSERVE_STEP,
        json!({"name": OBSERVED}),
        json!({"observed": "value", "value": picked}),
    )
}

pub fn session() -> Step {
    (lane::SESSION_STEP, json!({}), json!({"said": "done"}))
}

pub fn gate(verdict: &str) -> Step {
    (
        lane::CHECK_STEP,
        json!({"name": check().name}),
        json!({"verdict": verdict}),
    )
}

pub fn review(reviewed: &str) -> Step {
    (lane::REVIEW_STEP, json!({}), json!({"reviewed": reviewed}))
}

pub fn second(share: u8) -> SecondArm {
    SecondArm {
        name: WITHOUT_RULES_AND_FIRST_INPUTS.to_owned(),
        share,
    }
}

fn read(name: Option<&str>, share: Option<&str>) -> Result<Option<SecondArm>, String> {
    SecondArm::read(|asked| {
        match asked {
            NAME => name,
            SHARE => share,
            _ => None,
        }
        .map(String::from)
    })
}

#[test]
fn a_second_arm_is_read_with_its_share_and_one_that_compares_nothing_is_refused() {
    let first = Some(WITHOUT_RULES_AND_FIRST_INPUTS);
    assert_eq!(read(None, None), Ok(None));
    assert_eq!(read(first, None), Ok(Some(second(50))));
    assert_eq!(read(first, Some("10")), Ok(Some(second(10))));
    for (name, share, says) in [
        (None, Some("50"), "is set without"),
        (Some("curent"), None, "Its arms: current, minimal"),
        (Some(CURRENT), None, "nothing would be compared"),
        (Some("current+plan-first"), None, "only a trial's factory"),
        (first, Some("9"), "from 10 to 90"),
        (first, Some("91"), "from 10 to 90"),
        (first, Some("half"), "from 10 to 90"),
    ] {
        let why = read(name, share).unwrap_err();
        assert!(why.contains(says), "{name:?} {share:?}: {why}");
    }
}

#[test]
fn the_first_second_arm_gives_no_rules_and_no_inputs_and_keeps_the_jobs_and_checks() {
    let current = arm::named(None).unwrap();
    let second = arm::named(Some(WITHOUT_RULES_AND_FIRST_INPUTS.to_owned())).unwrap();
    assert_eq!(second.rules.text(), "");
    assert_eq!(second.jobs, cargo_jobs());
    assert_eq!(
        current.parts_that_differ(&second),
        ["first inputs", "ground rules"]
    );
}

#[test]
fn units_are_split_by_the_share_and_the_two_comparisons_share_no_unit() {
    for share in [10, 25, 50, 90] {
        let taken = (1..=200).filter(|place| takes(share, *place)).count();
        assert_eq!(taken, usize::from(share) * 2);
    }
    let compared = |chosen_tests: ChosenTests| -> Vec<(i64, bool)> {
        (1..=400)
            .filter_map(|unit| {
                let Compared { second, place } = second(50).beside(chosen_tests, UnitId(unit))?;
                Some((unit, takes(second.share, place)))
            })
            .collect()
    };
    let beside_the_trial = compared(ChosenTests::EverySecondUnit);
    let trial = ChosenTests::EverySecondUnit;
    assert!(
        beside_the_trial
            .iter()
            .all(|(unit, _)| trial.of(UnitId(*unit)).is_whole()),
        "a unit is part of one comparison"
    );
    let left_to_the_trial = (1..=400)
        .map(UnitId)
        .filter(|unit| trial.of(*unit).is_whole())
        .filter(|unit| second(50).beside(trial, *unit).is_none())
        .count();
    assert_eq!(
        left_to_the_trial, 100,
        "leave the chosen tests units checked whole to be compared with"
    );
    for units in [
        beside_the_trial,
        compared(ChosenTests::Off),
        compared(ChosenTests::EveryUnit),
    ] {
        let taken = units.iter().filter(|(_, second)| *second).count();
        assert_eq!(taken * 2, units.len());
    }
}

pub fn record(finished: usize, clean: usize) -> Record {
    Record { finished, clean }
}

#[test]
fn the_share_moves_by_whole_standard_errors_and_stays_with_too_few_units() {
    let few = record(ENOUGH - 1, 0);
    let all = record(ENOUGH, ENOUGH);
    for records in [
        Records::default(),
        Records {
            current: all,
            second: few,
        },
        Records {
            current: few,
            second: all,
        },
    ] {
        let stays = Share {
            percent: 30,
            enough_to_tell: false,
        };
        assert_eq!(now(30, records), stays);
    }
    for (current, second, percent) in [
        (all, all, 50),
        (record(10, 0), record(10, 0), 50),
        (record(10, 6), record(10, 5), 50),
        (record(20, 10), record(20, 14), 60),
        (record(20, 14), record(20, 10), 40),
        (record(40, 40), record(40, 0), LEAST),
        (record(40, 0), record(40, 40), MOST),
    ] {
        let moved = Share {
            percent,
            enough_to_tell: true,
        };
        assert_eq!(now(50, Records { current, second }), moved);
    }
}

#[test]
fn the_share_moves_away_from_an_arm_sent_back_every_time_and_never_reaches_none() {
    let mut journal = Journal::new();
    let picked: Vec<Picked> = (1..=160)
        .map(|number| journal.works_and_sends_back_only_the_second_arm(number))
        .collect();
    let shares: Vec<u8> = picked.iter().map(|pick| pick.share).collect();
    assert_eq!(shares[..2 * ENOUGH], [50; 2 * ENOUGH], "too few to tell");
    assert!(shares.is_sorted_by(|one, next| one >= next), "{shares:?}");
    assert_eq!(shares.last(), Some(&LEAST));
    let of_the_last_hundred = picked[60..]
        .iter()
        .filter(|pick| pick.arm != CURRENT)
        .count();
    assert_eq!(of_the_last_hundred, usize::from(LEAST));
}

#[test]
fn setting_the_share_anew_starts_its_count_anew_and_old_units_drop_out_of_it() {
    let mut journal = Journal::new();
    for number in 1..=4 {
        let unit = journal.taken(number);
        let compared = second(50).beside(ChosenTests::Off, unit).unwrap();
        journal.picks(unit, &compared);
        journal.gets_stuck(unit);
    }
    let two = record(2, 0);
    let both = Records {
        current: two,
        second: two,
    };
    assert_eq!(journal.records(&second(50)), both);
    assert_eq!(journal.records(&second(20)), Records::default());

    let worked = journal::worked(journal.conn()).unwrap();
    let many: Vec<journal::Worked> = (0..LATEST).flat_map(|_| worked.clone()).collect();
    let latest = journal::records_since_set(&many, &second(50));
    assert_eq!(latest.current.finished, LATEST);
}

#[test]
fn only_a_failure_another_session_had_to_answer_counts_as_sent_back() {
    let findings = || (FINDINGS_STEP, json!({}), json!("### The check failed"));
    for (steps, sent_back) in [
        (vec![session(), gate("pass"), review("pass")], false),
        (vec![session(), gate("fail"), review("pass")], false),
        (vec![session(), gate("no_verdict"), session()], false),
        (vec![session(), gate("fail"), session()], true),
        (vec![session(), gate("pass"), review("fix")], true),
        (vec![session(), gate("pass"), findings()], true),
    ] {
        let mut journal = Journal::new();
        let unit = journal.taken(1);
        let compared = second(50).beside(ChosenTests::Off, unit).unwrap();
        journal.picks(unit, &compared);
        journal.steps(unit, &steps);
        journal.lands(unit, &"a".repeat(40));
        let [worked] = &journal::worked(journal.conn()).unwrap()[..] else {
            unreachable!("one unit was picked for")
        };
        assert_eq!(worked.sent_back, sent_back, "{steps:?}");
        assert_eq!(worked.is_clean(), !sent_back);
        assert!(worked.landed_at().unwrap() - worked.first_taken_at.unwrap() >= MINUTE_MS);
    }
}

#[test]
fn an_attempt_that_began_without_a_pick_replays_without_one_and_a_pick_outlives_the_setting() {
    let mut journal = Journal::new();
    let gathered = || ("gather", json!({"name": "assignment.json"}), json!({}));
    let began =
        |journal: &Journal, unit, attempt| journal::began(journal.conn(), unit, attempt).unwrap();
    let without = journal.taken(1);
    assert!(began(&journal, without, 1).picks(true));
    assert!(!began(&journal, without, 1).picks(false));
    journal.steps(without, &[gathered()]);
    assert!(!began(&journal, without, 1).picks(true));
    assert!(
        began(&journal, without, 2).picks(true),
        "no session has worked it"
    );
    journal.steps(without, &[session()]);
    assert!(!began(&journal, without, 2).picks(true));

    let with = journal.taken(2);
    let compared = second(50).beside(ChosenTests::Off, with).unwrap();
    let first = journal.picks(with, &compared);
    journal.steps(with, &[gathered(), session()]);
    for (attempt, compares) in [(1, false), (2, false), (2, true)] {
        assert!(began(&journal, with, attempt).picks(compares));
    }
    let other = second(90).beside(ChosenTests::Off, with).unwrap();
    for compared in [None, Some(&compared), Some(&other)] {
        assert_eq!(
            pick(journal.conn(), with, compared).unwrap(),
            Some(first.clone())
        );
    }
}
