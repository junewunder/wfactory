use std::collections::BTreeSet;

use tracing_subscriber::layer::SubscriberExt;
use wf::{Outcome, Value, json};

use super::{Factory, support, wrote_repaired_and_fixed};
use crate::arm;
use crate::arm::tests::standing::one_candidate_per_kind_of_change;

pub(super) fn given_while(work: impl FnOnce()) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.db");
    let (layer, guard) =
        logdb::open(&path, "arms".into(), |error| panic!("cannot log: {error}")).unwrap();
    support::captured(|| {
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), work);
    });
    drop(guard);
    logdb::Reader::open(&path, None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some("arm.given".into()),
            limit: 1000,
            ..logdb::Filter::default()
        })
        .unwrap()
        .into_iter()
        .map(|event| event.fields)
        .collect()
}

fn opens(prompt: &str, given: &Value) -> bool {
    given["prompt_bytes"]
        .as_u64()
        .and_then(|bytes| prompt.get(..usize::try_from(bytes).unwrap()))
        .is_some_and(|start| given["prompt_sha256"] == arm::sha256(start))
}

#[test]
fn every_journaled_session_opens_with_a_prompt_an_arm_logged_and_a_replay_logs_it_unchanged() {
    let factory = Factory::new(&[], None);
    let given = given_while(|| {
        wrote_repaired_and_fixed(&factory);
    });
    let prompts: Vec<String> = factory
        .harness
        .sql()
        .prepare(
            "SELECT json_extract(input, '$.prompt') FROM effect WHERE kind = 'session' ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let tasks: Vec<&str> = prompts
        .iter()
        .map(|prompt| {
            let from = given.iter().find(|given| opens(prompt, given));
            from.unwrap_or_else(|| panic!("no arm.given for {prompt}"))["task"]
                .as_str()
                .unwrap()
        })
        .collect();
    assert_eq!(tasks, ["work", "work", "fix"]);
    let distinct: BTreeSet<String> = given.iter().map(Value::to_string).collect();
    assert_eq!(distinct.len(), 3, "{distinct:#?}");
    assert!(
        given.len() > distinct.len(),
        "the wait on the pull request replays the attempt"
    );
}

#[test]
fn a_payload_naming_an_unknown_arm_cannot_be_worked_and_is_told_the_arms() {
    let factory = Factory::with_payload(
        &[],
        None,
        &json!({"repo": "o/r", "number": 42, "arm": "curent"}),
    );
    let settled = factory.work();
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("\"curent\""), "{why}");
    for arm in arm::bases() {
        assert!(why.contains(&arm.name), "{why}");
    }
    assert!(factory.asked().is_empty());
}

#[test]
fn an_arm_that_takes_a_plan_first_starts_no_session_outside_a_trial() {
    let payload = json!({"repo": "o/r", "number": 42, "arm": "current+plan-first"});
    let factory = Factory::with_payload(&[], None, &payload);
    let settled = factory.work();
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("trial run"), "{why}");
    assert!(factory.asked().is_empty());
}

#[test]
fn a_payload_may_name_the_arm_it_gets_without_one() {
    let first_asked = |payload: Value| {
        let factory = Factory::with_payload(&[], None, &payload);
        wrote_repaired_and_fixed(&factory);
        support::prompt_of(&support::starts_of(&factory.harness, "claude")[0])
    };
    assert_eq!(
        first_asked(json!({"repo": "o/r", "number": 42, "arm": arm::CURRENT})),
        first_asked(json!({"repo": "o/r", "number": 42})),
    );
}

#[test]
fn every_arm_is_reviewed_checked_and_landed_the_same_way() {
    let steps_under = |arm: &str| {
        let payload = json!({"repo": "o/r", "number": 42, "arm": arm});
        let factory = Factory::with_payload(&[], None, &payload);
        wrote_repaired_and_fixed(&factory);
        let starts = support::starts_of(&factory.harness, "claude");
        let reviews: Vec<String> = [1, 4, 6]
            .map(|at| support::prompt_of(&starts[at]))
            .into_iter()
            .map(without_commits)
            .collect();
        let settings: Vec<Option<String>> = starts
            .iter()
            .map(|start| {
                let at = start.command.iter().position(|word| word == "--settings")?;
                start.command.get(at + 1).cloned()
            })
            .collect();
        let gates = factory
            .harness
            .os
            .starts()
            .iter()
            .filter(|start| !start.command.iter().any(|word| word == "claude"))
            .map(|start| start.command.clone())
            .collect::<Vec<_>>();
        (reviews, settings, gates)
    };
    let current = steps_under(arm::CURRENT);
    assert!(
        current.0[0].contains("Review the change for"),
        "{current:?}"
    );
    for name in [arm::MINIMAL]
        .into_iter()
        .chain(one_candidate_per_kind_of_change())
    {
        assert_eq!(steps_under(name), current, "{name}");
    }
}

fn without_commits(text: String) -> String {
    text.split_inclusive(|it: char| !it.is_ascii_alphanumeric())
        .map(|word| {
            let is_commit = word.len() > 30
                && word
                    .chars()
                    .all(|it| it.is_ascii_hexdigit() || !it.is_alphanumeric());
            if is_commit { "COMMIT " } else { word }
        })
        .collect()
}
