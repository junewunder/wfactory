#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{CopiedFor, CopyAsk, CopyRun, FilesCopies, PrepareTree, Run};
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING};
use support::{Harness, exited, git, run_check};

const PROOF: &str = "proof";

#[test]
fn a_copy_made_beside_an_edited_submodule_can_check_its_submodules_out() {
    let harness = Harness::new();
    support::commit_nested_submodules(&harness.root, harness.dir.path());
    harness.check_does(PROOF, |spec| {
        let read = |file: &str| std::fs::read_to_string(spec.dir.join(file)).unwrap_or_default();
        let in_submodule = format!(
            "{}/{}",
            support::SUBMODULE_IN_IT,
            support::IN_EACH_SUBMODULE
        );
        let as_expected = read(NOTES) == "new\n" && read(&in_submodule) == "one\n";
        vec![exited(if as_expected { 0 } else { 1 })]
    });
    let mut session = OwnerSession::of(&harness);
    session.writes(NOTES, "new\n");
    let edited = format!("{}/{}", support::SUBMODULE, support::IN_EACH_SUBMODULE);
    session.writes(&edited, "an edit no commit holds");

    let copied_for = CopiedFor::Owner(Box::new(session.scope.clone()));
    let files = copied_for.files_as_they_stand().unwrap();
    let run = Run::from(&run_check(GATE, PROOF));
    let ran = session.with_runner(|_, runner, _, unanswered| {
        runner.prepare = Some(|prepare: &PrepareTree<'_>| {
            support::check_out_submodules(prepare.tree);
            Ok(())
        });
        let ask = CopyAsk {
            asked: "asked",
            run: &run,
            wait: SignedDuration::from_mins(5),
        };
        let mut copies = FilesCopies::new();
        copied_for
            .run_in_a_copy(runner, &mut copies, &files, &ask, unanswered)
            .unwrap()
    });
    let CopyRun::Ended {
        files: made_for,
        ran,
        ..
    } = ran
    else {
        panic!("{ran:?}");
    };
    assert!(ran.succeeded(), "{ran:?}");
    assert_eq!(made_for, files.as_they_stand);

    session.writes(&edited, "another edit");
    let since = copied_for.files_as_they_stand().unwrap();
    assert_ne!(since.as_they_stand, files.as_they_stand);
    assert_eq!(since.tree, files.tree);
    assert_eq!(git(&harness.root, &["cat-file", "-t", &files.tree]), "tree");
}

#[test]
fn a_copy_whose_run_was_left_under_the_other_runner_is_not_given_up_and_is_still_followed_there() {
    let harness = Harness::new();
    harness.check_ends(PROOF, vec![RUNNING, RUNNING, RUNNING, exited(0)]);
    let mut session = OwnerSession::of(&harness);
    session.writes(NOTES, "new\n");
    let copied_for = CopiedFor::Owner(Box::new(session.scope.clone()));
    let files = copied_for.files_as_they_stand().unwrap();
    let run = Run::from(&run_check(GATE, PROOF));
    let asks = |wait| CopyAsk {
        asked: "asked",
        run: &run,
        wait,
    };
    let mut copies = FilesCopies::new();
    let began = session.with_runner(|_, runner, _, unanswered| {
        let at_once = asks(SignedDuration::ZERO);
        copied_for
            .run_in_a_copy(runner, &mut copies, &files, &at_once, unanswered)
            .unwrap()
    });
    let CopyRun::Running { job: left, .. } = began else {
        panic!("{began:?}");
    };
    for held in [true, false] {
        if !held {
            copies = FilesCopies::new();
        }
        let refused = session.refused_under_the_supervisor(|_, runner, _, unanswered| {
            let under_way = copied_for.copy_under_way(runner, &mut copies, "asked")?;
            assert_eq!(under_way, Some(left));
            copied_for.give_up_copy(runner, &mut copies, left, unanswered)
        });
        support::left_running_under_systemd(&harness, left, &refused);
    }

    let ended = session.with_runner(|_, runner, _, unanswered| {
        let waits = asks(SignedDuration::from_mins(5));
        copied_for
            .follow_copy(runner, &mut copies, left, &waits, unanswered)
            .unwrap()
    });
    let CopyRun::Ended { ran, files: of, .. } = ended else {
        panic!("{ended:?}");
    };
    assert!(ran.succeeded(), "{ran:?}");
    assert_eq!(of, files.as_they_stand);
}
