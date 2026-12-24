#![allow(clippy::unwrap_used)]

use std::process::Command;

use rusqlite::params;

use super::*;
use crate::chosen_tests::ChosenTests;
use crate::issue_work::ASSIGNMENT;
use crate::second_arm::tests::{Journal, Step, gate, review, second, session};

fn repository(journal: &Journal) -> impl Fn(&[&str]) -> String + use<> {
    let root = journal.dir.path().to_owned();
    let git = move |args: &[&str]| {
        let ran = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "seed"]);
    git
}

fn commits(git: &impl Fn(&[&str]) -> String, message: &str) -> String {
    git(&["commit", "-q", "--allow-empty", "-m", message]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["rev-parse", "HEAD"])
}

fn picked(journal: &mut Journal, number: i64, steps: &[Step]) -> UnitId {
    let unit = journal.taken(number);
    let compared = second(50).beside(ChosenTests::Off, unit).unwrap();
    journal.picks(unit, &compared);
    journal.steps(unit, steps);
    unit
}

fn opened(number: i64) -> Step {
    let pull_request = json!({"number": number});
    (tracker::PULL_REQUEST_STEP, json!({}), pull_request)
}

fn gathered(labels: &[&str], body: &str) -> Step {
    let assignment = json!({"labels": labels, "body": body}).to_string();
    (
        "gather",
        json!({"name": ASSIGNMENT}),
        json!({"content": assignment}),
    )
}

fn undoes(journal: &mut Journal, unit: UnitId) -> UnitId {
    let undo = journal.taken(99);
    journal
        .conn()
        .execute(
            "INSERT INTO undoes (unit, undone) VALUES (?1, ?2)",
            params![undo.0, unit.0],
        )
        .unwrap();
    undo
}

#[test]
fn both_ways_are_shown_side_by_side_with_what_each_landed_change_took() {
    let mut journal = Journal::new();
    let git = repository(&journal);
    let clean = [session(), gate("pass"), review("pass")];
    let sent_back = [session(), gate("fail"), session(), gate("pass")];

    let sent_back_and_reverted = picked(&mut journal, 11, &sent_back);
    let landed = commits(&git, "Say hello");
    journal.lands(sent_back_and_reverted, &landed);
    commits(&git, &format!("Revert\n\nThis reverts commit {landed}."));

    let fixed_later = picked(&mut journal, 12, &[&clean[..], &[opened(70)]].concat());
    journal.lands(fixed_later, &commits(&git, "Say why"));

    let stuck = picked(&mut journal, 13, &sent_back);
    journal.gets_stuck(stuck);

    let defect = picked(&mut journal, 14, &[gathered(&["bug"], "Broken by #70.")]);
    journal.lands(defect, &commits(&git, "Say why once"));
    picked(&mut journal, 15, &clean);

    let worked = journal::worked(journal.conn()).unwrap();
    let after = AfterLanding::read(journal.conn(), journal.dir.path(), &worked).unwrap();
    let each_took = Usage {
        sessions: 3,
        input_tokens: Some(1000),
        output_tokens: Some(10),
        ..Usage::default()
    };
    let spent = Spent {
        usage: (1..=5).map(|unit| (UnitId(unit), each_took)).collect(),
        check_hours: (1..=5).map(|unit| (UnitId(unit), 0.5)).collect(),
    };
    let report = Report::of(&second(50), &worked, &spent, &after);
    let mut shown = serde_json::to_value(&report).unwrap();
    let times = [0, 1].map(|side| {
        shown["sides"][side]
            .as_object_mut()
            .unwrap()
            .remove("median_first_take_to_landing_ms")
            .and_then(|took| took.as_i64())
            .unwrap()
    });
    assert!(times.iter().all(|took| *took > 0), "{times:?}");
    let side = |arm: &str, [units, finished, landed, clean, stuck]: [usize; 5]| {
        json!({
            "arm": arm,
            "units": units,
            "finished": finished,
            "landed": landed,
            "landed_without_being_sent_back": clean,
            "stuck": stuck,
            "sessions_per_landed_change": 3.0 * finished as f64 / landed as f64,
            "input_tokens_per_landed_change": 1000.0 * finished as f64 / landed as f64,
            "cached_input_tokens_per_landed_change": null,
            "output_tokens_per_landed_change": 10.0 * finished as f64 / landed as f64,
            "sessions_with_unknown_usage": 0,
            "check_hours_per_landed_change": 0.5 * finished as f64 / landed as f64,
            "reverted": 0,
            "fixed_later": 0,
        })
    };
    let mut current = side(CURRENT, [2, 2, 2, 2, 0]);
    current["fixed_later"] = json!(1);
    let mut under_second = side(WITHOUT_RULES_AND_FIRST_INPUTS, [3, 2, 1, 0, 1]);
    under_second["reverted"] = json!(1);
    assert_eq!(shown["sides"], json!([current, under_second]));

    let human = report.human();
    for says in [
        "Too few units to tell",
        "2 finished under current and 2 under",
        "The share stays at the 50% that was set",
        &share::rule(),
    ] {
        assert!(human.contains(says), "{says} is missing from:\n{human}");
    }
}

#[test]
fn a_landed_undo_counts_as_reverted_and_a_branch_never_fetched_reads_as_unknown() {
    let mut journal = Journal::new();
    let unit = picked(&mut journal, 11, &[session()]);
    journal.lands(unit, &"a".repeat(40));
    let undo = undoes(&mut journal, unit);
    assert!(after_landing::undone(journal.conn()).unwrap().is_empty());
    journal.lands(undo, &"b".repeat(40));
    let undone = after_landing::undone(journal.conn()).unwrap();
    assert_eq!(undone, BTreeSet::from([unit]));

    let worked = journal::worked(journal.conn()).unwrap();
    let after = AfterLanding::read(journal.conn(), journal.dir.path(), &worked).unwrap();
    let report = Report::of(&second(50), &worked, &Spent::default(), &after);
    assert_eq!(report.sides[1].reverted, None);
    let human = report.human();
    assert!(human.contains("could not be read"), "{human}");
}

#[test]
fn an_earlier_comparison_is_asked_for_by_name_and_the_last_one_shows_without_a_setting() {
    let mut journal = Journal::new();
    picked(&mut journal, 11, &[]);
    let worked = journal::worked(journal.conn()).unwrap();
    let asked = |second: Option<&str>| {
        Compare {
            second: second.map(String::from),
        }
        .compared(&worked)
    };
    assert_eq!(
        asked(Some(WITHOUT_RULES_AND_FIRST_INPUTS)).unwrap(),
        Some(second(50))
    );
    let never = asked(Some("minimal")).unwrap_err().to_string();
    assert!(never.contains("no unit was picked"), "{never}");
}
