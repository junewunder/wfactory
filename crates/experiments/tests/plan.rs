#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use experiments::{Arms, New, PlanError, Record, Records, Side};

fn record(cases: &[&str]) -> Record {
    let dir = tempfile::tempdir().unwrap();
    let mut record = Records::of_checkout(dir.path())
        .create(&New {
            name: String::from("Made-up reminder"),
            question: String::from("Does it help?"),
            goal: "#12".parse().unwrap(),
            parent: None,
            targets: None,
        })
        .unwrap();
    record.cases = cases.iter().map(|&case| case.to_owned()).collect();
    record.arms = Some(Arms {
        baseline: String::from("plain"),
        changed: String::from("reminded"),
        repeats: 2.try_into().unwrap(),
        compare_whole_arms: false,
        max_cases_flipped_to_fail: None,
    });
    record
}

const CASES: [&str; 4] = ["first", "second", "third", "fourth"];

#[test]
fn each_case_and_repeat_is_planned_once_under_each_arm_with_the_two_side_by_side() {
    let plan = record(&CASES).plan(7).unwrap();
    assert_eq!(plan.len(), 16);
    let mut planned = BTreeSet::new();
    for pair in plan.chunks(2) {
        assert_eq!(
            (&pair[0].case, pair[0].repeat),
            (&pair[1].case, pair[1].repeat)
        );
        for trial in pair {
            let arm = match trial.side {
                Side::Baseline => "plain",
                Side::Changed => "reminded",
            };
            assert_eq!(trial.arm, arm);
            planned.insert((trial.case.as_str(), trial.repeat.get(), arm));
        }
    }
    let every = CASES
        .iter()
        .flat_map(|&case| [1, 2].map(|repeat| (case, repeat)))
        .flat_map(|(case, repeat)| ["plain", "reminded"].map(|arm| (case, repeat, arm)))
        .collect();
    assert_eq!(planned, every);
}

#[test]
fn every_case_runs_once_before_any_is_repeated() {
    let plan = record(&CASES).plan(7).unwrap();
    let repeats: Vec<u32> = plan.iter().map(|trial| trial.repeat.get()).collect();
    assert_eq!(repeats, [[1; 8], [2; 8]].concat());
}

#[test]
fn a_seed_gives_one_order_in_every_process_and_another_seed_gives_another() {
    let record = record(&CASES);
    let plan = record.plan(1).unwrap();
    assert_eq!(plan, record.plan(1).unwrap());
    assert_ne!(plan, record.plan(2).unwrap());
    let order: Vec<String> = plan
        .chunks(2)
        .map(|pair| format!("{} {}", pair[0].case, pair[0].side))
        .collect();
    assert_eq!(
        order,
        [
            "first baseline",
            "second changed",
            "third changed",
            "fourth baseline",
            "second changed",
            "first baseline",
            "fourth baseline",
            "third changed"
        ]
    );
}

#[test]
fn over_many_seeds_neither_arm_nor_any_case_is_favoured_with_going_first() {
    let record = record(&CASES);
    let plans: Vec<_> = (0..1000).map(|seed| record.plan(seed).unwrap()).collect();
    for pair in 0..8 {
        let baseline_first = plans
            .iter()
            .filter(|plan| plan[pair * 2].side == Side::Baseline)
            .count();
        assert!(
            (400..=600).contains(&baseline_first),
            "pair {pair}: {baseline_first}"
        );
    }
    for case in CASES {
        let first = plans.iter().filter(|plan| plan[0].case == case).count();
        assert!((180..=320).contains(&first), "{case}: {first}");
    }
}

#[test]
fn a_record_that_cannot_be_compared_case_by_case_is_refused_naming_the_fix() {
    type Break = fn(&mut Record);
    let breaks: [(Break, &str); 8] = [
        (|record| record.arms = None, "names no arms: write baseline"),
        (
            |record| record.arms.as_mut().unwrap().changed = String::from("plain"),
            "\"plain\" on both sides",
        ),
        (
            |record| record.arms.as_mut().unwrap().changed = String::from(" plain "),
            "\"plain\" on both sides",
        ),
        (
            |record| record.arms.as_mut().unwrap().changed = String::from(" "),
            "the arm changed blank: name it",
        ),
        (|record| record.cases.clear(), "names no cases: write each"),
        (
            |record| record.cases[1] = String::from(" "),
            "a blank case: name it",
        ),
        (
            |record| record.cases.push(String::from("first")),
            "the case \"first\" twice: remove one",
        ),
        (
            |record| record.cases.push(String::from("first ")),
            "the case \"first \" twice: remove one",
        ),
    ];
    for (breaks, says) in breaks {
        let mut broken = record(&CASES);
        breaks(&mut broken);
        let refused: PlanError = broken.plan(1).unwrap_err();
        let refused = refused.to_string();
        for part in ["Made-up reminder (E-001)", says, "in its record"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        assert!(!refused.contains("Reopen it"), "{refused}");
    }
}

#[test]
fn a_started_record_that_cannot_be_compared_is_refused_with_both_ways_to_change_its_design() {
    type Break = fn(&mut Record);
    let breaks: [(Break, &str); 6] = [
        (|record| record.arms = None, "names no arms, and it is"),
        (
            |record| record.arms.as_mut().unwrap().changed = String::from(" "),
            "the arm changed blank, and it is",
        ),
        (
            |record| record.arms.as_mut().unwrap().changed = String::from("plain"),
            "compares nothing, and it is",
        ),
        (|record| record.cases.clear(), "names no cases, and it is"),
        (
            |record| record.cases[1] = String::from(" "),
            "a blank case, and it is",
        ),
        (
            |record| record.cases.push(String::from("first")),
            "\"first\" twice, and it is",
        ),
    ];
    for (breaks, says) in breaks {
        for status in ["running", "closed"] {
            let mut broken = record(&CASES);
            breaks(&mut broken);
            let mut written = serde_json::to_value(&broken).unwrap();
            written["status"] = status.into();
            let broken: Record = serde_json::from_value(written).unwrap();
            let refused = broken.plan(1).unwrap_err().to_string();
            for part in [
                &format!("{says} {status}, so its design cannot be corrected in place"),
                "Reopen it:",
                "run experiment start E-001",
                "experiment new with --replaces E-001",
            ] {
                assert!(refused.contains(part), "{part}: {refused}");
            }
            assert_eq!(
                refused.contains("close it with experiment close"),
                status == "running",
                "{refused}"
            );
        }
    }
}
