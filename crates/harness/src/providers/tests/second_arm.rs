use std::collections::BTreeMap;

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
use crate::second_arm::tests::second;
use crate::second_arm::{ENOUGH, LEAST, OBSERVED, WITHOUT_RULES_AND_FIRST_INPUTS};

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
    let factory = with_issues(4);
    let ((), logged) = captured(|| {
        for _ in 0..4 {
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
        both_attempts_under(3, WITHOUT_RULES_AND_FIRST_INPUTS),
        both_attempts_under(4, CURRENT),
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
    assert_eq!(attempts, ["1", "2"].repeat(4));
}

#[test]
fn the_share_moves_away_from_an_arm_whose_worker_is_sent_back_every_time() {
    let too_few_to_tell = 2 * ENOUGH;
    let factory = with_issues(too_few_to_tell + 1);
    for unit in 1..=too_few_to_tell {
        if unit % 2 == 1 {
            factory.session(wrote()).session(finds()).session(stops());
        } else {
            factory
                .session(SessionPlan::writes(&format!("{unit}.txt"), "hello"))
                .session(passes());
        }
    }
    factory.session(stops());
    SECOND_ARM.set(Some(second(50)));
    let (_, logged) = captured(|| factory.work());
    let shares: BTreeMap<usize, u8> = logged
        .named("arm.picked")
        .iter()
        .map(|picked| {
            let share = picked["share"].parse().unwrap();
            (picked["unit"].parse().unwrap(), share)
        })
        .collect();
    let mut expected = vec![50; too_few_to_tell];
    expected.push(LEAST);
    assert_eq!(shares.into_values().collect::<Vec<_>>(), expected);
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
    let factory = with_issues(8);
    for _ in 0..8 {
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
}
