#![allow(clippy::unwrap_used)]

use super::*;

fn plans() -> Plans {
    ThreePlans::offered()
        .handed_with(|name| serde_json::from_value(json!({"name": name, "bytes": 0})))
        .unwrap()
}

#[test]
fn the_plan_a_report_names_is_read_from_its_line_and_from_nothing_else() {
    for (report, named) in [
        ("Built from plan 2. It has 3 steps fewer.", &[2][..]),
        ("**Built from plan 2**\n\nIt is short.", &[2]),
        (
            "Say hello.\n\n## Built from plans 3 and 1: both fit",
            &[1, 3],
        ),
        ("built from plans 1, 2 and 3", &[1, 2, 3]),
        ("Built from `plan-3.md`.", &[3]),
        ("Built from plan-3.md, since it is short", &[3]),
        ("Plan 2 was the best of the 3.", &[]),
        ("", &[]),
    ] {
        assert_eq!(built_from(report), named, "{report:?}");
    }
}

#[test]
fn the_other_plans_are_shown_from_the_second_refusal_on_and_once_for_each() {
    let mut plans = plans();
    plans.built_from = vec![2];
    assert_eq!(plans.before_a_repair("Fix it."), "Fix it.");
    plans.sent_back();
    assert_eq!(plans.before_a_repair("Fix it."), "Fix it.");
    for times in ["2 times", "3 times"] {
        plans.sent_back();
        let told = plans.before_a_repair("Fix it.");
        for part in [
            times,
            "not built from: `.wf-gathered/plan-1.md`, `.wf-gathered/plan-3.md`.",
            "\n\nFix it.",
        ] {
            assert!(told.contains(part), "{part}: {told}");
        }
        assert!(!told.contains("plan-2.md"), "{told}");
        assert_eq!(
            plans.before_a_repair("The gate failed."),
            "The gate failed."
        );
    }
}

#[test]
fn every_plan_is_shown_again_when_none_or_all_of_them_were_built() {
    for built_from in [vec![], vec![1, 2, 3]] {
        let mut plans = plans();
        plans.built_from = built_from;
        plans.sent_back();
        plans.sent_back();
        let told = plans.before_a_repair("Fix it.");
        for planner in 1..=3 {
            assert!(told.contains(&format!("plan-{planner}.md")), "{told}");
        }
        assert!(told.contains("read every plan again"), "{told}");
    }
}

#[test]
fn a_unit_an_owners_session_holds_gets_no_planners() {
    let now = jiff::Timestamp::UNIX_EPOCH;
    let owners = format!("{}s1", lane::CLAUDE_HOLDER_PREFIX);
    for (holder, held) in [("lane-1", false), (owners.as_str(), true)] {
        let state = tempfile::tempdir().unwrap();
        let mut store =
            Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        let mut tracker = tracker::Tracker::new(&mut store);
        let unit = tracker.add("Say hello", "", "issue", now).unwrap();
        tracker
            .claim(holder, SignedDuration::from_mins(5), now)
            .unwrap()
            .unwrap();
        let expected = if held {
            SoFar::HeldByAnOwnersSession
        } else {
            SoFar::None
        };
        assert_eq!(so_far(state.path(), unit, 1, ""), Ok(expected), "{holder}");
    }
}
