#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use lane::{Clock, Cx, Submitted, UnitsOfCommit, units_of_commit};
use support::{Harness, SessionPlan, TTL, ask, fix_and_check, git, push_elsewhere, remote_head};
use tracker::{Claim, NewFence, NewUnit, Outside, Tracker, UnitId};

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

#[test]
fn a_commit_that_is_no_longer_here_is_known_by_what_is_on_record_alone() {
    let harness = Harness::new();
    harness.claim("fix the greeting");
    let gone = "1".repeat(40);
    assert_eq!(units(&harness, &gone), UnitsOfCommit::default());
    harness
        .sql()
        .execute(
            "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks) VALUES (1, 1, ?1, ?1, 0, '{}', '[]')",
            [&gone],
        )
        .unwrap();
    assert_eq!(units(&harness, &gone), the_unit());
}

fn hands_in(harness: &Harness, claim: &Claim, file: &str) -> lane::Workspace {
    harness.plan(SessionPlan::writes(file, file));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    cx.session(&workspace, &ask("fix it")).unwrap();
    workspace
}

fn moves_main(harness: &Harness, files: &[&str]) -> Vec<String> {
    let mut made = vec![remote_head(harness)];
    for file in files {
        push_elsewhere(&harness.origin, file, file);
        made.push(remote_head(harness));
    }
    made
}

fn is_nobodys(harness: &Harness, commits: &[String]) {
    for commit in commits {
        let subject = git(&harness.root, &["log", "-1", "--format=%h %s", commit]);
        assert_eq!(
            units(harness, commit),
            UnitsOfCommit::default(),
            "{subject}"
        );
    }
}

#[test]
fn a_retry_that_goes_on_from_its_older_branch_makes_no_commit_of_the_main_below_it_its_own() {
    let harness = Harness::new();
    let mut on_main = moves_main(&harness, &["one"]);
    let first = harness.claim("fix the greeting");
    let workspace = hands_in(&harness, &first, "a");
    let by_the_first = git(&workspace.path, &["rev-parse", "HEAD"]);
    on_main.extend(moves_main(&harness, &["two", "three"]));
    harness.clock.suspend(TTL + TTL);
    let second = harness.claim_next("lane");
    assert_eq!(second.unit.attempt, 2);
    let workspace = hands_in(&harness, &second, "b");
    assert_eq!(workspace.head, by_the_first);
    let on_the_way = git(&workspace.path, &["rev-parse", "HEAD"]);
    let by_the_second = commits(&workspace.path, "on the way");
    for its in [&by_the_first, &on_the_way, &by_the_second] {
        assert_eq!(units(&harness, its), the_unit());
    }
    is_nobodys(&harness, &on_main);
}

#[test]
fn a_rebase_makes_no_commit_it_went_over_the_units_own() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    for its in ["one of its own", "another"] {
        commits(&workspace.path, its);
    }
    let mut on_main = moves_main(&harness, &["one", "two"]);
    let lane::Rebase::Onto { head, .. } = cx.rebase_onto_tip(&workspace).unwrap() else {
        panic!("the rebase conflicted");
    };
    let below = git(&workspace.path, &["rev-parse", "HEAD~1"]);
    for its in [&head, &below] {
        assert_eq!(units(&harness, its), the_unit());
    }
    is_nobodys(&harness, &on_main);

    on_main.extend(moves_main(&harness, &["three", "four"]));
    let who = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
    let pull = ["pull", "-q", "--rebase", "origin", "main"];
    git(&workspace.path, &[&who[..], &pull].concat());
    let head = git(&workspace.path, &["rev-parse", "HEAD"]);
    assert_eq!(units(&harness, &head), the_unit());
    is_nobodys(&harness, &on_main);
}

#[test]
fn the_commits_a_unit_starts_from_are_not_its_own() {
    let harness = Harness::new();
    git(&harness.root, &["switch", "-q", "-c", "by-a-person"]);
    let theirs = ["one", "two"].map(|message| commits(&harness.root, message));
    git(&harness.root, &["switch", "-q", "main"]);
    let new = NewUnit {
        title: "go on from here",
        kind: "unit",
        starts_from: Some(&theirs[1]),
        ..NewUnit::default()
    };
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.add_unit(&new, harness.clock.now()).unwrap();
    let claim = harness.claim_next("lane");
    let workspace = hands_in(&harness, &claim, "a");
    let its = commits(&workspace.path, "on the way");
    assert_eq!(units(&harness, &its), the_unit());
    is_nobodys(&harness, &theirs);
}

fn makes_its_workspace(harness: &Harness, claim: &Claim) -> lane::Workspace {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    Cx::new(&mut setup, claim).workspace().unwrap()
}

fn dies_with_work_left(harness: &Harness, claim: &Claim, file: &str) -> String {
    let workspace = makes_its_workspace(harness, claim);
    let committed = commits(&workspace.path, "on the way");
    std::fs::write(workspace.path.join(file), "half").unwrap();
    harness.clock.suspend(TTL + TTL);
    committed
}

#[test]
fn what_attempts_that_died_left_is_the_units_once_a_later_one_goes_on_from_it_and_lands_it() {
    let harness = Harness::new();
    let mut on_main = moves_main(&harness, &["one"]);
    let first = harness.claim("fix the greeting");
    let mut its = vec![dies_with_work_left(&harness, &first, "half")];
    on_main.extend(moves_main(&harness, &["two"]));
    let second = harness.claim_next("lane");
    its.push(dies_with_work_left(&harness, &second, "more"));
    let kept_by_the_second = git(&harness.root, &["rev-parse", &format!("{}^", its[1])]);
    let third = harness.claim_next("lane");
    assert_eq!(third.unit.attempt, 3);
    let kept_by_the_third = makes_its_workspace(&harness, &third).head;
    for (kept, below) in [
        (&kept_by_the_second, &its[0]),
        (&kept_by_the_third, &its[1]),
    ] {
        let parent = git(&harness.root, &["rev-parse", &format!("{kept}^")]);
        assert_eq!(&parent, below, "the work left in the tree was committed");
    }
    its.extend([kept_by_the_second, kept_by_the_third]);
    for its in &its {
        assert_eq!(units(&harness, its), the_unit());
    }
    is_nobodys(&harness, &on_main);
}

#[test]
fn what_a_dead_attempt_left_is_still_the_units_when_its_landing_puts_it_on_main_as_it_is() {
    let harness = Harness::new();
    let on_main = moves_main(&harness, &["one"]);
    let first = harness.claim("fix the greeting");
    let committed = dies_with_work_left(&harness, &first, "half");
    let second = harness.claim_next("lane");
    let kept = makes_its_workspace(&harness, &second).head;
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let landed = fix_and_check(&mut Cx::new(&mut setup, &second), &second.unit).unwrap();
    assert!(matches!(landed, lane::Outcome::Landed(_)), "{landed:?}");
    git(&harness.root, &["fetch", "-q", "origin"]);
    let line = git(
        &harness.root,
        &["rev-list", "--first-parent", "origin/main"],
    );
    for its in [&committed, &kept] {
        assert!(line.contains(its.as_str()), "it landed as it was");
        assert_eq!(units(&harness, its), the_unit());
    }
    is_nobodys(&harness, &on_main);
}

fn claims_with_a_fence(harness: &Harness, key: &str) -> Claim {
    let message = format!("Take it\n\n{}: {key}", lane::CLAIM_TRAILER);
    git(&harness.root, &["switch", "-q", "--detach", "origin/main"]);
    let claim = commits(&harness.root, &message);
    git(&harness.root, &["switch", "-q", "main"]);
    let fence = NewFence {
        repo: String::from("o/r"),
        issue: 7,
        claim,
    };
    let outside = Outside::new(key, "fix the greeting", "unit");
    Tracker::new(&mut harness.store())
        .claim_outside_fenced("lane", TTL, harness.clock.now(), &outside, &fence)
        .unwrap()
        .unwrap()
}

#[test]
fn a_merge_that_keeps_work_beside_the_claim_is_the_units_and_so_is_the_work_its_attempts_left() {
    let harness = Harness::new();
    let on_main = moves_main(&harness, &["one"]);
    git(&harness.root, &["fetch", "-q", "origin"]);
    git(&harness.root, &["switch", "-q", "-c", "by-a-person"]);
    let theirs = commits(&harness.root, "where it starts");
    let key = "github:o/r#7";
    let new = NewUnit {
        title: "fix the greeting",
        kind: "unit",
        starts_from: Some(&theirs),
        ..NewUnit::default()
    };
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.ensure(key, &new, harness.clock.now()).unwrap();
    let first = claims_with_a_fence(&harness, key);
    let workspace = makes_its_workspace(&harness, &first);
    let second_parent = |merge: &str| git(&harness.root, &["rev-parse", &format!("{merge}^2")]);
    assert_eq!(second_parent(&workspace.head), theirs);
    assert_eq!(units(&harness, &workspace.head), the_unit());

    git(&workspace.path, &["reset", "-q", "--hard", "origin/main"]);
    let without_the_claim = commits(&workspace.path, "on the way");
    std::fs::write(workspace.path.join("half"), "half").unwrap();
    harness.clock.suspend(TTL + TTL);
    let second = harness.claim_next("lane");
    let merge = makes_its_workspace(&harness, &second).head;
    let kept = second_parent(&merge);
    let below = git(&harness.root, &["rev-parse", &format!("{kept}^")]);
    assert_eq!(below, without_the_claim);
    for its in [&merge, &kept, &without_the_claim] {
        assert_eq!(units(&harness, its), the_unit());
    }
    is_nobodys(&harness, &on_main);
    is_nobodys(&harness, &[theirs]);
}
