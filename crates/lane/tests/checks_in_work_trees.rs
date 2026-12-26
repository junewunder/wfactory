#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jiff::SignedDuration;
use lane::{
    AllNeededAsk, AllNeededRun, NeededWait, OwnerCheckRun, OwnerScope, Repo, RunAsk, TreeAsked,
};
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING, passed};
use support::{Harness, exited, git, starts_of};

fn work_tree_at(harness: &Harness, tree: &Path) {
    git(
        &harness.root,
        &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
    );
}

fn another_work_tree(harness: &Harness, name: &str) -> PathBuf {
    let tree = harness.dir.path().join(name);
    work_tree_at(harness, &tree);
    tree.canonicalize().unwrap()
}

fn in_the_tree(
    session: &OwnerSession<'_>,
    directory: Option<&Path>,
) -> Result<(OwnerScope, TreeAsked), String> {
    session
        .scope
        .in_the_tree(&session.harness.state_dir, directory)
        .map_err(|error| error.to_string())
}

fn asks(session: &mut OwnerSession<'_>, tree: &Path, wait: SignedDuration) -> OwnerCheckRun {
    let (there, _) = in_the_tree(session, Some(tree)).unwrap();
    let ask = RunAsk {
        check: String::from(GATE),
        wait,
        restart: lane::Restart::WhenFilesChanged,
    };
    session.with_runner(|_, runner, checks, unanswered| {
        there
            .run_check(runner, &ask, checks, unanswered)
            .unwrap()
            .run
    })
}

fn asks_for_all(session: &mut OwnerSession<'_>, tree: &Path) -> AllNeededRun {
    let (there, _) = in_the_tree(session, Some(tree)).unwrap();
    let repo = Repo::new(&session.harness.root);
    let ask = AllNeededAsk {
        wait: SignedDuration::ZERO,
        go_on: false,
    };
    session.with_runner(|_, runner, checks, unanswered| {
        there
            .run_all_needed(runner, &repo, ask, checks, unanswered)
            .unwrap()
    })
}

fn all_changed(tree: &Path, at: SystemTime) {
    for name in git(
        tree,
        &["ls-files", "--cached", "--others", "--exclude-standard"],
    )
    .lines()
    {
        std::fs::File::options()
            .write(true)
            .open(tree.join(name))
            .unwrap()
            .set_modified(at)
            .unwrap();
    }
}

const LONG: SignedDuration = SignedDuration::from_mins(5);

#[test]
fn a_fault_only_in_the_second_work_tree_fails_there_and_passes_in_the_first() {
    let harness = Harness::new();
    harness.check_does(GATE, |spec| {
        vec![exited(i32::from(spec.dir.join("fault").exists()))]
    });
    let second = another_work_tree(&harness, "second");
    std::fs::write(second.join("fault"), "").unwrap();
    let mut session = OwnerSession::of(&harness);
    let root = harness.root.clone();
    assert_eq!(asks(&mut session, &second, LONG).verdict(), "fail");
    assert_eq!(asks(&mut session, &root, LONG).verdict(), "pass");
    let ran_in: Vec<PathBuf> = harness.os.starts().into_iter().map(|it| it.dir).collect();
    assert_eq!(ran_in, [second, root]);
}

#[test]
fn while_a_check_runs_on_one_tree_a_call_for_the_other_starts_its_own_and_each_hears_its_own_end() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let second = another_work_tree(&harness, "second");
    std::fs::write(second.join(NOTES), "changed there\n").unwrap();
    let mut session = OwnerSession::of(&harness);
    let root = harness.root.clone();
    let look = SignedDuration::ZERO;
    let here = asks(&mut session, &root, look).job().unwrap();
    let there = asks(&mut session, &second, look).job().unwrap();
    assert_ne!(here, there);
    let mut replaced = OwnerSession::of(&harness);
    for server in [&mut session, &mut replaced] {
        assert_eq!(asks(server, &root, look).job(), Some(here));
        assert_eq!(asks(server, &second, look).job(), Some(there));
    }
    assert_eq!(starts_of(&harness, GATE).len(), 2);
}

#[test]
fn a_run_an_older_build_tagged_with_no_tree_is_found_by_the_tree_it_runs_in() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let second = another_work_tree(&harness, "second");
    std::fs::write(second.join(NOTES), "changed there\n").unwrap();
    let root = harness.root.clone();
    let look = SignedDuration::ZERO;
    let left = asks(&mut OwnerSession::of(&harness), &second, look)
        .job()
        .unwrap();
    let tag: String = harness
        .sql()
        .query_row("SELECT tag FROM job WHERE id = ?1", [left.0], |row| {
            row.get(0)
        })
        .unwrap();
    let mut tag = lane::OwnerJobTag::parse(&tag).unwrap();
    assert!(tag.tree.take().is_some());
    harness
        .sql()
        .execute(
            "UPDATE job SET tag = ?1 WHERE id = ?2",
            (tag.to_string(), left.0),
        )
        .unwrap();
    let mut replaced = OwnerSession::of(&harness);
    assert_ne!(asks(&mut replaced, &root, look).job(), Some(left));
    assert_eq!(asks(&mut replaced, &second, look).job(), Some(left));
}

#[test]
fn every_needed_check_of_one_tree_leaves_the_run_on_the_other_alone() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let second = another_work_tree(&harness, "second");
    std::fs::write(second.join(NOTES), "changed there\n").unwrap();
    let mut session = OwnerSession::of(&harness);
    let root = harness.root.clone();
    let here = asks(&mut session, &root, SignedDuration::ZERO)
        .job()
        .unwrap();
    let run = asks_for_all(&mut session, &second);
    assert_eq!(run.not_counted, []);
    let Some(NeededWait::For(there @ OwnerCheckRun::Running { .. })) = &run.waits else {
        panic!("{run:?}");
    };
    assert_ne!(there.job(), Some(here));
    assert_eq!(harness.os.stops(), []);
    harness.check_ends(GATE, vec![exited(0)]);
    assert_eq!(
        asks(&mut session, &root, SignedDuration::ZERO).job(),
        Some(here)
    );
}

#[test]
fn an_answer_about_another_work_tree_says_to_give_it_again_and_one_about_the_checkout_does_not() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let second = another_work_tree(&harness, "second");
    std::fs::write(second.join(NOTES), "changed there\n").unwrap();
    let mut session = OwnerSession::of(&harness);
    let root = harness.root.clone();
    let named = asks(&mut session, &second, SignedDuration::ZERO).in_words();
    assert!(named.contains("Call run_check with the same check to keep waiting"));
    let needed = asks_for_all(&mut session, &second).in_words();
    assert!(
        needed.contains("call run_check with needed to go on"),
        "{needed}"
    );
    for answer in [named, needed] {
        let words = |tree| in_the_tree(&session, Some(tree)).unwrap().1.before(&answer);
        assert_eq!(
            words(&second),
            format!(
                "About the work tree {}. Give this directory again in each call of run_check that this answer asks for: a call with no directory is about {}.\n{answer}",
                second.display(),
                root.display()
            )
        );
        assert_eq!(
            words(&root),
            format!("About the work tree {}.\n{answer}", root.display())
        );
    }
}

#[test]
fn only_a_work_tree_of_this_repository_that_no_unit_works_in_is_taken() {
    let harness = Harness::new();
    let second = another_work_tree(&harness, "second");
    let units = harness.state_dir.join("work/unit-1-a1");
    std::fs::create_dir_all(units.parent().unwrap()).unwrap();
    work_tree_at(&harness, &units);
    let below = second.join("below");
    std::fs::create_dir(&below).unwrap();
    let stranger = harness.dir.path().join("stranger");
    std::fs::create_dir(&stranger).unwrap();
    git(&stranger, &["init", "-q"]);
    let removed = another_work_tree(&harness, "removed");
    std::fs::remove_dir_all(&removed).unwrap();

    let session = OwnerSession::of(&harness);
    for other in [&stranger, &units, &below, &removed] {
        let refused = in_the_tree(&session, Some(other)).unwrap_err();
        assert!(
            refused.contains(&format!("{} is not one", other.display()))
                && refused.ends_with(&format!(
                    "give one of {}, {}",
                    harness.root.display(),
                    second.display()
                )),
            "{refused}"
        );
    }
    let link = harness.dir.path().join("link");
    std::os::unix::fs::symlink(&second, &link).unwrap();
    for spelled in [second.as_path(), &link] {
        let (scope, asked) = in_the_tree(&session, Some(spelled)).unwrap();
        assert_eq!((&scope.checkout, &asked.tree), (&second, &second));
    }
    let (scope, _) = in_the_tree(&session, Some(&harness.root)).unwrap();
    assert_eq!(scope, session.scope);
}

#[test]
fn with_no_directory_a_work_tree_whose_files_are_newer_is_named_and_an_older_one_is_not() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = OwnerSession::of(&harness);
    let (scope, alone) = in_the_tree(&session, None).unwrap();
    assert_eq!(scope, session.scope);
    let run = session.runs();
    passed(&run);
    assert_eq!(
        alone.before(&run.in_words()),
        format!(
            "About the work tree {}.\n{}",
            harness.root.display(),
            run.in_words()
        )
    );

    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(3600);
    let (newer, older) = (
        another_work_tree(&harness, "newer"),
        another_work_tree(&harness, "older"),
    );
    all_changed(&harness.root, now);
    all_changed(&newer, now - Duration::from_secs(60));
    all_changed(&older, now - Duration::from_secs(60));
    let maybe_meant = |session: &OwnerSession<'_>, directory| {
        in_the_tree(session, directory).unwrap().1.maybe_meant
    };
    assert_eq!(maybe_meant(&session, None), [] as [PathBuf; 0]);
    let edited = newer.join("untracked.txt");
    std::fs::write(&edited, "new\n").unwrap();
    all_changed(&newer, now + Duration::from_secs(60));
    let (scope, asked) = in_the_tree(&session, None).unwrap();
    assert_eq!(scope.checkout, harness.root);
    assert_eq!(asked.maybe_meant, [newer.as_path()]);
    let words = asked.before("the check gate passed.");
    let (first, answer) = words.split_once('\n').unwrap();
    assert!(
        first.contains(&newer.display().to_string()) && first.ends_with("as directory."),
        "{words}"
    );
    assert_eq!(answer, "the check gate passed.");
    assert_eq!(
        maybe_meant(&session, Some(&harness.root)),
        [] as [PathBuf; 0]
    );
}

#[test]
fn a_checkout_git_cannot_read_is_still_checked_when_no_directory_is_given() {
    let harness = Harness::new();
    let mut session = OwnerSession::of(&harness);
    let bare = harness.dir.path().join("not-a-repository");
    std::fs::create_dir(&bare).unwrap();
    session.scope.checkout = bare.clone();
    let (scope, asked) = in_the_tree(&session, None).unwrap();
    assert_eq!((scope.checkout, asked.maybe_meant), (bare, Vec::new()));
}
