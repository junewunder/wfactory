#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use experiments::{
    Answer, Arm, Arms, Comparison, Ending, FrictionCount, New, Reading, Record, Records, Summary,
    Trial, Usage, Verdict, Worker,
};
use serde_json::Map;

type Case<'a> = (&'a str, &'a str, &'a str);

fn record(cases: &[Case<'_>], repeats: u32) -> Record {
    let dir = tempfile::tempdir().unwrap();
    let mut record = Records::of_checkout(dir.path())
        .create(&New {
            name: String::from("Made-up reminder"),
            question: String::from("Does it help?"),
            goal: "#12".parse().unwrap(),
            parent: None,
        })
        .unwrap();
    record.cases = cases.iter().map(|(case, ..)| (*case).to_owned()).collect();
    record.arms = Some(Arms {
        baseline: String::from("plain"),
        changed: String::from("reminded"),
        repeats: repeats.try_into().unwrap(),
        compare_whole_arms: false,
        max_cases_flipped_to_fail: None,
    });
    record
}

fn trial(case: &str, arm: &str, repeat: u32, verdict: Verdict) -> Trial {
    Trial {
        experiment: Some("E-001".parse().unwrap()),
        case: case.to_owned(),
        case_fingerprint: None,
        arm: Arm {
            name: arm.to_owned(),
            fingerprint: format!("{arm}-print"),
        },
        repeat: repeat.try_into().unwrap(),
        worker: Worker {
            name: String::from("made-up-worker"),
            model: None,
            settings: Map::new(),
        },
        factory_build: String::from("made-up-build"),
        sessions: Vec::new(),
        started: "2026-01-01T10:00:00Z".parse().unwrap(),
        ended: "2026-01-01T10:30:00Z".parse().unwrap(),
        ending: Ending {
            how: String::from("handed_in"),
            why: None,
        },
        verdict,
        usage: Usage::UNREPORTED,
        evidence: String::from("/made-up/evidence"),
        facts: Map::new(),
    }
}

fn trials(cases: &[Case<'_>]) -> Vec<Trial> {
    let mut all = Vec::new();
    for (case, baseline, changed) in cases {
        for (arm, marks) in [("plain", baseline), ("reminded", changed)] {
            for (mark, repeat) in marks.chars().zip(1..) {
                let verdict = match mark {
                    'P' => Verdict::Pass,
                    'F' => Verdict::Fail,
                    '?' => Verdict::NoVerdict {
                        reason: String::from("the check could not start"),
                    },
                    '-' => continue,
                    other => panic!("{other} is no mark"),
                };
                all.push(trial(case, arm, repeat, verdict));
            }
        }
    }
    all
}

fn compared(cases: &[Case<'_>]) -> Comparison {
    let repeats = cases[0].1.len().try_into().unwrap();
    record(cases, repeats).compare(&trials(cases)).unwrap()
}

fn reading(baseline: &str, changed: &str) -> Reading {
    compared(&[("only", baseline, changed)]).cases[0].reading()
}

#[test]
fn each_of_the_five_answers_is_given_and_counted_once() {
    let comparison = compared(&[
        ("a", "P", "P"),
        ("b", "F", "F"),
        ("c", "F", "P"),
        ("d", "P", "F"),
        ("e", "P", "?"),
    ]);
    let readings: Vec<Reading> = comparison
        .cases
        .iter()
        .map(experiments::ComparedCase::reading)
        .collect();
    assert_eq!(
        readings,
        [
            Answer::BothPass,
            Answer::BothFail,
            Answer::FlippedToPass,
            Answer::FlippedToFail,
            Answer::NoVerdict,
        ]
        .map(Reading::Answered)
    );
    assert!(comparison.counts().values().all(|count| *count == 1));
    assert_eq!(comparison.counts().len(), 5);
}

#[test]
fn a_case_the_baseline_both_passed_and_failed_is_noisy_and_counted_nowhere() {
    for (baseline, changed) in [
        ("PFF", "PPP"),
        ("FPP", "FFF"),
        ("PF?", "PPP"),
        ("PF-", "PPP"),
        ("PFP", "P?-"),
    ] {
        let comparison = compared(&[("only", baseline, changed)]);
        assert_eq!(
            comparison.read_as(Reading::Noisy).count(),
            1,
            "{baseline} {changed}"
        );
        assert!(comparison.counts().values().all(|count| *count == 0));
        assert_eq!(
            comparison.summary(),
            Summary::TooFewCases {
                clean: 0,
                fewest: 5
            }
        );
    }
}

#[test]
fn the_arm_with_the_change_passes_only_when_every_repeat_passed() {
    for (baseline, changed, answer) in [
        ("FFF", "PPF", Answer::BothFail),
        ("PPP", "PPF", Answer::FlippedToFail),
        ("FFF", "PPP", Answer::FlippedToPass),
    ] {
        assert_eq!(reading(baseline, changed), Reading::Answered(answer));
    }
}

#[test]
fn a_missing_trial_or_one_without_a_verdict_is_never_a_fail() {
    for (baseline, changed) in [
        ("PP", "P?"),
        ("PP", "F?"),
        ("PP", "?F"),
        ("FF", "P-"),
        ("F?", "PP"),
        ("P-", "PP"),
        ("PP", "--"),
        ("--", "--"),
    ] {
        assert_eq!(
            reading(baseline, changed),
            Reading::Answered(Answer::NoVerdict),
            "{baseline} {changed}"
        );
    }
}

#[test]
fn a_direction_takes_five_clean_cases() {
    let flips = ["a", "b", "c", "d", "e"].map(|case| (case, "FF", "PP"));
    let four = [
        &flips[..4],
        &[("noisy", "PF", "PP"), ("unjudged", "FF", "P?")],
    ]
    .concat();
    let summary = compared(&four).summary().to_string();
    assert!(summary.starts_with("too few cases to say"), "{summary}");
    assert!(!summary.contains("flipped"), "{summary}");
    assert_eq!(
        compared(&flips).summary(),
        Summary::Compared {
            clean: 5,
            flipped_to_pass: 5,
            flipped_to_fail: 0,
            unchanged: 0
        }
    );
}

#[test]
fn the_order_of_the_records_and_trials_outside_the_design_change_nothing() {
    let cases = [("a", "PF", "PP"), ("b", "FF", "PP"), ("c", "PP", "P?")];
    let record = record(&cases, 2);
    let mut recorded = trials(&cases);
    let first = record.compare(&recorded).unwrap();
    recorded.reverse();
    let mut beyond = trial("b", "plain", 3, Verdict::Pass);
    beyond.arm.fingerprint.push('2');
    recorded.extend([
        beyond,
        trial("b", "another", 1, Verdict::Pass),
        trial("unlisted", "plain", 1, Verdict::Pass),
    ]);
    assert_eq!(record.compare(&recorded).unwrap(), first);
}

#[test]
fn an_arm_that_changed_between_trials_is_refused_naming_its_fingerprints() {
    let cases = [("a", "P", "P"), ("b", "P", "P")];
    let mut recorded = trials(&cases);
    recorded[3].arm.fingerprint = String::from("later-print");
    let refused = record(&cases, 1)
        .compare(&recorded)
        .unwrap_err()
        .to_string();
    for part in [
        "changed arm reminded",
        "Made-up reminder (E-001)",
        "later-print, reminded-print",
        "experiment new",
    ] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
}

#[test]
fn a_record_without_arms_is_refused_naming_the_fix() {
    let mut armless = record(&[("a", "P", "P")], 1);
    armless.arms = None;
    let refused = armless.compare(&[]).unwrap_err().to_string();
    assert!(refused.contains("names no arms: write"), "{refused}");
}

#[test]
fn a_targeted_friction_is_shown_for_each_repeat_and_never_changes_an_answer() {
    let cases = [("a", "PP", "P-")];
    let mut recorded = trials(&cases);
    let counts = FrictionCount {
        matching: Some(3),
        calls: Some(10),
    };
    recorded[0].facts = counts.facts().unwrap();
    let mut record = record(&cases, 2);
    let untargeted = record.compare(&recorded).unwrap();
    assert_eq!(untargeted.cases[0].friction, None);

    record.friction = Some(String::from("command:1a2b3c4d"));
    let compared = record.compare(&recorded).unwrap();
    assert_eq!(compared.counts(), untargeted.counts());
    let friction = compared.cases[0].friction.as_ref().unwrap();
    assert_eq!(
        friction.baseline,
        [Some(counts), Some(FrictionCount::UNKNOWN)]
    );
    assert_eq!(friction.changed, [Some(FrictionCount::UNKNOWN), None]);
    assert_eq!(counts.to_string(), "3 of 10");
    assert_eq!(FrictionCount::UNKNOWN.to_string(), "unknown");
}
