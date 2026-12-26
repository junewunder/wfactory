use std::collections::BTreeSet;

use os::JobSpec;
use tracker::{Tracker, UnitId};
use wf::{Outcome, Value, json};

use super::support::{self, Reading, Readings};
use super::{
    ASKED_WHAT_ELSE, FAILED, Factory, SessionPlan, Submitted, finds, passes, stops, wrote,
    wrote_repaired_and_fixed, wrote_repaired_and_fixed_reading,
};
use crate::arm;
use crate::arm::tests::standing::one_candidate_per_kind_of_change;
use crate::intake::tests::WHY_IT_WAS_ASKED;

pub(super) fn given_while(work: impl FnOnce()) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.db");
    let (layer, guard) =
        logdb::open(&path, "arms".into(), |error| panic!("cannot log: {error}")).unwrap();
    support::captured(|| {
        test_log::captured_by(layer, work);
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
fn a_payload_that_names_the_arm_it_would_get_anyway_is_told_from_one_that_names_none() {
    let named_by = |payload: Value| {
        let factory = Factory::with_payload(&[], None, &payload);
        let mut store = factory.harness.store();
        let unit = Tracker::new(&mut store).show(UnitId(1)).unwrap().0;
        arm::named_by(&unit).unwrap().unwrap()
    };
    let current = arm::named(None).unwrap();
    assert_eq!(current.name, arm::CURRENT);
    assert_eq!(named_by(json!({"repo": "o/r", "number": 42})), None);
    assert_eq!(
        named_by(json!({"repo": "o/r", "number": 42, "arm": arm::CURRENT})),
        Some(current)
    );
}

#[test]
fn an_issue_planned_by_three_agents_lands_and_its_fix_session_is_told_of_the_other_plans() {
    let payload = json!({"repo": "o/r", "number": 42, "arm": "current+three-plans"});
    let factory = Factory::with_payload(&[], None, &payload);
    for plan in ["say hello", "say hi", "wave"] {
        factory.session(SessionPlan::says(Submitted::Done, plan));
    }
    assert_eq!(
        wrote_repaired_and_fixed(&factory),
        ["claude"; 9 + ASKED_WHAT_ELSE]
    );
    let starts = support::starts_of(&factory.harness, "claude");
    for planner in &starts[..3] {
        assert_eq!(
            support::arg_after(planner, "--permission-mode"),
            Some("dontAsk"),
            "Start a planner read-only"
        );
    }
    let fix = support::prompt_of(&starts[7 + ASKED_WHAT_ELSE]);
    for part in [
        "If a review's findings are among what the pull request needs",
        "`.wf-gathered/plan-3.md`",
        "git restore --source=\"$(git merge-base HEAD origin/main)\"",
    ] {
        assert!(fix.contains(part), "{part}: {fix}");
    }
}

#[test]
fn each_session_after_a_refused_fix_is_told_to_read_the_plans_not_built() {
    let payload = json!({"repo": "o/r", "number": 42, "arm": "current+three-plans"});
    let factory = Factory::with_payload(&[], None, &payload);
    std::fs::write(factory.gh_state.join("checks"), FAILED).unwrap();
    for plan in ["say hello", "say hi", "wave"] {
        factory.session(SessionPlan::says(Submitted::Done, plan));
    }
    factory
        .session(SessionPlan {
            submits: vec![(Submitted::Done, "Built from plan 2. It is short.".into())],
            ..wrote()
        })
        .session(passes())
        .session(SessionPlan::done("refused"))
        .session(finds())
        .session(SessionPlan::done("refused again"))
        .session(SessionPlan::says(Submitted::Fix, "still too quiet"))
        .session(stops());
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    let starts = support::starts_of(&factory.harness, "claude");
    assert_eq!(starts.len(), 10 + 2 * ASKED_WHAT_ELSE);
    for (at, findings) in [
        (7 + ASKED_WHAT_ELSE, "say it louder"),
        (9 + 2 * ASKED_WHAT_ELSE, "still too quiet"),
    ] {
        let prompt = support::prompt_of(&starts[at]);
        let (told, needed) = prompt.split_once(lane::FIX_HEADING).unwrap();
        assert!(needed.contains(lane::REFUSED_FIX_FINDINGS), "{prompt}");
        assert!(needed.contains(findings), "{prompt}");
        for part in [
            "If a review's findings are among what the pull request needs",
            "read what it was not built from: `.wf-gathered/plan-1.md`, `.wf-gathered/plan-3.md`.",
            "git restore --source=",
        ] {
            assert!(told.contains(part), "{part}: {told}");
        }
        assert!(!told.contains("sent this work back"), "{told}");
    }
}

const EACH_KIND_OF_CHANGE_AT_ONCE: &str = "current+cue-machine-first+model-claude-test-1+no-ask-before-done+no-first-inputs+no-job-build+no-rule-machine-first+no-tool-job";

struct Landed {
    factory: Factory,
    asked: Vec<String>,
    read: Vec<Reading>,
    given: Vec<Value>,
}

impl Landed {
    fn under(arm: &str) -> Landed {
        let payload = json!({"repo": "o/r", "number": 42, "arm": arm});
        let factory = Factory::with_payload(&["worker-codex"], None, &payload);
        let readings = Readings::default();
        let mut asked = Vec::new();
        let given = given_while(|| {
            asked = wrote_repaired_and_fixed_reading(&factory, Some(&readings));
        });
        let read = readings.lock().unwrap().clone();
        Landed {
            factory,
            asked,
            read,
            given,
        }
    }

    fn sessions(&self) -> Vec<JobSpec> {
        support::starts_of(&self.factory.harness, "claude")
    }

    fn reviews_settings_and_gates(&self) -> impl PartialEq + std::fmt::Debug + use<> {
        let sessions = self.sessions();
        let reviews = [1, 3 + ASKED_WHAT_ELSE, 5 + ASKED_WHAT_ELSE].map(|at| {
            let review = &sessions[at];
            let model = support::arg_after(review, "--model").map(String::from);
            (without_commits(support::prompt_of(review)), model)
        });
        let settings: Vec<Option<String>> = sessions
            .iter()
            .map(|start| support::arg_after(start, "--settings").map(String::from))
            .collect();
        let gates: Vec<Vec<String>> = self
            .factory
            .harness
            .os
            .starts()
            .iter()
            .filter(|start| !start.command.iter().any(|word| word == "claude"))
            .map(|start| start.command.clone())
            .collect();
        (reviews, settings, gates)
    }

    fn every_session_was_claudes_and_no_plan_was_read(&self) {
        assert_eq!(self.asked, ["claude"; 6 + ASKED_WHAT_ELSE]);
        assert_eq!(self.factory.body().matches("Review").count(), 0);
        let observed: i64 = self
            .factory
            .harness
            .sql()
            .query_row(
                "SELECT count(*) FROM effect WHERE kind = 'observe' AND json_extract(input, '$.name') NOT IN (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                [
                    goals::TOLD_OWNER,
                    crate::gate_shown::OBSERVED,
                    crate::guide::OBSERVED,
                    crate::judge_changes::OBSERVED,
                    crate::no_change::OBSERVED,
                    crate::review_guides::OBSERVED,
                    crate::splitting::OBSERVED,
                    crate::unit_usage::OBSERVED,
                ],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(observed, 0);
    }

    fn every_session_read_one_record_with_the_parents_reason(&self) {
        let named = |name: &str| -> Vec<&str> {
            self.read
                .iter()
                .filter(|one| one.path.ends_with(name))
                .map(|one| one.content.as_str())
                .collect()
        };
        let records = named(crate::ASSIGNMENT);
        assert_eq!(
            records.len() + ASKED_WHAT_ELSE,
            self.asked.len(),
            "{:?}",
            self.read
        );
        assert!(records[0].contains(WHY_IT_WAS_ASKED), "{}", records[0]);
        assert!(
            records.iter().all(|record| *record == records[0]),
            "{records:?}"
        );
        assert_eq!(
            named(crate::corrections::GATHERED),
            [""; 0],
            "Name no corrections to a session whose goal has none"
        );
    }

    fn every_journaled_session_opens_with_a_prompt_the_arm_logged_and_a_replay_logs_it_unchanged(
        &self,
    ) {
        let prompts: Vec<String> = self
            .factory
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
                let from = self.given.iter().find(|given| opens(prompt, given));
                from.unwrap_or_else(|| panic!("no arm.given for {prompt}"))["task"]
                    .as_str()
                    .unwrap()
            })
            .collect();
        assert_eq!(tasks, ["work", "work", "fix"]);
        let distinct: BTreeSet<String> = self.given.iter().map(Value::to_string).collect();
        assert_eq!(distinct.len(), 3, "{distinct:#?}");
        assert!(
            self.given.len() > distinct.len(),
            "the wait on the pull request replays the attempt"
        );
    }
}

#[test]
fn an_issue_lands_with_claude_alone_and_every_arm_is_reviewed_checked_and_landed_the_same_way() {
    let kinds_of_parts = |name: &str| -> BTreeSet<String> {
        let [current, changed] =
            [arm::CURRENT, name].map(|name| arm::named(Some(name.to_owned())).unwrap());
        let parts = current.parts_that_differ(&changed);
        parts
            .iter()
            .filter_map(|part| part.split(' ').next())
            .map(String::from)
            .collect()
    };
    let every_kind: BTreeSet<String> = one_candidate_per_kind_of_change()
        .into_iter()
        .flat_map(kinds_of_parts)
        .collect();
    assert_eq!(
        kinds_of_parts(EACH_KIND_OF_CHANGE_AT_ONCE),
        every_kind,
        "Land one issue under an arm that differs in each kind of part"
    );

    let current = Landed::under(arm::CURRENT);
    current.every_session_was_claudes_and_no_plan_was_read();
    current.every_session_read_one_record_with_the_parents_reason();
    current
        .every_journaled_session_opens_with_a_prompt_the_arm_logged_and_a_replay_logs_it_unchanged(
        );
    let steps = current.reviews_settings_and_gates();
    assert!(
        format!("{steps:?}").contains("Review the change for"),
        "{steps:?}"
    );

    let changed = Landed::under(EACH_KIND_OF_CHANGE_AT_ONCE);
    assert_eq!(changed.reviews_settings_and_gates(), steps);
    changed
        .every_journaled_session_opens_with_a_prompt_the_arm_logged_and_a_replay_logs_it_unchanged(
        );
    let [plain, given] =
        [&current, &changed].map(|landed| support::prompt_of(&landed.sessions()[0]));
    assert_ne!(plain, given, "the payload's arm words the work");
}

pub(super) fn without_commits(text: String) -> String {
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
