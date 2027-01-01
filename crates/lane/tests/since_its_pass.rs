#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use jobs::JobId;
use lane::{
    Ask, CheckRun, CheckRunner, FinishedCheck, Judged, OwnerCheckRun, PassedOn, Repo, Restart,
    RunAsk, SinceItsPass, Unanswered, session_scope, work_tree,
};
use support::owner_session::{GATE, OwnerSession, passed};
use support::{Harness, ask, exited, git, open_session, run_check};
use tracker::Claim;

const BROKEN: &str = "broken.txt";

fn fails_where_a_file_is_broken() -> Harness {
    let harness = Harness::new();
    harness.check_does(GATE, |spec| {
        let broken = std::fs::read_to_string(spec.dir.join(BROKEN)).unwrap_or_default();
        std::fs::write(&spec.output, &broken).unwrap();
        vec![exited(i32::from(!broken.is_empty()))]
    });
    harness
}

fn on_a_branch(harness: &Harness) {
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
}

fn commit(tree: &Path) {
    git(tree, &["add", "-A"]);
    git(tree, &["commit", "-q", "-m", "work"]);
}

fn passes(session: &mut OwnerSession<'_>) -> JobId {
    session.harness.clock.suspend(SignedDuration::from_secs(60));
    passed(&session.restarts()).0
}

fn ends(session: &mut OwnerSession<'_>) -> FinishedCheck {
    session.harness.clock.suspend(SignedDuration::from_secs(60));
    match session.runs() {
        OwnerCheckRun::Ended(finished) => finished,
        other => panic!("{other:?}"),
    }
}

fn after_a_failure(session: &mut OwnerSession<'_>) -> Option<SinceItsPass> {
    let finished = ends(session);
    assert!(matches!(finished.judged, Judged::Fail { .. }));
    let repo = Repo::new(&session.harness.root);
    session
        .scope
        .since_its_pass(&mut session.harness.store(), &repo, &finished)
}

fn changed(since: &SinceItsPass) -> Vec<&str> {
    since
        .named_by_the_failure
        .iter()
        .chain(&since.others)
        .map(String::as_str)
        .collect()
}

fn another_work_tree<'a>(harness: &'a Harness, branch: &str) -> OwnerSession<'a> {
    let tree = harness.dir.path().join(branch);
    let path = tree.to_str().unwrap();
    git(
        &harness.root,
        &["worktree", "add", "-q", "-b", branch, path, "origin/main"],
    );
    OwnerSession::new(harness, &tree, "claude-session-2", run_check(GATE, GATE))
}

#[test]
fn files_committed_and_not_committed_since_the_pass_are_both_named() {
    let harness = fails_where_a_file_is_broken();
    on_a_branch(&harness);
    let mut session = OwnerSession::of(&harness);
    session.writes("a.rs", "one\n");
    session.writes("b.rs", "one\n");
    let job = passes(&mut session);
    session.writes("a.rs", "two\n");
    commit(&harness.root);
    session.writes("b.rs", "two\n");
    session.writes(BROKEN, "thread 'x' panicked at b.rs:1:1:\nno\n");
    let since = after_a_failure(&mut session).unwrap();
    assert_eq!(since.job, Some(job));
    assert_eq!(since.passed_on, PassedOn::ThisBranchOrWorkTree);
    assert_eq!(changed(&since), ["b.rs", "a.rs", BROKEN]);
    assert_eq!(since.named_by_the_failure, ["b.rs"]);
    let said = since.in_words();
    assert!(
        said.ends_with("Changed between that pass and this failure: b.rs, a.rs, broken.txt."),
        "{said}"
    );
}

#[test]
fn a_failure_on_the_very_files_of_the_pass_says_that_nothing_changed() {
    let harness = Harness::new();
    on_a_branch(&harness);
    harness.check_does(GATE, |_| vec![exited(0)]);
    let mut session = OwnerSession::of(&harness);
    session.writes("a.rs", "one\n");
    let job = passes(&mut session);
    harness.check_does(GATE, |_| vec![exited(1)]);
    harness.clock.suspend(SignedDuration::from_secs(60));
    let OwnerCheckRun::Ended(finished) = session.restarts() else {
        panic!("the check did not end");
    };
    let repo = Repo::new(&harness.root);
    let since = session
        .scope
        .since_its_pass(&mut harness.store(), &repo, &finished)
        .unwrap();
    assert_eq!(since.job, Some(job));
    assert!(changed(&since).is_empty());
    let said = since.in_words();
    assert!(said.contains("Nothing changed between"), "{said}");
    assert!(said.contains("the cause lies elsewhere"), "{said}");
}

#[test]
fn another_branchs_later_pass_is_used_neither_beside_this_branchs_own_nor_without_one() {
    let harness = fails_where_a_file_is_broken();
    let mut other = another_work_tree(&harness, "other");
    other.writes("theirs.rs", "one\n");
    let mut mine = another_work_tree(&harness, "mine");
    mine.writes("a.rs", "one\n");
    passes(&mut other);
    mine.writes(BROKEN, "no\n");
    assert_eq!(after_a_failure(&mut mine), None);

    std::fs::remove_file(mine.scope.checkout.join(BROKEN)).unwrap();
    let own = passes(&mut mine);
    other.writes("theirs.rs", "two\n");
    passes(&mut other);
    mine.writes(BROKEN, "no\n");
    let since = after_a_failure(&mut mine).unwrap();
    assert_eq!(since.job, Some(own));
    assert_eq!(changed(&since), [BROKEN]);
}

#[test]
fn with_no_pass_of_its_own_a_branch_is_compared_with_the_commit_it_started_from() {
    let harness = fails_where_a_file_is_broken();
    let start = git(&harness.root, &["rev-parse", "origin/main"]);
    let at_the_start = passes(&mut another_work_tree(&harness, "other"));
    let mut mine = another_work_tree(&harness, "mine");
    mine.writes("a.rs", "one\n");
    commit(&mine.scope.checkout);
    mine.writes(BROKEN, "no\n");
    let since = after_a_failure(&mut mine).unwrap();
    assert_eq!(since.job, Some(at_the_start));
    assert_eq!(since.passed_on, PassedOn::TheCommitItStartedFrom(start));
    assert_eq!(changed(&since), ["a.rs", BROKEN]);

    let elsewhere = harness.dir.path().join("elsewhere");
    let path = elsewhere.to_str().unwrap();
    git(
        &harness.root,
        &["worktree", "add", "-q", "--detach", path, "mine"],
    );
    let of_my_commit = passes(&mut OwnerSession::new(
        &harness,
        &elsewhere,
        "claude-session-3",
        run_check(GATE, GATE),
    ));
    let since = after_a_failure(&mut mine).unwrap();
    assert_eq!(since.job, Some(of_my_commit));
    assert_eq!(since.passed_on, PassedOn::ACommitOfThisBranch);
    assert_eq!(changed(&since), [BROKEN]);
}

#[test]
fn a_pass_whose_tree_git_removed_is_passed_over_and_with_no_other_nothing_is_said() {
    let harness = fails_where_a_file_is_broken();
    on_a_branch(&harness);
    let mut session = OwnerSession::of(&harness);
    let prunes = || git(&harness.root, &["prune", "--expire=now"]);
    session.writes("a.rs", "one\n");
    passes(&mut session);
    prunes();
    session.writes(BROKEN, "no\n");
    assert_eq!(after_a_failure(&mut session), None);

    std::fs::remove_file(harness.root.join(BROKEN)).unwrap();
    session.writes("a.rs", "two\n");
    commit(&harness.root);
    let kept = passes(&mut session);
    session.writes("a.rs", "three\n");
    let gone = passes(&mut session);
    prunes();
    session.writes(BROKEN, "no\n");
    let since = after_a_failure(&mut session).unwrap();
    assert_ne!(since.job, Some(gone));
    assert_eq!(since.job, Some(kept));
    assert_eq!(changed(&since), ["a.rs", BROKEN]);
}

struct UnitSession<'a> {
    harness: &'a Harness,
    claim: Claim,
    effect: i64,
    tree: PathBuf,
}

impl<'a> UnitSession<'a> {
    fn of(harness: &'a Harness, title: &str) -> UnitSession<'a> {
        let claim = harness.claim(title);
        let tree = work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
        let path = tree.to_str().unwrap();
        git(
            &harness.root,
            &["worktree", "add", "-q", "--detach", path, "origin/main"],
        );
        let ask = Ask {
            may_run: vec![run_check(GATE, GATE)],
            ..ask("fix it")
        };
        UnitSession {
            harness,
            effect: open_session(harness, &claim, &ask),
            claim,
            tree,
        }
    }

    fn runs(&self) -> (FinishedCheck, Option<SinceItsPass>) {
        self.asks(Restart::WhenFilesChanged)
    }

    fn asks(&self, restart: Restart) -> (FinishedCheck, Option<SinceItsPass>) {
        self.harness.clock.suspend(SignedDuration::from_secs(60));
        let mut store = self.harness.store();
        let scope = session_scope(
            &store,
            &self.harness.state_dir,
            self.claim.unit.id,
            self.claim.attempt,
            self.effect,
        )
        .unwrap();
        let env = BTreeMap::new();
        let mut runner = CheckRunner {
            inside_hold: None,
            store: &mut store,
            os: &*self.harness.os,
            clock: &*self.harness.clock,
            state_dir: &self.harness.state_dir,
            passed_env: &env,
            memory_reserve: 0,
            slot_limits: const { &std::collections::BTreeMap::new() },
            machine_file: None,
            stop_timeout: std::time::Duration::from_secs(10),
            poll: SignedDuration::from_secs(1),
            room_poll: SignedDuration::from_secs(1),
            prepare: None,
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
        };
        let ask = RunAsk {
            check: String::from(GATE),
            wait: SignedDuration::from_mins(5),
            restart,
        };
        let ran = scope.run_check(&mut runner, &ask, &mut Unanswered::new());
        let CheckRun::Ended(finished) = ran.unwrap() else {
            panic!("the check did not end");
        };
        let repo = Repo::new(&self.harness.root);
        let since = scope.since_its_pass(&mut store, &repo, &finished);
        (finished, since)
    }
}

#[test]
fn a_units_session_is_told_what_changed_since_its_own_units_pass() {
    let harness = fails_where_a_file_is_broken();
    let mine = UnitSession::of(&harness, "mine");
    let other = UnitSession::of(&harness, "other");
    std::fs::write(mine.tree.join("a.rs"), "one\n").unwrap();
    let (own, since) = mine.runs();
    assert_eq!((&own.judged, since), (&Judged::Pass, None));
    std::fs::write(other.tree.join("theirs.rs"), "one\n").unwrap();
    assert_eq!(other.runs().0.judged, Judged::Pass);

    std::fs::write(mine.tree.join("a.rs"), "two\n").unwrap();
    commit(&mine.tree);
    std::fs::write(mine.tree.join(BROKEN), "no\n").unwrap();
    let since = mine.runs().1.unwrap();
    assert_eq!(since.job, Some(own.job));
    assert_eq!(changed(&since), ["a.rs", BROKEN]);

    std::fs::write(other.tree.join(BROKEN), "no\n").unwrap();
    let since = other.runs().1.unwrap();
    assert_ne!(since.job, Some(own.job));
    assert_eq!(changed(&since), [BROKEN]);
}

fn fails_on_an_edit_made_while_it_runs(harness: &Harness) {
    harness.check_does(GATE, |spec| {
        std::fs::write(spec.dir.join("b.rs"), "edited\n").unwrap();
        vec![exited(1)]
    });
}

fn blames_no_other_cause_than_an_edit_after_the_start(since: &SinceItsPass, before: &[&str]) {
    assert!(!since.files_stayed);
    assert_eq!(changed(since), before);
    let said = since.in_words();
    assert!(
        said.contains("Files changed after this run started"),
        "{said}"
    );
    for wrong in ["Nothing changed", "lies elsewhere", "and this failure"] {
        assert!(!said.contains(wrong), "{said}");
    }
    let listed = said.contains("Changed between that pass and the start of this run: a.rs.");
    assert_eq!(listed, !before.is_empty(), "{said}");
}

#[test]
fn an_owner_whose_files_changed_while_the_check_failed_is_not_told_that_the_list_is_whole() {
    for before in [&[][..], &["a.rs"]] {
        let harness = fails_where_a_file_is_broken();
        on_a_branch(&harness);
        let mut session = OwnerSession::of(&harness);
        session.writes("a.rs", "one\n");
        let pass = passes(&mut session);
        for file in before {
            session.writes(file, "two\n");
        }
        fails_on_an_edit_made_while_it_runs(&harness);
        harness.clock.suspend(SignedDuration::from_secs(60));
        let OwnerCheckRun::Ended(finished) = session.restarts() else {
            panic!("the check did not end");
        };
        let repo = Repo::new(&harness.root);
        let since = session
            .scope
            .since_its_pass(&mut harness.store(), &repo, &finished)
            .unwrap();
        assert_eq!(since.job, Some(pass));
        blames_no_other_cause_than_an_edit_after_the_start(&since, before);
    }
}

#[test]
fn a_unit_whose_files_changed_while_the_check_failed_is_not_told_that_the_list_is_whole() {
    for before in [&[][..], &["a.rs"]] {
        let harness = fails_where_a_file_is_broken();
        let session = UnitSession::of(&harness, "mine");
        std::fs::write(session.tree.join("a.rs"), "one\n").unwrap();
        let pass = session.runs().0;
        assert_eq!(pass.judged, Judged::Pass);
        for file in before {
            std::fs::write(session.tree.join(file), "two\n").unwrap();
        }
        fails_on_an_edit_made_while_it_runs(&harness);
        let since = session.asks(Restart::Always).1.unwrap();
        assert_eq!(since.job, Some(pass.job));
        blames_no_other_cause_than_an_edit_after_the_start(&since, before);
    }
}
