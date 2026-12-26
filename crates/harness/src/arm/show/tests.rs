#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use super::*;
use crate::arm::tests::standing::one_candidate_per_kind_of_change;
use crate::arm::{MINIMAL, Wording};
use crate::guide::tests::{all_called_for, names as guide_names};
use crate::rules::Rules;
use crate::{cargo_jobs, rules};

fn arm(name: &str) -> Arm {
    named(Some(name.to_owned())).unwrap()
}

fn current() -> Arm {
    Catalog::offered().current()
}

fn shown(name: &str) -> Shown {
    Shown::of(&arm(name), worker::claude()).unwrap()
}

fn found(fingerprint: &str) -> Result<Arm> {
    with_fingerprint(fingerprint, &worker::claude()).map(|(arm, _)| arm)
}

#[test]
fn the_prompt_shown_is_the_one_a_sessions_ask_is_sent_with() {
    for name in [CURRENT, MINIMAL]
        .into_iter()
        .chain(one_candidate_per_kind_of_change())
    {
        let ask = arm(name).ask(Session {
            unit: UnitId(7),
            attempt: 1,
            task: Task::Work {
                issue: "github:OWNER/REPO#1",
                feedback: "",
            },
            picked_worker: None,
            issue: placeholder(ASSIGNMENT).unwrap(),
            pictures: &[],
            corrections: None,
            previous: None,
            guides_called_for: &all_called_for(),
            plans: None,
        });
        let shown = shown(name);
        assert_eq!(shown.sent_prompt, ask.prompt_as_sent(), "{name}");
        assert!(shown.human().ends_with(&ask.prompt_as_sent()), "{name}");
        assert_eq!(shown.prompt_bytes, ask.prompt.len(), "{name}");
    }
}

#[test]
fn each_part_of_current_is_shown_with_its_size() {
    let shown = shown(CURRENT);
    let human = shown.human();
    let (parts, _) = human.split_once("Prompt for a first attempt").unwrap();
    for rule in Rules::all().iter() {
        let line = format!(
            "{}  {}  ({} bytes)",
            rule.id,
            rule.sentence,
            rule.sentence.len()
        );
        assert!(parts.contains(&line), "{line}: {parts}");
    }
    for job in cargo_jobs() {
        let line = format!("{}  {}", job.name, lane::shell_join(&job.command));
        assert!(parts.contains(&line), "{line}: {parts}");
    }
    for part in [
        "xtask_check  cargo xtask check  limit 30m",
        "test  cargo test  limit 30m",
        "a work session: assignment.json, corrections.json, previous.json",
        "a fix session: assignment.json, corrections.json\n",
        "machine-first  never given until junewunder/wfactory#654 is closed: ",
        "every other guide of the checkout a session works in  at its own cue: ",
        crate::CLAUDE_MODEL,
        "Differences from current: none",
    ] {
        assert!(parts.contains(part), "{part}: {parts}");
    }
    assert_eq!(shown.rules_bytes, rules::text().len());
    for bytes in [
        shown.checks_bytes,
        shown.jobs_bytes,
        shown.first_inputs_bytes,
    ] {
        assert!(bytes > 0);
    }
    assert!(shown.jobs.iter().all(|job| job.bytes > job.name.len()));
}

#[test]
fn a_candidate_differs_from_current_in_exactly_the_change_it_is_named_for() {
    let single = all_but_models(&current())
        .into_iter()
        .chain(["model-claude-test-1".to_owned()]);
    for change in single {
        let shown = shown(&format!("{CURRENT}{THEN}{change}"));
        assert!(
            shown
                .human()
                .contains(&format!("Differences from current:\n  {change}\n\n")),
            "{change}"
        );
        assert_eq!(
            shown.differences_from_current,
            Differences {
                changes: vec![change],
                no_change_names: Vec::new(),
            }
        );
    }
}

#[test]
fn what_a_candidate_is_given_is_named_where_it_differs() {
    let moments = [
        ("up-front", "up front"),
        ("cue", "behind a cue"),
        ("edit", "at the first edit"),
    ];
    for (form, says) in moments {
        let human = shown(&format!("current+{form}-machine-first")).human();
        assert!(human.contains(&format!("machine-first  {says}")), "{human}");
    }
    let hiding = shown("current+no-tool-job").human();
    assert!(hiding.contains("Worker claude-without-job: "), "{hiding}");
    assert!(hiding.contains("wf's tool job hidden"), "{hiding}");
    let model = shown("current+model-claude-test-1").human();
    assert!(model.contains("Worker default: claude-test-1"), "{model}");
    let planned = shown("current+plan-first").human();
    assert!(planned.contains("Tool plan, "), "{planned}");
    let three_plans = shown("current+three-plans");
    let human = three_plans.human();
    for part in ["Planners: 3 read-only sessions", "Plan how to resolve"] {
        assert!(human.contains(part), "{part}: {human}");
    }
    for planner in 1..=3 {
        let file = format!("`.wf-gathered/plan-{planner}.md`");
        assert!(three_plans.sent_prompt.contains(&file), "{file}: {human}");
    }
}

#[test]
fn minimal_differs_in_each_rule_and_job_it_lacks_and_in_its_first_inputs() {
    let minimal = arm(MINIMAL);
    let kept: BTreeSet<&str> = minimal.rules.iter().map(|rule| rule.id).collect();
    let rules = Rules::all();
    let mut lacks: Vec<String> = rules
        .iter()
        .filter(|rule| !kept.contains(rule.id))
        .map(|rule| format!("no-rule-{}", rule.id))
        .chain(
            cargo_jobs()
                .into_iter()
                .map(|job| format!("no-job-{}", job.name)),
        )
        .collect();
    lacks.sort_unstable();
    let Differences {
        changes,
        no_change_names,
    } = shown(MINIMAL).differences_from_current;
    assert_eq!(changes, lacks);
    assert_eq!(
        no_change_names,
        [
            "a work session's first inputs are assignment.json, not assignment.json, corrections.json, previous.json",
            "a fix session's first inputs are assignment.json, not assignment.json, corrections.json",
            "guides: not the same, and no change says how",
        ]
    );
    let human = shown(MINIMAL).human();
    for guide in guide_names() {
        let line = format!("\n  {guide}  never given\n");
        assert!(human.contains(&line), "{line}: {human}");
    }
}

#[test]
fn a_difference_no_change_can_name_is_still_told() {
    let mut other_job = current();
    other_job.jobs[1].command.push("--release".to_owned());
    let reworded = Arm {
        wording: Wording {
            fix: "Fix.",
            ..current().wording
        },
        ..current()
    };
    let hurried = Arm {
        time_limit: SignedDuration::from_mins(1),
        ..current()
    };
    for (arm, what) in [
        (other_job, "jobs"),
        (reworded, "wording"),
        (hurried, "time limit"),
    ] {
        let Differences {
            changes,
            no_change_names,
        } = Differences::between(&current(), &arm);
        assert!(changes.is_empty(), "{changes:?}");
        assert!(
            matches!(&no_change_names[..], [only] if only.starts_with(what)),
            "{what}: {no_change_names:?}"
        );
    }
}

#[test]
fn a_fingerprint_finds_each_standing_arm_and_each_with_one_change() {
    for base in bases() {
        let changed: Vec<Arm> = with_one_change(&base).collect();
        assert!(!changed.is_empty());
        let in_capitals = base.fingerprint(&worker::claude()).to_uppercase();
        assert_eq!(found(&in_capitals).unwrap().name, base.name);
        for wanted in std::iter::once(base).chain(changed) {
            let fingerprint = wanted.fingerprint(&worker::claude());
            assert_eq!(found(&fingerprint).unwrap().name, wanted.name);
        }
    }
    for name in one_candidate_per_kind_of_change() {
        let found = found(&arm(name).fingerprint(&worker::claude())).map(|arm| arm.name);
        if name.contains("model-") {
            assert!(found.is_err(), "{found:?}");
        } else {
            assert_eq!(found.unwrap(), name);
        }
    }
}

#[test]
fn a_fingerprint_finds_the_arm_and_the_effort_that_was_set_for_its_session() {
    let low = worker::claude().effort(Effort::Low);
    let fingerprint = arm(MINIMAL).fingerprint(&low);
    let (arm, worker) = with_fingerprint(&fingerprint, &worker::claude()).unwrap();
    assert_eq!(arm.name, MINIMAL);
    let shown = Shown::of(&arm, worker).unwrap();
    assert_eq!(shown.fingerprint, fingerprint);
    assert!(shown.human().contains("at effort low"));
}
