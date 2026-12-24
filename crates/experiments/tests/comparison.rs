#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use experiments::{
    Answer, Arm, Arms, Closing, Comparison, Design, Ending, FrictionCount, New, Reading,
    Recommendation, Record, Records, Side, Summary, TooEasy, Trial, Usage, Verdict, Worker,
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
            targets: None,
        })
        .unwrap();
    record.cases = cases.iter().map(|(case, ..)| (*case).to_owned()).collect();
    record.arms = Some(Arms {
        baseline: String::from("plain"),
        changed: String::from("reminded"),
        repeats: repeats.try_into().unwrap(),
        compare_whole_arms: false,
        compare_cost_and_time: false,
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
            scripted: false,
        },
        factory_build: String::from("made-up-build"),
        sessions: Vec::new(),
        started: "2026-01-01T10:00:00Z".parse().unwrap(),
        ended: "2026-01-01T10:30:00Z".parse().unwrap(),
        waited_for_room_ms: None,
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
        ("--", "PP"),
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

#[test]
fn the_draft_gives_all_five_counts_and_lists_noisy_cases_and_unjudged_trials_apart() {
    let cases = [
        ("same", "PP", "PP"),
        ("stuck", "FF", "FF"),
        ("also-stuck", "FF", "FF"),
        ("a", "FF", "PP"),
        ("b", "FF", "PP"),
        ("c", "FF", "PP"),
        ("d", "PP", "PF"),
        ("noisy", "PF", "?P"),
        ("partial", "P?", "P-"),
        ("unrun", "--", "--"),
    ];
    let record = record(&cases, 2);
    let mut recorded = trials(&cases);
    let finding = record.finding(&recorded).unwrap();
    assert_eq!(finding.draft, "\
Draft finding for Made-up reminder (E-001)
Does it help?

The plan covered 10 cases. Trials ran on 9.
  same, stuck, also-stuck, a, b, c, d, noisy, partial
Both arms passed on 1 and both failed on 2.
3 flipped to pass, 1 flipped to fail and 2 had no verdict.
Noisy cases excluded from the five counts (1)
  noisy
Cases too easy to tell, since the baseline arm passed them every time (1)
  same
Recorded trials with no verdict (2)
  noisy, changed arm, repeat 1
  partial, baseline arm, repeat 2
Missing trials (5)
  partial, changed arm, repeat 2
  unrun, baseline arm, repeat 1
  unrun, baseline arm, repeat 2
  unrun, changed arm, repeat 1
  unrun, changed arm, repeat 2

Of 6 clean cases, 3 improved and 1 worsened.
A case improves if it flips to pass and worsens if it flips to fail.
With fewer than 5 clean cases, always revise.
With enough cases, keep if at least 3 improved and 0 worsened. Discard if none improved or more worsened than improved. Otherwise revise.
The recommendation is to revise the change.
");
    recorded.reverse();
    assert_eq!(record.finding(&recorded).unwrap(), finding);
}

#[test]
fn a_finding_counts_improvements_and_worsenings_separately() {
    use Recommendation::{Discard, Keep, Revise};

    for (clean, improved, worsened, expected) in [
        (6, 3, 0, Keep),
        (6, 3, 1, Revise),
        (6, 2, 0, Revise),
        (6, 2, 2, Revise),
        (6, 2, 3, Discard),
        (6, 0, 0, Discard),
        (5, 3, 0, Keep),
        (4, 4, 0, Revise),
        (4, 0, 4, Revise),
        (0, 0, 0, Revise),
    ] {
        let mut cases = vec![("noisy", "PF", "PP"), ("unjudged", "FF", "P?")];
        for (i, name) in ["a", "b", "c", "d", "e", "f"]
            .into_iter()
            .take(clean)
            .enumerate()
        {
            cases.push(if i < improved {
                (name, "FF", "PP")
            } else if i < improved + worsened {
                (name, "PP", "FF")
            } else {
                (name, "FF", "FF")
            });
        }
        let finding = record(&cases, 2).finding(&trials(&cases)).unwrap();
        assert_eq!(finding.recommendation, Some(expected), "{}", finding.draft);
        assert!(
            finding.draft.contains(&format!(
                "Of {clean} clean cases, {improved} improved and {worsened} worsened."
            )),
            "{}",
            finding.draft
        );
        assert!(finding.draft.ends_with(&format!(
            "The recommendation is to {expected} the change.\n"
        )));
    }
}

#[test]
fn only_the_targeted_calls_on_cases_both_arms_passed_can_change_the_recommendation() {
    let cases = ["a", "b", "c", "d", "e", "f"].map(|case| (case, "PP", "PP"));
    let mut record = record(&cases, 2);
    let mut recorded = trials(&cases);
    for trial in &mut recorded {
        let changed = trial.arm.name == "reminded";
        let matching = match (trial.case.as_str(), changed, trial.repeat.get()) {
            ("a" | "b" | "c" | "d", true, 1) => Some(6),
            ("a" | "b" | "c" | "d", true, 2) => Some(1),
            ("f", true, 2) => None,
            _ => Some(4),
        };
        trial.facts = FrictionCount {
            matching,
            calls: Some(if changed { 50 } else { 10 }),
        }
        .facts()
        .unwrap();
    }
    let untargeted = record.finding(&recorded).unwrap();
    assert_eq!(untargeted.recommendation, None);
    assert_eq!(untargeted.too_easy.unwrap().passed_every_time, 6);
    record.friction = Some(String::from("command:1a2b3c4d"));
    let targeted = record.finding(&recorded).unwrap();
    assert_eq!(targeted.counts, untargeted.counts);
    assert_eq!(targeted.counts[&Answer::BothPass], 6);
    assert_eq!(targeted.recommendation, Some(Recommendation::Keep));
    assert!(
        targeted.draft.contains("4 improved and 0 worsened"),
        "{}",
        targeted.draft
    );
    assert!(
        targeted.draft.contains(
            "Calls matching command:1a2b3c4d: 40 under the baseline arm and 36 under the changed arm, over the 5 cases that both arms passed with every count known."
        ),
        "{}",
        targeted.draft
    );
    assert!(!untargeted.draft.contains("Calls matching"));
    assert_eq!(targeted.too_easy, None);
    let uncounted = record.finding(&trials(&cases)).unwrap();
    assert!(
        uncounted.draft.contains(
            "No case that both arms passed has every count of calls matching command:1a2b3c4d"
        ),
        "{}",
        uncounted.draft
    );

    let more = recorded
        .iter_mut()
        .find(|trial| trial.case == "e" && trial.arm.name == "reminded")
        .unwrap();
    more.facts = FrictionCount {
        matching: Some(5),
        calls: Some(50),
    }
    .facts()
    .unwrap();
    let worsened = record.finding(&recorded).unwrap();
    assert_eq!(worsened.recommendation, Some(Recommendation::Revise));
    assert!(
        worsened.draft.contains("4 improved and 1 worsened"),
        "{}",
        worsened.draft
    );
}

#[test]
fn friction_adds_to_flips_only_where_both_arms_passed() {
    let cases = [
        ("first", "FF", "PP"),
        ("second", "FF", "PP"),
        ("both-pass", "PP", "PP"),
        ("both-fail", "FF", "FF"),
        ("also-fail", "FF", "FF"),
        ("noisy", "PF", "PP"),
        ("unjudged", "P?", "PP"),
    ];
    let mut record = record(&cases, 2);
    record.friction = Some(String::from("command:1a2b3c4d"));
    let mut recorded = trials(&cases);
    for trial in &mut recorded {
        trial.facts = FrictionCount {
            matching: Some(u64::from(trial.arm.name == "plain")),
            calls: Some(10),
        }
        .facts()
        .unwrap();
    }
    let finding = record.finding(&recorded).unwrap();
    assert_eq!(finding.recommendation, Some(Recommendation::Keep));
    assert!(
        finding
            .draft
            .contains("Of 5 clean cases, 3 improved and 0 worsened."),
        "{}",
        finding.draft
    );
}

#[test]
fn a_comparison_of_whole_arms_has_counts_and_no_recommendation() {
    let cases = ["a", "b", "c", "d", "e"].map(|case| (case, "F", "P"));
    let mut record = record(&cases, 1);
    record.arms.as_mut().unwrap().compare_whole_arms = true;
    let finding = record.finding(&trials(&cases)).unwrap();
    assert_eq!(finding.counts, compared(&cases).counts());
    assert!(finding.draft.contains("5 flipped to pass"));
    assert_eq!(finding.recommendation, None);
    for word in ["recommend", "keep", "revise", "discard"] {
        assert!(!finding.draft.contains(word), "{}", finding.draft);
    }
}

const HARD: [Case<'static>; 5] = [
    ("a", "FF", "FF"),
    ("b", "FF", "FF"),
    ("c", "FF", "FF"),
    ("d", "FF", "FF"),
    ("e", "FF", "FF"),
];

#[test]
fn a_case_the_baseline_passed_every_time_is_set_aside_and_only_it() {
    let cases = [&HARD[..], &[("easy", "PP", "--"), ("noisy", "PF", "--")]].concat();
    let comparison = compared(&cases);
    assert_eq!(comparison.too_easy(), None);
    for (case, ..) in &cases {
        assert_eq!(
            comparison.sets_aside(Side::Changed, case),
            *case == "easy",
            "{case}"
        );
        assert!(!comparison.sets_aside(Side::Baseline, case), "{case}");
    }
    assert_eq!(comparison.read_as(Reading::SetAside).count(), 1);
    let finding = record(&cases, 2).finding(&trials(&cases)).unwrap();
    assert!(
        !finding.draft.contains("easy, changed arm"),
        "{}",
        finding.draft
    );
}

#[test]
fn it_is_too_easy_to_tell_once_the_whole_baseline_ran_and_fewer_than_five_cases_are_left() {
    let unrun = |(case, baseline, _): Case<'static>| (case, baseline, "--");
    let easy = ("easy", "PP", "--");
    let four: Vec<Case<'_>> = HARD[..4].iter().copied().map(unrun).collect();
    let too_easy = |last: &[Case<'_>]| compared(&[&four[..], last].concat()).too_easy();
    let left = |planned| TooEasy {
        passed_every_time: 1,
        planned,
        left: 4,
        fewest: 5,
    };
    assert_eq!(too_easy(&[easy]), Some(left(5)));
    assert_eq!(too_easy(&[easy, ("noisy", "PF", "--")]), Some(left(6)));
    assert_eq!(too_easy(&[easy, ("unjudged", "F?", "--")]), Some(left(6)));
    assert_eq!(too_easy(&[easy, ("fifth", "FF", "--")]), None);
    assert_eq!(too_easy(&[easy, ("fifth", "F-", "--")]), None);
    assert_eq!(too_easy(&[]), None, "too few cases, but none too easy");
    let stopped = compared(&[&four[..], &[easy]].concat());
    assert!(stopped.sets_aside(Side::Changed, "a"));
}

#[test]
fn no_difference_is_said_only_where_the_baseline_had_room_to_do_better() {
    let had_room = compared(&HARD).summary();
    assert_eq!(had_room, Summary::NoDifference { clean: 5 });
    assert!(had_room.to_string().starts_with("no difference: "));
    let had_none = compared(&HARD.map(|(case, ..)| (case, "PP", "PP"))).summary();
    let said = had_none.to_string();
    assert!(said.starts_with("too easy to tell: "), "{said}");
    assert!(
        said.contains("difference: 0, and it takes at least 5"),
        "{said}"
    );
    let got_worse = compared(&HARD.map(|(case, ..)| (case, "PP", "PF"))).summary();
    assert!(matches!(
        got_worse,
        Summary::Compared {
            flipped_to_fail: 5,
            ..
        }
    ));
}

#[test]
fn a_passed_case_has_room_while_the_baseline_made_calls_that_match_the_friction() {
    let cases = [
        ("some", "P", "-"),
        ("none", "P", "-"),
        ("unknown", "P", "-"),
    ];
    let mut record = record(&cases, 1);
    record.friction = Some(String::from("command:1a2b3c4d"));
    let mut recorded = trials(&cases);
    for (trial, matching) in recorded.iter_mut().zip([Some(2), Some(0), None]) {
        let count = FrictionCount {
            matching,
            calls: Some(9),
        };
        trial.facts = count.facts().unwrap();
    }
    let compared = record.compare(&recorded).unwrap();
    let too_easy: Vec<bool> = compared
        .cases
        .iter()
        .map(experiments::ComparedCase::is_too_easy)
        .collect();
    assert_eq!(too_easy, [false, true, true]);
}

#[test]
fn a_comparison_of_cost_and_time_runs_every_case_and_adds_up_what_each_arm_took() {
    let cases = HARD.map(|(case, ..)| (case, "P", "P"));
    let mut record = record(&cases, 1);
    record.arms.as_mut().unwrap().compare_cost_and_time = true;
    let mut recorded = trials(&cases);
    for trial in &mut recorded {
        if trial.arm.name == "plain" {
            trial.usage.output_tokens = Some(10);
        }
    }
    let baseline_alone: Vec<Trial> = recorded
        .iter()
        .filter(|trial| trial.arm.name == "plain")
        .cloned()
        .collect();
    let halfway = record.compare(&baseline_alone).unwrap();
    assert_eq!(halfway.too_easy(), None);
    assert!(!halfway.sets_aside(Side::Changed, "a"));

    let finding = record.finding(&recorded).unwrap();
    assert_eq!(finding.recommendation, None);
    for part in [
        "cost and time where both arms passed, cases: 5",
        "baseline: unknown in, unknown cached, 50 out tokens, 2h 30m of work (0 of 5",
        "changed: unknown in, unknown cached, unknown out tokens, 2h 30m of work (5 of 5",
        "compares cost and time across 5 clean cases",
    ] {
        assert!(finding.draft.contains(part), "{part}: {}", finding.draft);
    }
}

#[test]
fn an_experiment_too_easy_to_tell_settles_nothing_and_says_so_when_closed() {
    let dir = tempfile::tempdir().unwrap();
    let records = Records::of_checkout(dir.path());
    let id = records
        .create(&New {
            name: String::from("Made-up reminder"),
            question: String::from("Does it help?"),
            goal: "#12".parse().unwrap(),
            parent: None,
            targets: None,
        })
        .unwrap()
        .id();
    let some = |text: &str| Some(String::from(text));
    records
        .start(
            id,
            Design {
                baseline: some("none"),
                change: some("one"),
                session_budget: Some(9),
                stop_rule: some("stop"),
                cases: vec![String::from("easy")],
                baseline_arm: some("plain"),
                changed_arm: some("reminded"),
                repeats: Some(1),
            },
        )
        .unwrap();
    let ran = trials(&[("easy", "P", "-")]);
    let closes = |outcome: &str| {
        records.close(
            id,
            &Closing {
                outcome: String::from(outcome),
                learned: vec![String::from("it was read")],
                uncertain: String::from("everything"),
                next: String::from("harder cases"),
            },
            &ran,
        )
    };
    for outcome in ["supported", "refuted"] {
        let refused = closes(outcome).unwrap_err().to_string();
        for part in [
            &format!("cannot close Made-up reminder (E-001) as {outcome}"),
            "too easy to tell",
            "inconclusive or abandoned",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
    closes("inconclusive").unwrap();
    let written = std::fs::read_to_string(records.path(id)).unwrap();
    assert!(written.contains("[too_easy]"), "{written}");
    records.reopen(id, "harder cases were found").unwrap();
    let reopened = records.read(id).unwrap();
    assert!(reopened.earlier_closings[0].too_easy.is_some());
}
