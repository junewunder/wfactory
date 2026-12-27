#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use jobs::JobId;
use lane::{
    AllNeededAsk, Became, CHECK_COPIES_DIR, Clock, OperatorCheck, OwnerCheckAnswer, OwnerCheckRun,
    Repo, Restart, Reuse,
};
use os::Observed;
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING, passed, reused};
use support::{Harness, exited, git, run_check};

const BUILT: &str = "built.out";
const FIRST: &str = "claude-session-1";
const SECOND: &str = "claude-session-2";

fn that_runs() -> Harness {
    let harness = Harness::new();
    std::fs::write(harness.root.join(".gitignore"), "*.out\n").unwrap();
    git(&harness.root, &["add", "-A"]);
    git(&harness.root, &["commit", "-q", "-m", "ignores"]);
    harness.check_ends(GATE, vec![RUNNING]);
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness
}

fn session_in<'a>(harness: &'a Harness, checkout: &Path, holder: &str) -> OwnerSession<'a> {
    let mut session = OwnerSession::new(harness, checkout, holder, run_check(GATE, GATE));
    session.scope = session
        .scope
        .with_checks([OperatorCheck::from(run_check(GATE, GATE)).on_a_copy()]);
    session
}

fn session<'a>(harness: &'a Harness, holder: &str) -> OwnerSession<'a> {
    session_in(harness, &harness.root, holder)
}

fn looks(session: &mut OwnerSession<'_>) -> OwnerCheckAnswer {
    session.answers(SignedDuration::ZERO, Restart::WhenFilesChanged)
}

fn running(answer: &OwnerCheckAnswer) -> JobId {
    assert_eq!(answer.run.verdict(), "running", "{answer:?}");
    answer.run.job().unwrap()
}

fn place(harness: &Harness, nth: usize) -> PathBuf {
    let dir = harness.os.starts()[nth].dir.clone();
    let copies = harness.state_dir.canonicalize().unwrap();
    assert!(dir.starts_with(copies.join(CHECK_COPIES_DIR)), "{dir:?}");
    dir
}

fn a_run_ends(harness: &Harness, nth: usize, code: i32) {
    let name = harness.os.starts()[nth].name.clone();
    harness.os.set(&name, exited(code));
}

fn read(dir: &Path, file: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(file)).ok()
}

#[test]
fn an_edit_while_it_runs_changes_nothing_and_its_verdict_is_kept_for_the_files_asked_about() {
    for (code, verdict) in [(0, "pass"), (1, "fail")] {
        let harness = that_runs();
        let mut session = session(&harness, FIRST);
        session.writes(NOTES, "asked\n");
        let index = std::fs::read(harness.root.join(".git/index")).unwrap();
        let status = git(&harness.root, &["status", "--porcelain"]);
        let job = running(&looks(&mut session));
        assert_eq!(
            std::fs::read(harness.root.join(".git/index")).unwrap(),
            index
        );
        assert_eq!(git(&harness.root, &["status", "--porcelain"]), status);

        session.writes(NOTES, "half sav");
        let copy = place(&harness, 0);
        assert_eq!(read(&copy, NOTES).as_deref(), Some("asked\n"));
        let goes_on = looks(&mut session);
        assert_eq!(running(&goes_on), job);
        let earlier = goes_on.on_earlier_files.as_ref().unwrap();
        assert_eq!(earlier.became, Became::GoesOnOnItsCopy);
        assert_eq!(earlier.changed.names(), [NOTES]);
        assert!(harness.os.stops().is_empty());

        a_run_ends(&harness, 0, code);
        let heard = looks(&mut session).run;
        assert_eq!((heard.verdict(), heard.job()), (verdict, Some(job)));
        let OwnerCheckRun::Ended(finished) = &heard else {
            panic!("{heard:?}");
        };
        assert_eq!(finished.changed_since.as_ref().unwrap().names(), [NOTES]);
        assert!(heard.in_words().contains(NOTES), "{}", heard.in_words());
        if code == 0 {
            assert_eq!(passed(&heard), (job, Reuse::ForTheFilesAskedAbout));
            session.writes(NOTES, "asked\n");
            assert_eq!(reused(&looks(&mut session).run), job);
            session.writes(NOTES, "never asked\n");
        }
        assert_ne!(running(&looks(&mut session)), job);
        assert_eq!(session.started(), 2);
    }
}

#[test]
fn a_file_deleted_between_two_runs_is_gone_from_the_copy_while_its_ignored_files_stay() {
    let harness = that_runs();
    let mut session = session(&harness, FIRST);
    session.writes(NOTES, "one\n");
    session.writes("extra.txt", "untracked here\n");
    running(&looks(&mut session));
    let copy = place(&harness, 0);
    std::fs::write(copy.join(BUILT), "built").unwrap();
    std::fs::write(copy.join("litter.txt"), "left by the run").unwrap();
    a_run_ends(&harness, 0, 0);
    assert_eq!(
        passed(&looks(&mut session).run).1,
        Reuse::ChangedByItsRun,
        "the run left a file git does not ignore"
    );

    std::fs::remove_file(harness.root.join("extra.txt")).unwrap();
    std::fs::remove_file(harness.root.join("greeting.txt")).unwrap();
    running(&looks(&mut session));
    assert_eq!(place(&harness, 1), copy);
    for gone in ["extra.txt", "greeting.txt", "litter.txt"] {
        assert_eq!(read(&copy, gone), None, "{gone}");
    }
    assert_eq!(read(&copy, NOTES).as_deref(), Some("one\n"));
    assert_eq!(read(&copy, BUILT).as_deref(), Some("built"));
    assert_eq!(read(&harness.root, BUILT), None);
}

#[test]
fn sessions_on_other_files_never_share_a_copy_and_those_on_the_same_files_share_the_run() {
    let harness = that_runs();
    let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
    first.writes(NOTES, "one\n");
    let job = running(&looks(&mut first));
    let joined = looks(&mut second);
    assert_eq!(running(&joined), job);
    first.writes(NOTES, "two\n");
    let mut third = session(&harness, "claude-session-3");
    assert_ne!(running(&looks(&mut third)), job);
    let (one, two) = (place(&harness, 0), place(&harness, 1));
    assert_ne!(one, two);
    assert_eq!(read(&one, NOTES).as_deref(), Some("one\n"));
    assert_eq!(read(&two, NOTES).as_deref(), Some("two\n"));
}

#[test]
fn sessions_in_two_work_trees_that_ask_at_the_same_moment_each_get_a_copy_of_their_own() {
    let harness = that_runs();
    let elsewhere = harness.dir.path().join("elsewhere");
    let path = elsewhere.to_str().unwrap();
    git(
        &harness.root,
        &["worktree", "add", "-q", "--detach", path, "HEAD"],
    );
    let trees = [(&harness.root, "here\n"), (&elsewhere, "there\n")];
    std::thread::scope(|threads| {
        for (tree, text) in trees {
            let harness = &harness;
            threads.spawn(move || {
                let mut session = session_in(harness, tree, text.trim());
                session.writes(NOTES, text);
                running(&looks(&mut session));
            });
        }
    });
    let mut copied = [0, 1].map(|nth| read(&place(&harness, nth), NOTES).unwrap());
    copied.sort();
    assert_eq!(copied, ["here\n", "there\n"]);
}

#[test]
fn a_pass_not_heard_yet_is_kept_though_its_copy_was_given_to_the_next_run() {
    let harness = that_runs();
    let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
    first.writes(NOTES, "one\n");
    let job = running(&looks(&mut first));
    a_run_ends(&harness, 0, 0);
    first.writes(NOTES, "two\n");
    running(&looks(&mut second));
    assert_eq!(place(&harness, 0), place(&harness, 1));
    assert_eq!(
        passed(&looks(&mut first).run),
        (job, Reuse::ForTheFilesAskedAbout)
    );
    first.writes(NOTES, "one\n");
    assert_eq!(reused(&looks(&mut first).run), job);
}

#[test]
fn restart_stops_the_run_on_the_copy_and_checks_the_files_as_they_stand() {
    let harness = that_runs();
    let mut session = session(&harness, FIRST);
    session.writes(NOTES, "one\n");
    let first = running(&looks(&mut session));
    session.writes(NOTES, "two\n");
    let anew = session.answers(SignedDuration::ZERO, Restart::Always);
    assert_ne!(running(&anew), first);
    assert_eq!(harness.os.stops().len(), 1);
    assert_eq!(read(&place(&harness, 1), NOTES).as_deref(), Some("two\n"));
}

#[test]
fn a_call_for_every_needed_check_goes_on_with_a_run_on_a_copy_after_an_edit() {
    let harness = that_runs();
    let mut session = session(&harness, FIRST);
    session.writes(NOTES, "one\n");
    let repo = Repo::new(&harness.root);
    let ask = AllNeededAsk {
        wait: SignedDuration::ZERO,
        go_on: false,
    };
    let needed = |session: &mut OwnerSession<'_>| {
        session.with_runner(|scope, runner, checks, unanswered| {
            scope
                .run_all_needed(runner, &repo, ask, checks, unanswered)
                .unwrap()
        })
    };
    needed(&mut session);
    session.writes(NOTES, "two\n");
    assert!(needed(&mut session).not_counted.is_empty());
    assert!(harness.os.stops().is_empty());
    a_run_ends(&harness, 0, 0);
    let heard = needed(&mut session);
    assert_eq!(heard.ended.len(), 1);
    assert_eq!(heard.ended[0].reuse, Some(Reuse::ForTheFilesAskedAbout));
    assert!(!heard.all_passed());
    assert_eq!(session.started(), 1);
}

#[test]
fn the_factory_prepares_the_copy_and_a_copy_it_cannot_prepare_gives_no_verdict() {
    let harness = that_runs();
    let mut session = session(&harness, FIRST);
    let mut asks = |prepare: lane::Prepare| {
        let ask = lane::RunAsk {
            check: String::from(GATE),
            wait: SignedDuration::ZERO,
            restart: Restart::WhenFilesChanged,
        };
        session.with_runner(|scope, runner, checks, unanswered| {
            runner.prepare = Some(prepare);
            scope
                .run_check(runner, &ask, checks, unanswered)
                .unwrap()
                .run
        })
    };
    let refused = asks(|_| Err(String::from("no network")));
    let unlike = asks(|asked| {
        std::fs::write(asked.tree.join("made.txt"), "").map_err(|error| error.to_string())
    });
    for (run, why) in [(refused, "no network"), (unlike, "made.txt")] {
        assert_eq!((run.verdict(), run.job()), ("no_verdict", None));
        assert!(run.in_words().contains(why), "{}", run.in_words());
    }
    assert!(harness.os.starts().is_empty());
    let prepared = asks(|asked| {
        std::fs::write(asked.tree.join("ready.out"), "").map_err(|error| error.to_string())
    });
    assert_eq!(prepared.verdict(), "running");
    assert!(place(&harness, 0).join("ready.out").exists());
}

#[test]
fn a_copy_that_lost_its_git_file_is_made_anew_and_the_checkout_around_it_is_left_alone() {
    let harness = that_runs();
    let mut session = session(&harness, FIRST);
    session.writes(NOTES, "one\n");
    running(&looks(&mut session));
    let copy = place(&harness, 0);
    a_run_ends(&harness, 0, 1);
    assert_eq!(looks(&mut session).run.verdict(), "fail");
    std::fs::remove_file(copy.join(".git")).unwrap();
    session.writes(NOTES, "two\n");
    running(&looks(&mut session));
    assert_eq!(read(&copy, NOTES).as_deref(), Some("two\n"));
    assert_eq!(read(&harness.root, NOTES).as_deref(), Some("two\n"));
}

#[test]
fn a_copy_holds_submodules_at_their_commits_and_never_answers_for_edits_in_one() {
    let harness = that_runs();
    support::commit_nested_submodules(&harness.root, harness.dir.path());
    let mut session = session(&harness, FIRST);
    let asks = |session: &mut OwnerSession<'_>| {
        let ask = lane::RunAsk {
            check: String::from(GATE),
            wait: SignedDuration::ZERO,
            restart: Restart::WhenFilesChanged,
        };
        session.with_runner(|scope, runner, checks, unanswered| {
            runner.prepare = Some(|asked| {
                support::check_out_submodules(asked.tree);
                Ok(())
            });
            scope
                .run_check(runner, &ask, checks, unanswered)
                .unwrap()
                .run
        })
    };
    let job = asks(&mut session).job().unwrap();
    a_run_ends(&harness, 0, 0);
    assert_eq!(passed(&asks(&mut session)), (job, Reuse::WhileFilesStay));

    let edited = format!("{}/{}", support::SUBMODULE, support::IN_EACH_SUBMODULE);
    session.writes(&edited, "an edit no commit holds");
    let refused = asks(&mut session);
    assert_eq!((refused.verdict(), refused.job()), ("no_verdict", None));
    let words = refused.in_words();
    assert!(words.contains(support::SUBMODULE), "{words}");
    assert_eq!(session.started(), 1);
}

#[test]
fn a_run_on_a_copy_counts_as_one_of_this_checkout_on_earlier_files() {
    let harness = that_runs();
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    let mut session = session(&harness, FIRST);
    session.writes(NOTES, "one\n");
    let job = running(&looks(&mut session));
    a_run_ends(&harness, 0, 0);
    session.writes(NOTES, "two\n");
    assert_eq!(looks(&mut session).run.job(), Some(job));
    let verified = session
        .scope
        .verified(
            &mut harness.store(),
            &*harness.os,
            harness.clock.now(),
            &Repo::new(&harness.root),
            &session.checks,
            lane::VERIFIED_PARTS,
        )
        .unwrap();
    assert!(
        matches!(
            &verified.not_checked[0].reason,
            lane::NotCheckedSince::RanOnEarlierFiles {
                files_changed_since: Some(1),
                run: Some(run),
                ..
            } if run.job == job
        ),
        "{verified:?}"
    );
}
