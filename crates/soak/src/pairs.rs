use std::fmt;
use std::time::Duration;

use anyhow::ensure;
use jiff::Timestamp;

use crate::breach::Breach;
use crate::fault::{Fault, Inject};
use crate::plan::{Entry, Planned, StepOpen};
use crate::random::Random;
use crate::recovery::{Recovery, Stood, Strike, last_before};
use crate::settled::SETTLE;

#[derive(Debug, Clone)]
pub struct Candidates(Vec<[Fault; 2]>);

impl Candidates {
    pub fn among(faults: &[Fault]) -> anyhow::Result<Candidates> {
        let mut pairs = Vec::new();
        for (at, one) in faults.iter().enumerate() {
            for two in &faults[at + 1..] {
                if one.pairs_with(two)? {
                    pairs.push([*one, *two]);
                }
            }
        }
        ensure!(
            !pairs.is_empty(),
            "--pairs found no two faults to pair: name two different ones in --faults that no never_paired_with in soak/faults keeps apart"
        );
        Ok(Candidates(pairs))
    }

    fn longest(&self) -> Duration {
        self.0
            .iter()
            .map(|pair| pair.iter().map(Fault::active_for).sum::<Duration>())
            .max()
            .unwrap_or_default()
            + SETTLE
    }

    pub fn refuse_more_than_fit(&self, pairs: usize, bound: Duration) -> anyhow::Result<()> {
        let each = self.longest();
        let cap = bound.as_nanos() / each.as_nanos();
        ensure!(
            pairs as u128 <= cap,
            "--pairs {pairs} is past the cap of {cap} for --for {bound:?}, as a pair of these faults may take {each:?} with the time to recover: give a longer --for, or name faults that stand for less time, or ask for fewer pairs"
        );
        Ok(())
    }

    pub fn draw(
        mut self,
        random: &mut Random,
        units: &[i64],
        struck: &[i64],
    ) -> anyhow::Result<Vec<Entry>> {
        random.shuffle(&mut self.0);
        self.0
            .iter()
            .cycle()
            .zip(struck)
            .map(|(pair, unit)| {
                let mut pair = *pair;
                random.shuffle(&mut pair);
                let [first, second] = pair;
                let shared = first.steps_shared_with(&second);
                let (first, second) = match random.pick(&shared) {
                    Some(step) => {
                        let (first, second) = kill_first(first, second);
                        let trigger = StepOpen { unit: *unit, step };
                        let at_once = |fault| Planned { fault, trigger };
                        (at_once(first), at_once(second))
                    }
                    None => (
                        Planned::on(*unit, first, random)?,
                        Planned::on(beside(*unit, units), second, random)?,
                    ),
                };
                Ok(Entry {
                    first,
                    second: Some(second),
                })
            })
            .collect()
    }
}

fn kill_first(one: Fault, two: Fault) -> (Fault, Fault) {
    match (one.inject, two.inject) {
        (Inject::Do(_) | Inject::OnDisk { .. }, Inject::Kill(_)) => (two, one),
        _ => (one, two),
    }
}

fn beside(unit: i64, units: &[i64]) -> i64 {
    let next = units.iter().filter(|other| **other > unit).min();
    let before = units.iter().filter(|other| **other < unit).max();
    next.or(before).copied().unwrap_or(unit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overlap {
    pub from: Timestamp,
    pub to: Timestamp,
}

pub fn overlap(first: &Stood, second: &Stood) -> anyhow::Result<Option<Overlap>> {
    let from = first.injected.max(second.injected);
    let to = first.active_until()?.min(second.active_until()?);
    Ok((from < to).then_some(Overlap { from, to }))
}

#[derive(Debug)]
pub struct PairResult {
    name: String,
    met: Met,
    failed: Vec<String>,
}

#[derive(Debug)]
enum Met {
    Both(Overlap),
    NeverBoth,
    OnlyOne { missed: String },
    Neither,
}

impl PairResult {
    pub fn of_each(
        recoveries: &[Recovery],
        breaches: &[Breach],
    ) -> anyhow::Result<Vec<PairResult>> {
        recoveries
            .chunk_by(|one, two| one.strike().number.entry == two.strike().number.entry)
            .filter_map(|entry| match entry {
                [first, second] => Some(PairResult::of(first, second, recoveries, breaches)),
                _ => None,
            })
            .collect()
    }

    fn of(
        first: &Recovery,
        second: &Recovery,
        recoveries: &[Recovery],
        breaches: &[Breach],
    ) -> anyhow::Result<PairResult> {
        let (one, two) = (first.strike(), second.strike());
        let missed = |strike: &Strike| Met::OnlyOne {
            missed: format!("fault {}, {}", strike.number, strike.fault),
        };
        let met = match (&one.stood, &two.stood) {
            (Some(stood), Some(other)) => overlap(stood, other)?.map_or(Met::NeverBoth, Met::Both),
            (Some(_), None) => missed(two),
            (None, Some(_)) => missed(one),
            (None, None) => Met::Neither,
        };
        let slow = [first, second]
            .into_iter()
            .filter(|recovery| recovery.fails())
            .map(ToString::to_string);
        let began = [one, two]
            .into_iter()
            .filter_map(|strike| Some(strike.stood?.injected))
            .min();
        let broken = breaches
            .iter()
            .filter(|breach| match (breach.unit, began) {
                (_, None) => false,
                (Some(unit), Some(_)) => last_before(recoveries, unit, breach.at)
                    .is_some_and(|(strike, _)| strike.number.entry == one.number.entry),
                (None, Some(began)) => breach.at.is_none_or(|at| began <= at),
            })
            .map(ToString::to_string);
        Ok(PairResult {
            name: format!(
                "pair {}, {} with {}",
                one.number.entry, one.fault, two.fault
            ),
            met,
            failed: slow.chain(broken).collect(),
        })
    }
}

impl fmt::Display for PairResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.name)?;
        match &self.met {
            Met::Both(Overlap { from, to }) => write!(f, "both active from {from} to {to}")?,
            Met::NeverBoth => write!(f, "never both active at once")?,
            Met::OnlyOne { missed } => {
                write!(f, "never both active, as {missed}, was never injected")?;
            }
            Met::Neither => return write!(f, "neither was injected, so nothing was checked"),
        }
        if self.failed.is_empty() {
            write!(f, "; the run's checks passed")
        } else {
            write!(
                f,
                "; the run's checks failed:\n    {}",
                self.failed.join("\n    ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::fault::{FAULTS, Injection, Reach, Undo, named};
    use crate::plan::{Half, Number, Plan};

    const fn made_up(name: &'static str, record: &'static str) -> Fault {
        Fault {
            name,
            reach: Reach::ItsUnit,
            while_open: &["session", "check"],
            record,
            inject: Inject::Do(|_| Ok(Injection::Done)),
            undo: Some(Undo {
                after: Duration::from_secs(2),
                does: |_| Ok(()),
            }),
        }
    }

    static MADE_UP: [Fault; 4] = [
        made_up("draught", ""),
        made_up("flood", "never_paired_with = [\"mice\"]"),
        made_up("frost", ""),
        made_up("mice", ""),
    ];

    fn drawn(seed: u64, pairs: usize, faults: &[Fault]) -> Plan {
        drawn_from(&Candidates::among(faults).unwrap(), seed, pairs)
    }

    fn drawn_from(candidates: &Candidates, seed: u64, pairs: usize) -> Plan {
        Plan::draw_pairs(seed, pairs, candidates.clone(), &[1, 2, 3, 4, 5]).unwrap()
    }

    fn names(plan: &Plan) -> Vec<[&'static str; 2]> {
        plan.entries
            .iter()
            .map(|entry| {
                [
                    entry.first.fault.name,
                    entry.second.as_ref().unwrap().fault.name,
                ]
            })
            .collect()
    }

    #[test]
    fn one_seed_fault_list_and_count_always_print_the_same_pairs_and_none_holds_one_fault_twice() {
        let twice = [&MADE_UP[..], &MADE_UP[..]].concat();
        let mut plans = BTreeSet::new();
        for seed in 0..100 {
            let plan = drawn(seed, 6, &twice);
            assert_eq!(plan.to_string(), drawn(seed, 6, &twice).to_string());
            assert_eq!(plan.entries.len(), 6);
            for [first, second] in names(&plan) {
                assert_ne!(first, second, "{plan}");
            }
            plans.insert(plan.to_string());
        }
        assert!(plans.len() > 90, "only {} differ", plans.len());
    }

    #[test]
    fn a_seed_printed_by_an_older_build_still_draws_the_pairs_it_drew_then() {
        let faults = ["store-locked", "kill-lane@session", "kill-lander@push"]
            .map(|name| named(name).unwrap());
        assert_eq!(
            drawn(7, 3, &faults).to_string(),
            "pairs of faults planned from seed 7, one pair at a time:\n  \
             1. kill-lander once unit 3 has its push step open, and within 5s kill-lane once unit 4 has its session step open\n  \
             2. kill-lane once unit 4 has its session step open, and in the same look store-locked for 40s\n  \
             3. kill-lander once unit 5 has its push step open, and in the same look store-locked for 40s\n"
        );
    }

    #[test]
    fn a_pair_a_record_excludes_is_never_drawn_in_a_thousand_seeds_and_every_other_pair_is() {
        let mut met = BTreeSet::new();
        let candidates = Candidates::among(&MADE_UP).unwrap();
        for seed in 0..1000 {
            for mut pair in names(&drawn_from(&candidates, seed, 3)) {
                pair.sort_unstable();
                met.insert(pair);
            }
        }
        assert_eq!(
            met,
            BTreeSet::from([
                ["draught", "flood"],
                ["draught", "frost"],
                ["draught", "mice"],
                ["flood", "frost"],
                ["frost", "mice"],
            ])
        );
    }

    #[test]
    fn the_rigs_own_exclusions_hold_over_a_thousand_seeds_whichever_of_the_two_records_names_them()
    {
        let excluded: BTreeSet<[String; 2]> = FAULTS
            .iter()
            .flat_map(|fault| {
                let record: toml::Table = toml::from_str(fault.record).unwrap();
                let others = record.get("never_paired_with").cloned();
                let others: Vec<String> =
                    others.map_or_else(Vec::new, |others| others.try_into().unwrap());
                others.into_iter().flat_map(|other| {
                    let name = fault.name.to_owned();
                    [[name.clone(), other.clone()], [other, name]]
                })
            })
            .collect();
        for known in [
            ["store-locked", "store-moved"],
            ["lock-left", "tree-deleted"],
            ["remote-away", "remote-rewound"],
        ] {
            assert!(excluded.contains(&known.map(str::to_owned)), "{known:?}");
        }
        let candidates = Candidates::among(FAULTS).unwrap();
        for seed in 0..1000 {
            for pair in names(&drawn_from(&candidates, seed, 5)) {
                assert!(
                    !excluded.contains(&pair.map(str::to_owned)),
                    "seed {seed}: {pair:?}"
                );
            }
        }
    }

    #[test]
    fn a_kill_that_shares_its_step_strikes_before_a_fault_that_could_end_or_prevent_its_target() {
        let candidates = Candidates::among(FAULTS).unwrap();
        let mut met = BTreeSet::new();
        for seed in 0..1000 {
            for entry in drawn_from(&candidates, seed, 5).entries {
                if !entry.shares_its_step() {
                    continue;
                }
                let second = entry.second.unwrap().fault;
                let kills = [entry.first.fault, second]
                    .map(|fault| matches!(fault.inject, Inject::Kill(_)));
                assert_ne!(
                    kills,
                    [false, true],
                    "seed {seed}: {} strikes before {}",
                    entry.first.fault.name,
                    second.name
                );
                met.insert([entry.first.fault.name, second.name]);
            }
        }
        for flag in [
            "store-locked",
            "store-moved",
            "starts-refused",
            "worker-fails",
        ] {
            assert!(met.contains(&["kill-session-job", flag]), "{flag}: {met:?}");
        }
    }

    #[test]
    fn faults_that_leave_nothing_to_pair_are_refused() {
        for faults in [
            &MADE_UP[..1],
            &[MADE_UP[0], MADE_UP[0]],
            &[MADE_UP[1], MADE_UP[3]],
        ] {
            let refused = Candidates::among(faults).unwrap_err().to_string();
            assert!(refused.contains("name two different ones"), "{refused}");
        }
        let candidates = Candidates::among(&MADE_UP).unwrap();
        assert!(Plan::draw_pairs(7, 1, candidates, &[]).is_err());
    }

    #[test]
    fn the_cap_is_how_many_of_the_longest_pair_fit_in_the_run_with_time_to_recover() {
        let candidates = Candidates::among(&MADE_UP).unwrap();
        let fits =
            |pairs, seconds| candidates.refuse_more_than_fit(pairs, Duration::from_secs(seconds));
        assert!(fits(3, 42).is_ok());
        let refused = fits(4, 42).unwrap_err().to_string();
        assert!(
            refused.contains("--pairs 4 is past the cap of 3 for --for 42s"),
            "{refused}"
        );
        assert!(
            fits(1, 13)
                .unwrap_err()
                .to_string()
                .contains("the cap of 0")
        );
    }

    #[test]
    fn faults_with_no_step_in_common_strike_neighbouring_units_and_others_the_same_unit() {
        let apart = ["stalled-worker", "kill-lander@push"].map(|name| named(name).unwrap());
        let together = ["store-locked", "kill-lander@push"].map(|name| named(name).unwrap());
        for seed in 0..50 {
            for entry in drawn(seed, 5, &apart).entries {
                let second = entry.second.unwrap();
                assert_eq!(entry.first.trigger.unit.abs_diff(second.trigger.unit), 1);
                assert_ne!(entry.first.trigger.step, second.trigger.step);
            }
            for entry in drawn(seed, 5, &together).entries {
                assert_eq!(entry.first.trigger, entry.second.unwrap().trigger);
                assert_eq!(entry.first.trigger.step, "push");
            }
        }
        assert_eq!(
            [beside(3, &[3]), beside(1, &[1, 4]), beside(4, &[1, 4])],
            [3, 4, 1]
        );
    }

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn stood(injected: i64, undone: Option<i64>) -> Stood {
        Stood {
            injected: at(injected),
            undone: undone.map(at),
        }
    }

    #[test]
    fn two_faults_overlap_only_while_neither_is_undone_or_a_kill_is_recent() {
        let seconds = |first, second| {
            overlap(&first, &second).unwrap().map(|both| {
                (
                    both.from.as_second() - at(0).as_second(),
                    both.to.as_second() - at(0).as_second(),
                )
            })
        };
        assert_eq!(seconds(stood(0, Some(4)), stood(1, Some(9))), Some((1, 4)));
        assert_eq!(seconds(stood(0, Some(4)), stood(1, Some(2))), Some((1, 2)));
        assert_eq!(seconds(stood(0, None), stood(3, Some(9))), Some((3, 5)));
        assert_eq!(seconds(stood(0, Some(4)), stood(4, Some(9))), None);
        assert_eq!(seconds(stood(0, Some(4)), stood(6, None)), None);
        assert_eq!(seconds(stood(0, None), stood(5, None)), None);
    }

    fn recovery(entry: usize, half: Half, unit: i64, stood: Option<Stood>) -> Recovery {
        let dir = tempfile::tempdir().unwrap();
        let store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor)
             VALUES ('unit', 1, ?1, 'queued', 'claim', 'claimed', 'lane-1')",
            [at(100).as_millisecond()],
        )
        .unwrap();
        let strike = Strike {
            number: Number {
                entry,
                half: Some(half),
            },
            fault: match half {
                Half::First => "flood",
                Half::Second => "frost",
            },
            unit,
            removed: None,
            rewound: None,
            bound: None,
            stood,
            pair_over: None,
        };
        Recovery::measure(strike, sql, None, |_| false).unwrap()
    }

    fn breach(said: &str, unit: Option<i64>, second: Option<i64>) -> Breach {
        Breach {
            title: "Made up",
            said: said.to_owned(),
            unit,
            at: second.map(at),
        }
    }

    #[test]
    fn each_pair_says_when_both_were_active_and_which_of_the_runs_checks_failed_on_it() {
        let recoveries = [
            recovery(1, Half::First, 1, Some(stood(0, Some(4)))),
            recovery(1, Half::Second, 1, Some(stood(1, None))),
            recovery(2, Half::First, 1, Some(stood(20, Some(24)))),
            recovery(2, Half::Second, 1, Some(stood(21, Some(25)))),
            recovery(3, Half::First, 2, Some(stood(40, None))),
            recovery(3, Half::Second, 3, None),
            recovery(4, Half::First, 1, None),
            recovery(4, Half::Second, 1, None),
        ];
        let said = |breaches: &[Breach]| -> Vec<String> {
            PairResult::of_each(&recoveries, breaches)
                .unwrap()
                .iter()
                .map(ToString::to_string)
                .collect()
        };
        let sound = said(&[]);
        assert_eq!(
            sound[..2],
            [
                "pair 1, flood with frost: both active from 2027-01-15T08:00:01Z to 2027-01-15T08:00:04Z; the run's checks passed",
                "pair 2, flood with frost: both active from 2027-01-15T08:00:21Z to 2027-01-15T08:00:24Z; the run's checks passed",
            ]
        );
        assert!(
            sound[2].starts_with("pair 3, flood with frost: never both active, as fault 3b, frost, was never injected; the run's checks failed:\n    fault 3a, flood on unit 2: ")
                && sound[2].contains("not recovered"),
            "{sound:?}"
        );
        assert_eq!(
            sound[3],
            "pair 4, flood with frost: neither was injected, so nothing was checked"
        );
        let failed = |breaches: &[Breach]| -> Vec<bool> {
            said(breaches)
                .iter()
                .map(|line| line.contains("two holders"))
                .collect()
        };
        for (breach, on) in [
            (
                breach("two holders", Some(1), Some(10)),
                [true, false, false, false],
            ),
            (
                breach("two holders", Some(1), Some(30)),
                [false, true, false, false],
            ),
            (
                breach("two holders", None, Some(30)),
                [true, true, false, false],
            ),
            (breach("two holders", None, None), [true, true, true, false]),
        ] {
            assert_eq!(failed(std::slice::from_ref(&breach)), on, "{breach:?}");
        }
    }
}
