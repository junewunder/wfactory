#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use lane::{Clock, Cx, Submitted, UnitsOfCommit, units_of_commit};
use support::{Harness, SessionPlan, ask, git};
use tracker::{NewUnit, Tracker, UnitId};

fn commits(tree: &Path, message: &str) -> String {
    let who = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
    let commit = ["commit", "-q", "--allow-empty", "-m", message];
    git(tree, &[&who[..], &commit].concat());
    git(tree, &["rev-parse", "HEAD"])
}

fn units(harness: &Harness, commit: &str) -> UnitsOfCommit {
    let limit = Duration::from_secs(60);
    units_of_commit(&harness.sql(), &harness.root, commit, limit).unwrap()
}

fn the_unit() -> UnitsOfCommit {
    UnitsOfCommit {
        units: BTreeSet::from([UnitId(1)]),
        ..UnitsOfCommit::default()
    }
}

#[test]
fn every_commit_a_unit_made_is_its_own_and_none_that_came_into_its_branch_is() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let before = git(&workspace.path, &["rev-parse", "HEAD"]);
    let by_the_session = commits(&workspace.path, "on the way");
    let by_a_person = commits(&harness.root, "by a person");
    let who = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
    let merge = ["merge", "-q", "--no-ff", "-m", "bring it in", &by_a_person];
    git(&workspace.path, &[&who[..], &merge].concat());

    assert_eq!(units(&harness, &by_the_session), the_unit());

    harness.plan(SessionPlan {
        writes: vec![(String::from("a"), String::from("a"))],
        ..SessionPlan::says(Submitted::Done, "Wrote a.")
    });
    cx.session(&workspace, &ask("fix it")).unwrap();
    let handed_in = git(&harness.root, &["rev-parse", &harness.branch(1)]);
    for its in [&handed_in, &by_the_session] {
        assert_eq!(units(&harness, its), the_unit());
    }
    for anothers in [&before, &by_a_person] {
        assert_eq!(units(&harness, anothers), UnitsOfCommit::default());
    }
}

#[test]
fn a_claim_names_its_unit_by_the_key_in_its_trailer_also_when_this_state_has_no_such_unit() {
    let harness = Harness::new();
    let key = "github:o/r#7";
    let new = NewUnit {
        title: "fix the greeting",
        kind: "unit",
        ..NewUnit::default()
    };
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.ensure(key, &new, harness.clock.now()).unwrap();
    let claims = |key: &str| {
        let message = format!("Take it\n\n{}: {key}", lane::CLAIM_TRAILER);
        commits(&harness.root, &message)
    };
    assert_eq!(units(&harness, &claims(key)), the_unit());
    let elsewhere = units(&harness, &claims("github:o/r#8"));
    let named = BTreeSet::from([String::from("github:o/r#8")]);
    assert_eq!(
        (elsewhere.units.len(), elsewhere.claimed_elsewhere),
        (0, named)
    );
}
