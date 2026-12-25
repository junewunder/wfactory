use lane::{Clock, Mode, Submitted};
use tracker::Tracker;
use wf::json;

use super::arms::without_commits;
use super::support::{self, Capture, Readings, SessionPlan, captured};
use super::{
    ASKED_WHAT_ELSE, CHOSEN_TESTS, Factory, SECOND_ARM, finds, passes, queue, stops, wrote,
    wrote_repaired_and_fixed,
};
use crate::arm::CURRENT;
use crate::chosen_tests::ChosenTests;
use crate::second_arm::tests::{Journal, record, second};
use crate::second_arm::{ENOUGH, LEAST, OBSERVED, Records, WITHOUT_RULES_AND_FIRST_INPUTS};

fn with_issues(count: usize) -> Factory {
    let factory = Factory::new(&[], None);
    for number in 43..42 + count {
        let payload = json!({"repo": "o/r", "number": number});
        queue(&factory.harness, &format!("issue-{number}"), &payload);
    }
    factory
}

fn hands_back() -> SessionPlan {
    SessionPlan::says(Submitted::HandsBack, "try again later")
}

fn arms_in(logged: &Capture, event: &str) -> Vec<(i64, String)> {
    logged
        .named(event)
        .iter()
        .map(|fields| (fields["unit"].parse().unwrap(), fields["arm"].clone()))
        .collect()
}

fn picks_journaled(factory: &Factory) -> i64 {
    factory
        .harness
        .store()
        .sql()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM effect WHERE json_extract(input, '$.name') = ?1",
            [OBSERVED],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn units_are_split_by_the_share_and_keep_their_arm_through_a_second_attempt_and_the_log_names_it() {
    let factory = with_issues(2);
    let ((), logged) = captured(|| {
        for _ in 0..2 {
            factory.session(hands_back()).session(stops());
            SECOND_ARM.set(Some(second(50)));
            factory.work_in(Mode::Once);
            SECOND_ARM.set(None);
            factory.work_in(Mode::Once);
        }
    });
    let both_attempts_under =
        |unit: i64, arm: &str| [(unit, arm.to_owned()), (unit, arm.to_owned())];
    let split = [
        both_attempts_under(1, WITHOUT_RULES_AND_FIRST_INPUTS),
        both_attempts_under(2, CURRENT),
    ]
    .concat();
    for event in ["arm.picked", "arm.given"] {
        assert_eq!(arms_in(&logged, event), split, "{event}");
    }
    let attempts: Vec<String> = logged
        .named("arm.picked")
        .iter()
        .map(|picked| picked["attempt"].clone())
        .collect();
    assert_eq!(attempts, ["1", "2"].repeat(2));
}

#[test]
fn what_two_worked_units_came_to_is_counted_and_moves_the_share_of_the_next() {
    let set = second(50);
    let factory = with_issues(2);
    factory
        .session(wrote())
        .session(finds())
        .session(stops())
        .session(SessionPlan::writes("second.txt", "hello"))
        .session(passes());
    SECOND_ARM.set(Some(set.clone()));
    factory.work();
    let harness = &factory.harness;
    let mut journal = Journal::kept_in(&harness.state_dir, harness.clock.now());
    let sent_back_and_clean = |units: usize| Records {
        current: record(units, units),
        second: record(units, 0),
    };
    assert_eq!(journal.records(&set), sent_back_and_clean(1));

    for number in 3..=2 * ENOUGH as i64 {
        let picked = journal.works_and_sends_back_only_the_second_arm(number);
        assert_eq!(picked.share, 50, "unit {number}: too few to tell");
    }
    assert_eq!(journal.records(&set), sent_back_and_clean(ENOUGH));

    queue(harness, "issue-next", &json!({"repo": "o/r", "number": 99}));
    let (_, logged) = captured(|| factory.session(stops()).work());
    let [picked] = &logged.named("arm.picked")[..] else {
        panic!("only the unit after the outcomes is picked for");
    };
    assert_eq!(picked["share"], LEAST.to_string());
}

#[test]
fn a_payload_that_names_an_arm_wins_over_the_share_and_is_no_part_of_the_comparison() {
    let payload = json!({"repo": "o/r", "number": 42, "arm": "minimal"});
    let factory = Factory::with_payload(&[], None, &payload);
    SECOND_ARM.set(Some(second(90)));
    let (_, logged) = captured(|| factory.session(stops()).work());
    assert_eq!(arms_in(&logged, "arm.given"), [(1, "minimal".to_owned())]);
    assert_eq!(picks_journaled(&factory), 0);
}

#[test]
fn beside_the_chosen_tests_trial_one_unit_in_four_is_compared() {
    let factory = with_issues(7);
    for _ in 0..7 {
        factory.session(stops());
    }
    SECOND_ARM.set(Some(second(50)));
    CHOSEN_TESTS.set(ChosenTests::EverySecondUnit);
    let (_, logged) = captured(|| factory.work());
    assert_eq!(
        arms_in(&logged, "arm.picked"),
        [
            (3, CURRENT.to_owned()),
            (7, WITHOUT_RULES_AND_FIRST_INPUTS.to_owned())
        ]
    );
}

#[test]
fn a_unit_first_worked_before_the_comparison_began_stays_out_of_it() {
    let factory = Factory::new(&[], None);
    factory.session(hands_back()).session(stops());
    factory.work_in(Mode::Once);
    SECOND_ARM.set(Some(second(50)));
    let (_, logged) = captured(|| factory.work());
    assert_eq!(arms_in(&logged, "arm.given"), [(1, CURRENT.to_owned())]);
    assert_eq!(picks_journaled(&factory), 0);
}

fn prompts(factory: &Factory) -> Vec<String> {
    support::starts_of(&factory.harness, "claude")
        .iter()
        .map(|start| without_commits(support::prompt_of(start)))
        .collect()
}

#[test]
fn only_the_work_prompt_of_the_second_arm_differs_and_its_reviewer_is_not_told() {
    let work_and_review = |set: Option<u8>| {
        SECOND_ARM.set(set.map(second));
        let factory = Factory::new(&[], None);
        factory
            .session(wrote())
            .session(passes())
            .work_until_it_opens();
        let [work, review] = <[String; 2]>::try_from(prompts(&factory)).unwrap();
        assert_eq!(picks_journaled(&factory), i64::from(set.is_some()));
        (work, review, factory.body())
    };
    let (off, reviewed, body) = work_and_review(None);
    let under_current = work_and_review(Some(10));
    assert_eq!(under_current.0, off);
    let under_second = work_and_review(Some(50));
    assert_ne!(under_second.0, off);
    for (_, review, opened) in [&under_current, &under_second] {
        assert_eq!(*review, reviewed);
        assert_eq!(
            without_commits(opened.clone()),
            without_commits(body.clone())
        );
        for text in [review, opened] {
            assert!(!text.contains(WITHOUT_RULES_AND_FIRST_INPUTS), "{text}");
        }
    }
}

#[test]
fn a_second_attempt_under_the_second_arm_reads_the_owners_note_where_its_prompt_says() {
    const NOTE: &str = "the choir wants capitals";
    SECOND_ARM.set(Some(second(50)));
    let factory = Factory::new(&[], None);
    let settled = factory.session(stops()).work();
    Tracker::new(&mut factory.harness.store())
        .requeue(settled[0].unit, NOTE, factory.harness.clock.now())
        .unwrap();
    let readings = Readings::default();
    factory.session(SessionPlan {
        reads_what_its_prompt_names: Some(readings.clone()),
        ..stops()
    });
    let (_, logged) = captured(|| factory.work());
    assert_eq!(
        arms_in(&logged, "arm.given"),
        [(1, WITHOUT_RULES_AND_FIRST_INPUTS.to_owned())]
    );
    let prompt = &prompts(&factory)[1];
    assert!(!prompt.contains("Read these first"), "{prompt}");
    assert!(
        prompt.contains("This is attempt 2. Read `.wf-gathered/previous.json` before you edit."),
        "{prompt}"
    );
    let read = readings.lock().unwrap().clone();
    let [previous] = &read[..] else {
        panic!("the prompt names the previous attempt alone: {read:?}");
    };
    assert!(previous.content.contains(NOTE), "{}", previous.content);
    assert!(
        previous.content.contains("has seen what it asks about"),
        "{}",
        previous.content
    );
}

#[test]
fn a_fix_under_the_second_arm_is_told_the_issue_it_must_read() {
    SECOND_ARM.set(Some(second(50)));
    let factory = Factory::new(&[], None);
    wrote_repaired_and_fixed(&factory);
    let fix = &prompts(&factory)[4 + ASKED_WHAT_ELSE];
    assert!(fix.contains("What the pull request needs"), "{fix}");
    assert!(!fix.contains(crate::ASSIGNMENT), "{fix}");
    assert!(
        fix.contains(
            "Address the PR feedback and failing checks of the pull request for github:o/r#42."
        ),
        "{fix}"
    );
    assert!(
        fix.contains(crate::settle_conflict::GUIDE_CONFLICT),
        "A session that settles a conflict in docs/harness.md must hear when to drop a paragraph: {fix}"
    );
}
