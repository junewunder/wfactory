use std::fmt;

use anyhow::{Context, ensure};
use lane::StepTag;
use rusqlite::{Connection, OptionalExtension, params};
use tracker::UnitId;

use crate::fault::Fault;
use crate::pairs::Candidates;
use crate::random::Random;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepOpen {
    pub unit: i64,
    pub step: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Effect {
    pub tag: StepTag,
    pub holder: Option<String>,
    pub submitted: bool,
}

impl StepOpen {
    pub fn find(&self, store: &Connection) -> rusqlite::Result<Option<Effect>> {
        store
            .query_row(
                "SELECT effect.attempt, effect.seq, unit.holder, submission.effect IS NOT NULL
                 FROM effect JOIN unit ON unit.id = effect.unit AND unit.attempt = effect.attempt
                 LEFT JOIN submission ON submission.effect = effect.id
                 WHERE unit.id = ?1 AND effect.kind = ?2 AND effect.ended_at IS NULL
                   AND unit.state IN ('claimed', 'landing')
                 ORDER BY effect.seq DESC LIMIT 1",
                params![self.unit, self.step],
                |row| {
                    Ok(Effect {
                        tag: StepTag {
                            unit: UnitId(self.unit),
                            attempt: row.get(0)?,
                            seq: row.get(1)?,
                        },
                        holder: row.get(2)?,
                        submitted: row.get(3)?,
                    })
                },
            )
            .optional()
    }
}

impl fmt::Display for StepOpen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unit {} has its {} step open", self.unit, self.step)
    }
}

#[derive(Debug, Clone)]
pub struct Planned {
    pub fault: Fault,
    pub trigger: StepOpen,
}

impl fmt::Display for Planned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} once {}", self.stands(), self.trigger)
    }
}

impl Planned {
    fn stands(&self) -> String {
        let name = self.fault.name;
        self.fault.undo.map_or_else(
            || name.to_owned(),
            |undo| format!("{name} for {:?}", undo.after),
        )
    }

    pub fn on(unit: i64, fault: Fault, random: &mut Random) -> anyhow::Result<Planned> {
        let step = random
            .pick(fault.while_open)
            .with_context(|| format!("the fault {} names no step", fault.name))?;
        Ok(Planned {
            fault,
            trigger: StepOpen { unit, step },
        })
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub first: Planned,
    pub second: Option<Planned>,
}

impl Entry {
    pub fn shares_its_step(&self) -> bool {
        let Entry { first, second } = self;
        second.as_ref().is_some_and(|second| {
            first.trigger == second.trigger
                && first
                    .fault
                    .steps_shared_with(&second.fault)
                    .contains(&first.trigger.step)
        })
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Entry { first, second } = self;
        write!(f, "{first}")?;
        match (second, first.fault.undo) {
            (None, _) => Ok(()),
            (Some(second), _) if self.shares_its_step() => {
                write!(f, ", and in the same look {}", second.stands())
            }
            (Some(second), Some(_)) => write!(f, ", and before its undo {second}"),
            (Some(second), None) => {
                write!(f, ", and within {:?} {second}", first.fault.active_for())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Half {
    First,
    Second,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Number {
    pub entry: usize,
    pub half: Option<Half>,
}

impl Number {
    pub fn alone(entry: usize) -> Number {
        Number { entry, half: None }
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let half = match self.half {
            None => "",
            Some(Half::First) => "a",
            Some(Half::Second) => "b",
        };
        write!(f, "{}{half}", self.entry)
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    seed: u64,
    pub entries: Vec<Entry>,
}

fn struck_by(entries: usize, units: &[i64], random: &mut Random) -> Vec<i64> {
    let mut units = units.to_vec();
    random.shuffle(&mut units);
    let mut struck: Vec<i64> = units.into_iter().cycle().take(entries).collect();
    struck.sort_unstable();
    struck
}

impl Plan {
    pub fn draw(seed: u64, faults: &[Fault], units: &[i64]) -> anyhow::Result<Plan> {
        let mut random = Random::from_seed(seed);
        let mut faults = faults.to_vec();
        random.shuffle(&mut faults);
        let struck = struck_by(faults.len(), units, &mut random);
        let entries = faults
            .into_iter()
            .enumerate()
            .map(|(at, fault)| {
                let unit = *struck
                    .get(at)
                    .context("no unit is left for a fault to strike")?;
                Ok(Entry {
                    first: Planned::on(unit, fault, &mut random)?,
                    second: None,
                })
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Plan { seed, entries })
    }

    pub fn draw_pairs(
        seed: u64,
        pairs: usize,
        candidates: Candidates,
        units: &[i64],
    ) -> anyhow::Result<Plan> {
        let mut random = Random::from_seed(seed);
        let struck = struck_by(pairs, units, &mut random);
        ensure!(
            struck.len() == pairs,
            "no unit is left for a pair of faults to strike"
        );
        let entries = candidates.draw(&mut random, units, &struck)?;
        Ok(Plan { seed, entries })
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(entry) = self.entries.first() else {
            return Ok(());
        };
        let (what, turns) = match entry.second {
            None => ("faults", "one at a time"),
            Some(_) => ("pairs of faults", "one pair at a time"),
        };
        writeln!(f, "{what} planned from seed {}, {turns}:", self.seed)?;
        for (at, entry) in self.entries.iter().enumerate() {
            writeln!(f, "  {}. {entry}", at + 1)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use super::*;
    use crate::fault::{Inject, Injection, Reach, Undo};

    const fn made_up(name: &'static str) -> Fault {
        Fault {
            name,
            reach: Reach::ItsUnit,
            while_open: &["session", "check", "push"],
            record: "",
            inject: Inject::Do(|_| Ok(Injection::Done)),
            undo: Some(Undo {
                after: Duration::from_secs(2),
                does: |_| Ok(()),
            }),
        }
    }

    static MADE_UP: [Fault; 5] = [
        made_up("draught"),
        made_up("flood"),
        made_up("frost"),
        made_up("mice"),
        made_up("rust"),
    ];

    fn drawn(seed: u64) -> String {
        Plan::draw(seed, &MADE_UP, &[1, 2, 3, 4, 5])
            .unwrap()
            .to_string()
    }

    #[test]
    fn one_seed_and_fault_list_always_print_the_same_plan_and_a_hundred_seeds_print_many() {
        for seed in 0..100 {
            assert_eq!(drawn(seed), drawn(seed));
        }
        let plans: BTreeSet<String> = (0..100).map(drawn).collect();
        assert!(plans.len() > 90, "only {} differ", plans.len());
    }

    #[test]
    fn a_seed_printed_by_an_older_build_still_draws_the_plan_it_drew_then() {
        assert_eq!(
            drawn(7),
            "faults planned from seed 7, one at a time:\n  \
             1. mice for 2s once unit 1 has its session step open\n  \
             2. rust for 2s once unit 2 has its check step open\n  \
             3. frost for 2s once unit 3 has its session step open\n  \
             4. draught for 2s once unit 4 has its push step open\n  \
             5. flood for 2s once unit 5 has its push step open\n"
        );
    }

    #[test]
    fn faults_with_no_unit_to_strike_are_refused() {
        assert!(Plan::draw(7, &[MADE_UP[0]], &[]).is_err());
        assert!(Plan::draw(7, &[], &[]).unwrap().entries.is_empty());
    }

    const CHECK_OF_UNIT_3: StepOpen = StepOpen {
        unit: 3,
        step: "check",
    };

    fn is_met(trigger: StepOpen, store: &Connection) -> bool {
        trigger.find(store).unwrap().is_some()
    }

    fn store_with_the_check_of_unit_3_open(dir: &std::path::Path) -> store::Store {
        let store = store::Store::open(&dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        store
            .sql()
            .unwrap()
            .execute_batch(
                "INSERT INTO unit (id, title, state, attempt, holder, lease_until, created_at)
                 VALUES (3, 'Paint the door', 'claimed', 2, 'lane-1', 9000, 1);
                 INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (3, 2, 0, 'session', '{}', 1), (3, 2, 1, 'check', '{}', 3);
                 UPDATE effect SET result = '{}', ended_at = 2 WHERE kind = 'session';",
            )
            .unwrap();
        store
    }

    #[test]
    fn a_trigger_is_met_only_while_its_units_step_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_the_check_of_unit_3_open(dir.path());
        let sql = store.sql().unwrap();
        let met = |unit, step| is_met(StepOpen { unit, step }, sql);
        assert!(is_met(CHECK_OF_UNIT_3, sql));
        assert!(!met(3, "session"), "that step has ended");
        assert!(!met(2, "check"), "that is another unit");
        sql.execute(
            "UPDATE effect SET result = '{}', ended_at = 4 WHERE kind = 'check'",
            [],
        )
        .unwrap();
        assert!(!is_met(CHECK_OF_UNIT_3, sql));
    }

    #[test]
    fn a_step_left_open_by_an_attempt_that_is_over_meets_no_trigger() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_the_check_of_unit_3_open(dir.path());
        let sql = store.sql().unwrap();
        sql.execute_batch(
            "UPDATE unit SET state = 'queued', holder = NULL, lease_until = NULL WHERE id = 3",
        )
        .unwrap();
        assert!(!is_met(CHECK_OF_UNIT_3, sql));
        sql.execute_batch(
            "UPDATE unit SET state = 'claimed', attempt = 3, holder = 'lane-2', lease_until = 9000 WHERE id = 3",
        )
        .unwrap();
        assert!(!is_met(CHECK_OF_UNIT_3, sql));
    }
}
