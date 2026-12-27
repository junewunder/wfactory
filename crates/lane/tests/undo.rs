#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use lane::{
    BaseMoved, Clock, Cx, MergeMethod, Merges, Mode, NotUndone, Outcome, Programs, PullRequest,
    Repo, Revert, Stop, Submitted, Undoing, Undone, WhyNotSure,
};
use machines::unit::State;
use serde_json::json;
use support::fake_gh::FakeGh;
use support::{
    GREETING, Harness, SessionPlan, ask, check, exited, git, outcome_of_land, ref_of, remote_head,
};
use tracker::{Ensured, NewUnit, Tracker, Unit, UnitId};

const WHY: &str = "it broke the greeting";
const EVERY: SignedDuration = SignedDuration::from_mins(2);
const LANDED_BEFORE: WhyNotSure = WhyNotSure::MayHaveLandedBefore;

fn gate() -> Vec<lane::Check> {
    vec![check("suite", "suite")]
}

fn world() -> Harness {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    harness
}

fn unit(harness: &Harness, id: UnitId) -> Unit {
    Tracker::new(&mut harness.store()).show(id).unwrap().0
}

fn undo(harness: &Harness, id: UnitId) -> Result<Undone, NotUndone> {
    let asked = Undoing {
        commits: &lane::Commits::Wf,
        root: &harness.root,
        remote: Some("origin"),
        branch: "origin/main",
        git_limit: lane::DEFAULT_GIT_LIMIT,
    };
    lane::undo(&harness.store(), &asked, &unit(harness, id), WHY)
}

fn files_at(dir: &Path, commit: &str) -> Vec<String> {
    git(dir, &["ls-tree", "-r", "--name-only", commit])
        .lines()
        .filter(|file| *file != GREETING)
        .map(str::to_owned)
        .collect()
}

fn files_once_undone(harness: &Harness, id: UnitId) -> Vec<String> {
    let undone = undo(harness, id).unwrap();
    let Revert::Made { commit, git_ref } = &undone.revert else {
        panic!("{undone:?}");
    };
    assert_eq!(ref_of(harness, git_ref).as_deref(), Some(commit.as_str()));
    let parents = git(&harness.root, &["rev-parse", &format!("{commit}^@")]);
    assert_eq!(parents, remote_head(harness), "one commit on the tip");
    files_at(&harness.root, commit)
}

fn withheld(harness: &Harness, id: UnitId) -> Undone {
    let undone = undo(harness, id).unwrap();
    assert_eq!(undone.revert, Revert::NotSureWhatIsItsOwn, "{undone:?}");
    assert!(!undone.not_sure.is_empty(), "{undone:?}");
    assert_eq!(ref_of(harness, &lane::undo_ref(id)), None);
    undone
}

fn whys(undone: &Undone) -> Vec<WhyNotSure> {
    let not_sure = undone.not_sure.iter();
    not_sure.map(|not_sure| not_sure.why.clone()).collect()
}

fn named(undone: &Undone) -> Vec<(WhyNotSure, &str)> {
    let not_sure = undone.not_sure.iter();
    not_sure
        .map(|not_sure| {
            let (_, subject) = not_sure.commit.split_once(' ').unwrap();
            (not_sure.why.clone(), subject)
        })
        .collect()
}

fn recorded_by(other: UnitId) -> WhyNotSure {
    WhyNotSure::AnotherUnitRecordedIt(BTreeSet::from([other]))
}

fn built_on(other: UnitId) -> WhyNotSure {
    WhyNotSure::HoldsWorkOf(BTreeSet::from([other]))
}

fn may_hold(other: UnitId) -> WhyNotSure {
    WhyNotSure::MayHoldWorkOf(BTreeSet::from([other]))
}

fn says_done() -> SessionPlan {
    SessionPlan::says(Submitted::Done, "nothing else to change")
}

fn one_session(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    sessions_then(cx, unit, 1, None)
}

fn two_sessions(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    sessions_then(cx, unit, 2, None)
}

fn owner_merges(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    sessions_then(cx, unit, 2, Some(Merges::Project))
}

fn sessions_then(
    cx: &mut Cx<'_>,
    unit: &Unit,
    sessions: u32,
    merges: Option<Merges>,
) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut last = None;
    for _ in 0..sessions {
        let said = cx.session(&workspace, &ask(&unit.body))?;
        let lane::Said::Done { candidate, .. } = said else {
            panic!("{said:?}");
        };
        last = Some(candidate);
    }
    let lane::Verdict::Pass(checked) = cx.check(&workspace, &last.unwrap(), &gate())? else {
        panic!("the suite passes");
    };
    let Some(merges) = merges else {
        return Ok(outcome_of_land(cx.land(&workspace, checked, &gate())?));
    };
    cx.land_by_pull_request(
        &workspace,
        checked,
        &PullRequest {
            title: unit.title.clone(),
            body: String::new(),
            merges,
            method: MergeMethod::Squash,
            fix: ask("Fix it."),
            review: None,
            gate: gate(),
            after_review: Vec::new(),
            rounds: 1,
            base_moved: BaseMoved::MergesAsChecked,
            conflict_rounds: 1,
            resolvers: Vec::new(),
            remarks_send_it_back: false,
        },
    )
}

fn add(harness: &Harness, title: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(title, "", "unit", harness.clock.now())
        .unwrap()
}

fn runs(harness: &Harness, program: lane::Program, plans: &[SessionPlan]) -> UnitId {
    for plan in plans {
        harness.plan(plan.clone());
    }
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        program,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    claim.unit.id
}

fn landed(harness: &Harness, file: &str) -> UnitId {
    add(harness, &format!("write {file}"));
    runs(harness, one_session, &[SessionPlan::writes(file, file)])
}

fn add_undo(harness: &Harness, undone: UnitId, commit: Option<&str>) -> Ensured {
    let new = NewUnit {
        title: "undo it",
        kind: "unit",
        starts_from: commit,
        ..NewUnit::default()
    };
    Tracker::new(&mut harness.store())
        .add_undo(undone, &new, harness.clock.now())
        .unwrap()
}

#[test]
fn a_clean_revert_lands_through_a_session_that_changes_nothing_and_keeps_every_later_change() {
    let harness = world();
    let first = landed(&harness, "one.txt");
    landed(&harness, "two.txt");
    let undone = undo(&harness, first).unwrap();
    let Revert::Made { commit, git_ref } = &undone.revert else {
        panic!("{undone:?}");
    };
    assert_eq!(undone.reports, ["wrote one.txt"]);
    assert_eq!(undone.later, []);
    let Ensured::Added(id) = add_undo(&harness, first, Some(commit)) else {
        panic!("nothing undid it yet");
    };
    support::push_elsewhere(&harness.origin, "three.txt", "landed meanwhile");
    assert_eq!(runs(&harness, one_session, &[says_done()]), id);
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(
        files_at(&harness.origin, "main"),
        ["three.txt", "two.txt"],
        "only the undone unit's file is gone"
    );
    let mut store = harness.store();
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert!(tidied.deleted_refs.contains(git_ref), "{tidied:?}");
}

#[test]
fn the_ref_of_a_revert_no_unit_took_is_kept_and_a_dropped_undo_lets_another_be_made() {
    let harness = world();
    let first = landed(&harness, "one.txt");
    let made = lane::undo_ref(first);
    undo(&harness, first).unwrap();
    let tidy = || {
        let mut store = harness.store();
        lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap()
    };
    assert!(!tidy().deleted_refs.contains(&made));
    let Ensured::Added(id) = add_undo(&harness, first, None) else {
        panic!("nothing undid it yet");
    };
    assert!(!tidy().deleted_refs.contains(&made));
    let Ensured::Exists(again) = add_undo(&harness, first, None) else {
        panic!("it is undone already");
    };
    assert_eq!(again.id, id);
    Tracker::new(&mut harness.store())
        .drop_unit(id, "not after all", harness.clock.now())
        .unwrap();
    assert!(tidy().deleted_refs.contains(&made));
    assert!(matches!(add_undo(&harness, first, None), Ensured::Added(_)));
}

#[test]
fn an_undo_that_finished_with_nothing_landed_lets_another_be_made() {
    let harness = world();
    let first = landed(&harness, "one.txt");
    let finished = |finish: &dyn Fn(&Harness)| {
        let Ensured::Added(id) = add_undo(&harness, first, None) else {
            panic!("nothing undoes it");
        };
        finish(&harness);
        assert_eq!(unit(&harness, id).state, State::Done);
        assert_eq!(
            Tracker::new(&mut harness.store()).undone_by(first).unwrap(),
            None
        );
    };
    finished(&|harness| {
        let claim = harness.claim_next("lane");
        Tracker::new(&mut harness.store())
            .finish(claim.unit.id, claim.attempt, "", harness.clock.now())
            .unwrap();
    });
    finished(&|harness| {
        runs(harness, one_session, &[says_done()]);
    });
    assert!(matches!(add_undo(&harness, first, None), Ensured::Added(_)));
}

fn hands_off(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let lane::Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        panic!("the session says it is done");
    };
    let lane::Verdict::Pass(checked) = cx.check(&workspace, &candidate, &gate())? else {
        panic!("the suite passes");
    };
    Ok(Outcome::HandedOff(cx.hand_off(
        &workspace,
        checked,
        &gate(),
    )?))
}

fn handed_off(harness: &Harness, file: &str) -> (UnitId, String) {
    add(harness, &format!("write {file}"));
    hands_off_what(harness, SessionPlan::writes(file, file))
}

fn hands_off_what(harness: &Harness, plan: SessionPlan) -> (UnitId, String) {
    harness.plan(plan);
    let claim = harness.claim_next("lane");
    let id = claim.unit.id;
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        hands_off,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedOff(_))),
        "{settled:?}"
    );
    let candidate = ref_of(harness, &lane::candidate_ref(id, claim.attempt)).unwrap();
    (id, candidate)
}

fn lander_takes_one(harness: &Harness) -> lane::LanderSettled {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    let mut settled = lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled.len(), 1, "{settled:?}");
    settled.remove(0)
}

fn takes_the_next_push_and_never_answers(origin: &Path) {
    let hooks = origin.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    os::write_program(
        hooks.join("reference-transaction"),
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\nrm -- \"$0\"\nkill -9 $PPID\n",
    )
    .unwrap();
}

#[test]
fn a_unit_whose_push_landed_unanswered_is_undone_after_its_candidate_is_taken_again() {
    for another_lands_between in [false, true] {
        let harness = world();
        let (id, _) = handed_off(&harness, "one.txt");
        support::push_elsewhere(&harness.origin, "before.txt", "landed before");
        takes_the_next_push_and_never_answers(&harness.origin);
        let unanswered = lander_takes_one(&harness);
        assert!(unanswered.ended.is_err(), "{unanswered:?}");
        assert_eq!(unit(&harness, id).state, State::ReadyToLand);
        let pushed = remote_head(&harness);
        assert!(files_at(&harness.origin, "main").contains(&String::from("one.txt")));
        let mut left = vec!["before.txt"];
        if another_lands_between {
            support::push_elsewhere(&harness.origin, "between.txt", "landed between");
            left.push("between.txt");
        }
        let again = lander_takes_one(&harness);
        assert_eq!(again.outcome_name(), "landed", "{again:?}");
        let undone = undo(&harness, id).unwrap();
        assert_eq!(undone.landed, [pushed]);
        assert_eq!(undone.reports, ["wrote one.txt"]);
        assert_eq!(files_once_undone(&harness, id), left);
    }
}

#[test]
fn a_unit_that_landed_no_change_of_its_own_is_not_said_to_have_changed_nothing() {
    let harness = world();
    add(&harness, "find nothing to do");
    let id = runs(&harness, one_session, &[says_done()]);
    let refused = undo(&harness, id).unwrap_err();
    assert!(
        matches!(refused, NotUndone::NoChangeOfItsOwn { .. }),
        "{refused}"
    );
    let refused = refused.to_string();
    assert!(
        refused.contains("find its commits with git log"),
        "{refused}"
    );
}

fn add_from(harness: &Harness, title: &str, start: &str) -> UnitId {
    let new = NewUnit {
        title,
        kind: "unit",
        starts_from: Some(start),
        ..NewUnit::default()
    };
    Tracker::new(&mut harness.store())
        .add_unit(&new, harness.clock.now())
        .unwrap()
}

#[test]
fn a_unit_pushed_with_the_unlanded_candidate_it_started_from_gets_no_revert() {
    for moved in [false, true] {
        let harness = world();
        let (lower, candidate) = handed_off(&harness, "lower.txt");
        add_from(&harness, "build on it", &candidate);
        if moved {
            support::push_elsewhere(&harness.origin, "before.txt", "landed before");
        }
        let plan = SessionPlan::writes("upper.txt", "upper");
        let upper = runs(&harness, one_session, &[plan]);
        let undone = withheld(&harness, upper);
        assert_eq!(undone.commits.len(), 1, "{undone:?}");
        let mut expected = vec![recorded_by(lower)];
        expected.extend(moved.then(|| built_on(lower)));
        expected.push(WhyNotSure::BeganOffTheBranch);
        assert_eq!(whys(&undone), expected);
        let open = undo(&harness, lower).unwrap_err();
        assert!(matches!(open, NotUndone::NotLanded { .. }), "{open}");
        let landed = lander_takes_one(&harness);
        assert_eq!(landed.outcome_name(), "landed", "{landed:?}");
        assert_eq!(
            whys(&withheld(&harness, lower)),
            [
                WhyNotSure::NotBroughtByItsLanding,
                WhyNotSure::AnotherUnitBeganOnIt(upper)
            ],
            "moved: {moved}"
        );
    }
}

#[test]
fn a_unit_that_lands_more_after_another_landed_a_copy_of_its_refused_candidate_gets_no_revert() {
    let harness = world();
    let (lower, candidate) = handed_off(&harness, "lower.txt");
    support::push_elsewhere(&harness.origin, "before.txt", "landed before");
    harness.check_fails_on_the_work_only("suite", 1);
    let refused = lander_takes_one(&harness);
    assert_eq!(refused.outcome_name(), "refused", "{refused:?}");
    harness.check_ends("suite", vec![exited(0)]);
    let tracker = |act: &dyn Fn(&mut Tracker<'_>)| act(&mut Tracker::new(&mut harness.store()));
    let now = harness.clock.now();
    tracker(&|tracker| {
        tracker.park(lower, "the other goes first", now).unwrap();
    });
    add_from(&harness, "build on it", &candidate);
    let plan = SessionPlan::writes("upper.txt", "upper");
    let upper = runs(&harness, one_session, &[plan]);
    tracker(&|tracker| {
        tracker.unpark(lower, "its turn", now).unwrap();
    });
    let reworked = hands_off_what(&harness, SessionPlan::writes("more.txt", "more"));
    assert_eq!(reworked.0, lower);
    let landed = lander_takes_one(&harness);
    assert_eq!(landed.outcome_name(), "landed", "{landed:?}");
    let undone = withheld(&harness, lower);
    assert_eq!(undone.commits.len(), 1, "{undone:?}");
    assert_eq!(
        whys(&undone),
        [
            WhyNotSure::DidNotLandWhole,
            WhyNotSure::NotBroughtByItsLanding,
            WhyNotSure::AnotherUnitBeganOnIt(upper)
        ]
    );
}

#[test]
fn a_unit_that_landed_only_the_candidate_it_took_in_gets_no_revert() {
    for (moved, starts_from_it) in [(false, true), (true, true), (true, false)] {
        let harness = world();
        let (maker, candidate) = handed_off(&harness, "lower.txt");
        if moved {
            support::push_elsewhere(&harness.origin, "before.txt", "landed before");
        }
        let plan = if starts_from_it {
            add_from(&harness, "land it as it is", &candidate);
            says_done()
        } else {
            add(&harness, "take it in");
            runs_git_first(&["cherry-pick", &candidate], says_done())
        };
        let lander = runs(&harness, one_session, &[plan]);
        let undone = withheld(&harness, lander);
        assert_eq!(undone.commits, Vec::<String>::new());
        assert_eq!(undone.not_sure[0].why, recorded_by(maker));
    }
}

fn runs_git_first(git: &[&str], then: SessionPlan) -> SessionPlan {
    SessionPlan {
        git_first: vec![git.iter().copied().map(String::from).collect()],
        ..then
    }
}

#[test]
fn a_unit_begun_on_the_branch_that_took_in_an_open_candidate_gets_no_revert() {
    let upper = || SessionPlan::writes("upper.txt", "upper");
    let rewritten = SessionPlan::writes("lower.txt", "taken in, then changed");
    for (take, then) in [
        (vec!["cherry-pick", "-n"], upper()),
        (vec!["merge", "--squash"], upper()),
        (vec!["cherry-pick", "-x"], says_done()),
        (vec!["cherry-pick", "-n"], rewritten),
    ] {
        for moved in [false, true] {
            let harness = world();
            let (lower, candidate) = handed_off(&harness, "lower.txt");
            if moved {
                support::push_elsewhere(&harness.origin, "before.txt", "landed before");
            }
            add(&harness, "take it in");
            let take = [take.as_slice(), &[candidate.as_str()]].concat();
            let taker = runs(
                &harness,
                one_session,
                &[runs_git_first(&take, then.clone())],
            );
            let undone = withheld(&harness, taker);
            assert_eq!(
                named(&undone)[0].0,
                may_hold(lower),
                "{take:?}, moved: {moved}"
            );
            assert_eq!(undone.not_sure.len(), 1, "{undone:?}");
            assert!(candidate.starts_with(undone.not_sure[0].commit.split_once(' ').unwrap().0));
        }
    }
}

#[test]
fn the_unit_whose_open_candidate_another_took_in_gets_no_revert_once_it_lands() {
    let harness = world();
    let (lower, candidate) = handed_off(&harness, "lower.txt");
    add(&harness, "take it in");
    let plan = SessionPlan::writes("upper.txt", "upper");
    let take = ["cherry-pick", "-n", &candidate];
    runs(&harness, one_session, &[runs_git_first(&take, plan)]);
    let landed = lander_takes_one(&harness);
    assert_eq!(landed.outcome_name(), "landed", "{landed:?}");
    let refused = undo(&harness, lower).unwrap_err();
    assert!(
        matches!(refused, NotUndone::NoChangeOfItsOwn { .. }),
        "{refused}"
    );
}

#[test]
fn an_open_candidate_withholds_only_the_revert_of_a_unit_that_holds_some_of_it_or_conflicts() {
    for (file, content, withholds) in [
        ("own.txt", "own", false),
        ("lower.txt", "lower.txt", true),
        ("lower.txt", "written another way", true),
    ] {
        let harness = world();
        let (lower, _) = handed_off(&harness, "lower.txt");
        add(&harness, "write a file");
        let id = runs(&harness, one_session, &[SessionPlan::writes(file, content)]);
        if withholds {
            assert_eq!(whys(&withheld(&harness, id)), [may_hold(lower)]);
        } else {
            assert_eq!(files_once_undone(&harness, id), Vec::<String>::new());
        }
    }
}

#[test]
fn a_candidate_that_conflicts_with_the_branch_withholds_only_what_touched_its_files() {
    for (file, withholds) in [("own.txt", false), ("lower.txt", true)] {
        let harness = world();
        let (lower, _) = handed_off(&harness, "lower.txt");
        support::push_elsewhere(&harness.origin, "lower.txt", "landed before");
        add(&harness, "write a file");
        let id = runs(&harness, one_session, &[SessionPlan::writes(file, "own")]);
        if withholds {
            assert_eq!(whys(&withheld(&harness, id)), [may_hold(lower)]);
        } else {
            assert_eq!(files_once_undone(&harness, id), ["lower.txt"]);
        }
    }
}

#[test]
fn a_candidate_that_landed_below_withholds_only_what_brought_some_of_it_back() {
    for (content, withholds) in [("new", false), ("lower.txt", true)] {
        let harness = world();
        support::push_elsewhere(&harness.origin, "lower.txt", "at first");
        let (lower, _) = handed_off(&harness, "lower.txt");
        support::push_elsewhere(&harness.origin, "before.txt", "landed before");
        let landed = lander_takes_one(&harness);
        assert_eq!(landed.outcome_name(), "landed", "{landed:?}");
        support::push_elsewhere(&harness.origin, "lower.txt", "changed since");
        add(&harness, "write it again");
        let plan = SessionPlan::writes("lower.txt", content);
        let id = runs(&harness, one_session, &[plan]);
        if withholds {
            assert_eq!(whys(&withheld(&harness, id)), [may_hold(lower)]);
        } else {
            assert_eq!(files_once_undone(&harness, id), ["before.txt", "lower.txt"]);
        }
    }
}

#[test]
fn a_lost_commit_withholds_the_revert_of_a_unit_worked_while_its_own_unit_was_open() {
    #[derive(Debug, PartialEq)]
    enum Open {
        Before,
        Meanwhile,
        Since,
    }
    for open in [Open::Before, Open::Meanwhile, Open::Since] {
        let harness = world();
        let lost = || {
            let (id, _) = handed_off(&harness, "lower.txt");
            let sql = harness.sql();
            let forget = "UPDATE candidate SET commit_sha = ?1 WHERE unit = ?2";
            sql.execute(forget, rusqlite::params!["1".repeat(40), id.0])
                .unwrap();
            harness.clock.advance(EVERY);
            id
        };
        let before = (open != Open::Since).then(&lost);
        if let (Open::Before, Some(id)) = (&open, before) {
            Tracker::new(&mut harness.store())
                .drop_unit(id, "not needed", harness.clock.now())
                .unwrap();
            harness.clock.advance(EVERY);
        }
        let id = landed(&harness, "own.txt");
        harness.clock.advance(EVERY);
        if open == Open::Since {
            lost();
        }
        if open == Open::Meanwhile {
            let why = WhyNotSure::OpenWorkWasLost(BTreeSet::from(before.map(|id| [id]).unwrap()));
            assert_eq!(whys(&withheld(&harness, id)), [why]);
        } else {
            assert_eq!(files_once_undone(&harness, id), Vec::<String>::new());
        }
    }
}

fn picks_then_writes(commit: &str, file: &str) -> SessionPlan {
    runs_git_first(&["cherry-pick", commit], SessionPlan::writes(file, file))
}

#[test]
fn a_unit_that_landed_mixed_with_anothers_commit_and_an_unrecorded_one_names_both_kinds() {
    let harness = world();
    let (taken, candidate) = handed_off(&harness, "taken.txt");
    add(&harness, "take it in halfway");
    let taker = runs(
        &harness,
        two_sessions,
        &[
            SessionPlan::writes("one.txt", "1"),
            picks_then_writes(&candidate, "two.txt"),
        ],
    );
    let undone = withheld(&harness, taker);
    assert_eq!(undone.commits.len(), 1, "{undone:?}");
    assert_eq!(
        whys(&undone),
        [recorded_by(taken), WhyNotSure::NobodyRecordedIt]
    );
}

#[test]
fn a_dropped_unit_whose_work_another_unit_landed_is_refused() {
    let harness = world();
    let (lower, candidate) = handed_off(&harness, "lower.txt");
    add_from(&harness, "build on it", &candidate);
    let plan = SessionPlan::writes("upper.txt", "upper");
    runs(&harness, one_session, &[plan]);
    Tracker::new(&mut harness.store())
        .drop_unit(lower, "it landed with the other", harness.clock.now())
        .unwrap();
    let refused = undo(&harness, lower).unwrap_err();
    assert!(matches!(refused, NotUndone::NotLanded { .. }), "{refused}");
}

#[test]
fn a_unit_that_melted_another_ones_candidate_into_its_own_commit_gets_no_revert() {
    let harness = world();
    let (lower, candidate) = handed_off(&harness, "lower.txt");
    add_from(&harness, "melt it in", &candidate);
    let upper = runs(
        &harness,
        one_session,
        &[melts_what_it_began_on("upper.txt")],
    );
    let undone = withheld(&harness, upper);
    assert_eq!(undone.commits.len(), 1, "{undone:?}");
    assert_eq!(
        whys(&undone),
        [built_on(lower), WhyNotSure::BeganOffTheBranch]
    );
}

#[test]
fn work_brought_back_after_it_was_undone_gets_no_revert_with_what_brought_it_back() {
    let harness = world();
    let first = landed(&harness, "one.txt");
    let work = remote_head(&harness);
    let Revert::Made { commit, .. } = undo(&harness, first).unwrap().revert else {
        panic!("nothing landed since");
    };
    add_undo(&harness, first, Some(&commit));
    runs(&harness, one_session, &[says_done()]);
    add(&harness, "bring it back");
    let again = runs(
        &harness,
        one_session,
        &[picks_then_writes(&work, "two.txt")],
    );
    assert_eq!(whys(&withheld(&harness, again)), [recorded_by(first)]);
}

#[test]
fn a_hand_off_on_an_older_base_claims_nothing_that_landed_in_between() {
    let harness = world();
    let base = remote_head(&harness);
    let between = landed(&harness, "between.txt");
    let stale = add_from(&harness, "catch up", &base);
    let moves_up = SessionPlan {
        git_first: vec![
            ["fetch", "-q", "origin"].map(String::from).to_vec(),
            ["rebase", "-q", "origin/main"].map(String::from).to_vec(),
        ],
        ..SessionPlan::writes("own.txt", "own")
    };
    assert_eq!(hands_off_what(&harness, moves_up).0, stale);
    let landed = lander_takes_one(&harness);
    assert_eq!(landed.outcome_name(), "landed", "{landed:?}");
    assert_eq!(files_once_undone(&harness, stale), ["between.txt"]);
    assert_eq!(files_once_undone(&harness, between), ["own.txt"]);
}

#[test]
fn a_unit_whose_earlier_session_left_an_unrecorded_commit_gets_no_revert() {
    let harness = world();
    add(&harness, "write two files");
    let plans = ["one.txt", "two.txt"].map(|file| SessionPlan::writes(file, file));
    let id = runs(&harness, two_sessions, &plans);
    let undone = withheld(&harness, id);
    assert_eq!(undone.commits.len(), 1, "{undone:?}");
    assert_eq!(whys(&undone), [WhyNotSure::NobodyRecordedIt]);
}

fn leaves_its_work(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &ask(&unit.body))?;
    Ok(
        support::outcome_of(said).unwrap_or_else(|_| Outcome::HandedBack {
            why: String::from("its check failed"),
        }),
    )
}

fn left_by_a_session(harness: &Harness, plan: SessionPlan) -> UnitId {
    harness.plan(plan);
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        leaves_its_work,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    let now = harness.clock.now();
    Tracker::new(&mut harness.store())
        .park(claim.unit.id, "another goes first", now)
        .unwrap();
    claim.unit.id
}

fn takes_its_turn(harness: &Harness, id: UnitId, plan: SessionPlan) {
    Tracker::new(&mut harness.store())
        .unpark(id, "its turn", harness.clock.now())
        .unwrap();
    assert_eq!(runs(harness, one_session, &[plan]), id);
}

#[test]
fn work_an_earlier_session_left_and_another_unit_landed_withholds_the_revert_of_both() {
    for submits in [Submitted::Done, Submitted::HandsBack] {
        for adds_to_it in [true, false] {
            let harness = world();
            add(&harness, "write two files");
            let left = left_by_a_session(
                &harness,
                SessionPlan {
                    submits: vec![(submits, String::from("not finished"))],
                    ..SessionPlan::writes("one.txt", "1")
                },
            );
            let branch = harness.branch(left.0);
            let work = git(&harness.root, &["rev-parse", &branch]);
            add_from(&harness, "land what it left", &work);
            let plan = if adds_to_it {
                SessionPlan::writes("upper.txt", "upper")
            } else {
                says_done()
            };
            let taker = runs(&harness, one_session, &[plan]);
            assert_eq!(
                whys(&withheld(&harness, taker)),
                [recorded_by(left), WhyNotSure::BeganOffTheBranch]
            );
            takes_its_turn(&harness, left, SessionPlan::writes("two.txt", "2"));
            let undone = withheld(&harness, left);
            assert_eq!(undone.commits.len(), 1, "{undone:?}");
            let why = if adds_to_it {
                WhyNotSure::NotBroughtByItsLanding
            } else {
                recorded_by(taker)
            };
            assert_eq!(
                whys(&undone),
                [why, WhyNotSure::AnotherUnitBeganOnIt(taker)]
            );
        }
    }
}

#[test]
fn a_session_that_changed_nothing_claims_no_commit_it_found() {
    let harness = world();
    support::push_elsewhere(&harness.origin, "before.txt", "landed before");
    add(&harness, "find nothing at first");
    let idle = left_by_a_session(&harness, says_done());
    let first = landed(&harness, "one.txt");
    Tracker::new(&mut harness.store())
        .unpark(idle, "its turn", harness.clock.now())
        .unwrap();
    let moves_up = SessionPlan {
        git_first: vec![
            ["fetch", "-q", "origin"].map(String::from).to_vec(),
            ["reset", "-q", "--hard", "origin/main"]
                .map(String::from)
                .to_vec(),
        ],
        ..says_done()
    };
    assert_eq!(left_by_a_session(&harness, moves_up), idle);
    assert_eq!(files_once_undone(&harness, first), ["before.txt"]);
    takes_its_turn(&harness, idle, SessionPlan::writes("two.txt", "2"));
    assert_eq!(files_once_undone(&harness, idle), ["before.txt", "one.txt"]);
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum KeptBy {
    Tidy,
    TheNextAttempt,
    TheEndOfItsProgram,
}

fn stops_with_work_left(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    std::fs::write(workspace.path.join("one.txt"), "1").unwrap();
    Ok(Outcome::HandedBack {
        why: String::from("it stopped halfway"),
    })
}

fn only_takes_its_tree(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    cx.workspace()?;
    Ok(Outcome::HandedBack {
        why: String::from("not now"),
    })
}

fn hands_back(harness: &Harness, program: lane::Program) {
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        program,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
}

fn left_with_no_session(harness: &Harness, kept_by: KeptBy) -> (UnitId, String) {
    let id = add(harness, "write two files");
    if kept_by == KeptBy::TheEndOfItsProgram {
        hands_back(harness, stops_with_work_left);
    } else {
        let lapsed = harness.claim_next("lane");
        let mut store = harness.store();
        let tree = {
            let mut setup = harness.setup(&mut store, &harness.worker);
            Cx::new(&mut setup, &lapsed).workspace().unwrap().path
        };
        std::fs::write(tree.join("one.txt"), "1").unwrap();
        harness.clock.advance(SignedDuration::from_mins(31));
        harness.expire();
        if kept_by == KeptBy::Tidy {
            lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
        } else {
            hands_back(harness, only_takes_its_tree);
        }
    }
    Tracker::new(&mut harness.store())
        .park(id, "another goes first", harness.clock.now())
        .unwrap();
    let work = git(&harness.root, &["rev-parse", &harness.branch(id.0)]);
    assert_eq!(files_at(&harness.root, &work), ["one.txt"], "{kept_by:?}");
    (id, work)
}

fn melts_what_it_began_on(file: &str) -> SessionPlan {
    SessionPlan {
        git_first: vec![
            ["reset", "-q", "--soft", "HEAD~1"]
                .map(String::from)
                .to_vec(),
        ],
        ..SessionPlan::writes(file, file)
    }
}

#[test]
fn neither_a_unit_begun_on_work_wf_kept_for_another_nor_that_other_unit_gets_a_revert() {
    for kept_by in [
        KeptBy::Tidy,
        KeptBy::TheNextAttempt,
        KeptBy::TheEndOfItsProgram,
    ] {
        for melts in [false, true] {
            let harness = world();
            let (left, work) = left_with_no_session(&harness, kept_by);
            add_from(&harness, "land what it left", &work);
            let plan = if melts {
                melts_what_it_began_on("upper.txt")
            } else {
                SessionPlan::writes("upper.txt", "upper")
            };
            let taker = runs(&harness, one_session, &[plan]);
            let began = whys(&withheld(&harness, taker));
            assert!(
                began.contains(&WhyNotSure::BeganOffTheBranch),
                "{kept_by:?}, melts: {melts}: {began:?}"
            );
            takes_its_turn(&harness, left, SessionPlan::writes("two.txt", "2"));
            let undone = withheld(&harness, left);
            let began = undone.not_sure.last().unwrap();
            assert_eq!(
                began.why,
                WhyNotSure::AnotherUnitBeganOnIt(taker),
                "{kept_by:?}, melts: {melts}"
            );
            let (named, _) = began.commit.split_once(' ').unwrap();
            assert!(work.starts_with(named), "{began:?}");
        }
    }
}

#[test]
fn a_unit_begun_off_the_branch_withholds_no_revert_of_a_unit_it_took_nothing_from() {
    let harness = world();
    add(&harness, "write two files");
    let early = left_by_a_session(&harness, says_done());
    let (_, work) = left_with_no_session(&harness, KeptBy::Tidy);
    add_from(&harness, "land what it left", &work);
    runs(
        &harness,
        one_session,
        &[SessionPlan::writes("upper.txt", "upper")],
    );
    let moves_up = SessionPlan {
        git_first: vec![
            ["fetch", "-q", "origin"].map(String::from).to_vec(),
            ["rebase", "-q", "origin/main"].map(String::from).to_vec(),
        ],
        ..SessionPlan::writes("early.txt", "early")
    };
    takes_its_turn(&harness, early, moves_up);
    harness.clock.advance(EVERY);
    let late = landed(&harness, "late.txt");
    assert_eq!(
        files_once_undone(&harness, early),
        ["late.txt", "one.txt", "upper.txt"]
    );
    assert_eq!(
        files_once_undone(&harness, late),
        ["early.txt", "one.txt", "upper.txt"]
    );
}

#[test]
fn an_undo_that_landed_from_the_revert_wf_made_is_undone_in_turn() {
    let harness = world();
    let first = landed(&harness, "one.txt");
    landed(&harness, "two.txt");
    let Revert::Made { commit, .. } = undo(&harness, first).unwrap().revert else {
        panic!("nothing conflicts");
    };
    let Ensured::Added(id) = add_undo(&harness, first, Some(&commit)) else {
        panic!("nothing undid it yet");
    };
    runs(&harness, one_session, &[says_done()]);
    assert_eq!(files_once_undone(&harness, id), ["one.txt", "two.txt"]);
}

fn lands_twice(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    sessions_then(cx, unit, 1, None)?;
    sessions_then(cx, unit, 1, None)
}

#[test]
fn a_unit_that_landed_as_several_recorded_commits_is_undone_whole() {
    let harness = world();
    add(&harness, "land twice");
    let id = runs(
        &harness,
        lands_twice,
        &[
            SessionPlan::writes("one.txt", "1"),
            SessionPlan::writes("one.txt", "2"),
        ],
    );
    landed(&harness, "later.txt");
    let undone = undo(&harness, id).unwrap();
    assert_eq!(undone.landed.len(), 2, "{undone:?}");
    assert_eq!(undone.commits.len(), 2, "{undone:?}");
    assert_eq!(files_once_undone(&harness, id), ["later.txt"]);
}

#[test]
fn a_pull_request_is_undone_whole_when_squashed_and_gets_no_revert_when_merged() {
    for method in ["--squash", "--merge"] {
        let harness = world();
        let gh = FakeGh::new(&harness);
        let id = add(&harness, "write two files");
        harness.plan(SessionPlan::writes("one.txt", "1"));
        harness.plan(SessionPlan::writes("two.txt", "2"));
        let probes = lane::pull_request_probes(&gh.shared(), &Repo::new(&harness.root), EVERY);
        let work = || {
            let mut store = harness.store();
            let ticking = harness.clock.clone();
            let run_probes =
                |store: &mut store::Store| support::ask_probes(store, &probes, &|| ticking.now());
            let mut setup = harness.setup(&mut store, &harness.worker);
            setup.settings.gh = gh.shared();
            setup.settings.probes = probes.iter().map(|probe| probe.name.clone()).collect();
            setup.settings.poll = EVERY;
            setup.between_polls = Some(&run_probes);
            let programs = Programs::new().with("unit", owner_merges);
            lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap()
        };
        work();
        support::push_elsewhere(&harness.origin, "before.txt", "landed before the merge");
        gh.owner_merges(1, method);
        support::push_elsewhere(&harness.origin, "after.txt", "landed after the merge");
        harness.clock.advance(EVERY);
        work();
        assert_eq!(unit(&harness, id).state, State::Done, "{method}");
        if method == "--squash" {
            let left = files_once_undone(&harness, id);
            assert_eq!(left, ["after.txt", "before.txt"]);
        } else {
            assert_eq!(
                whys(&withheld(&harness, id)),
                [WhyNotSure::Merge, WhyNotSure::NobodyRecordedIt]
            );
        }
    }
}

struct Github {
    harness: Harness,
    dev: PathBuf,
}

impl Github {
    fn new() -> Github {
        let harness = world();
        let dev = harness.dir.path().join("dev");
        let origin = harness.origin.to_str().unwrap();
        git(harness.dir.path(), &["clone", "-q", origin, "dev"]);
        Github { harness, dev }
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.dev, args)
    }

    fn commit(&self, file: &str, content: &str) -> String {
        std::fs::write(self.dev.join(file), content).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", &format!("write {file}")]);
        self.head()
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn on(&self, branch: &str, from: &str) {
        self.git(&["checkout", "-q", "-B", branch, from]);
    }

    fn branch_with(&self, branch: &str, file: &str) -> String {
        self.on(branch, "main");
        self.commit(file, file)
    }

    fn merge_into(&self, branch: &str, heads: &[&str]) -> String {
        self.git(&["checkout", "-q", branch]);
        self.git(&[&["merge", "-q", "--no-ff", "-m", "Merge"], heads].concat());
        self.head()
    }

    fn push(&self) {
        self.git(&["push", "-q", "--all", "origin"]);
    }

    fn squash(&self, branch: &str) -> String {
        self.git(&["checkout", "-q", "main"]);
        self.git(&["merge", "-q", "--squash", branch]);
        let head = self.git(&["rev-parse", branch]);
        self.git(&["commit", "-q", "-m", &format!("Squash {head}")]);
        self.head()
    }

    fn pushed(&self, id: UnitId, onto: &str, commit: &str) {
        self.step(
            id,
            tracker::LANDING_PUSH_STEP,
            &json!({"commit": commit, "onto": onto}),
            &json!({"push": "landed", "already": false}),
        );
    }

    fn pushed_by_a_later_attempt(&self, id: UnitId, onto: &str, commit: &str) {
        self.pushed(id, onto, commit);
        self.harness
            .sql()
            .execute("UPDATE effect SET attempt = 2 WHERE unit = ?1", [id.0])
            .unwrap();
    }

    fn candidate(&self, id: UnitId, base: &str, commit: &str) {
        self.harness
            .sql()
            .execute(
                "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks)
                 VALUES (?1, 1, ?2, ?3, 0, '{}', '[]')",
                rusqlite::params![id.0, commit, base],
            )
            .unwrap();
    }

    fn done(&self, title: &str) -> UnitId {
        let id = add(&self.harness, title);
        let claim = self.harness.claim_next("lane");
        Tracker::new(&mut self.harness.store())
            .finish(id, claim.attempt, "", self.harness.clock.now())
            .unwrap();
        id
    }

    fn step(
        &self,
        unit: UnitId,
        kind: &str,
        input: &serde_json::Value,
        result: &serde_json::Value,
    ) {
        let sql = self.harness.sql();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (?1, 1, (SELECT count(*) FROM effect), ?2, ?3, 0)",
            rusqlite::params![unit.0, kind, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = 0 WHERE id = last_insert_rowid()",
            [result.to_string()],
        )
        .unwrap();
    }

    fn merged(&self, number: u64, head: &str, commit: &str) -> UnitId {
        let id = self.done(&format!("pull request {number}"));
        self.lands(id, number, head, commit);
        id
    }

    fn lands(&self, id: UnitId, number: u64, head: &str, commit: &str) {
        let asked = json!({"number": number, "head": head});
        self.step(id, lane::MERGED_ALREADY_STEP, &asked, &json!(commit));
        self.step(
            id,
            tracker::PULL_REQUEST_LANDED_STEP,
            &json!({"number": number, "commit": commit}),
            &json!({"commit": commit, "files": "unknown"}),
        );
    }

    fn factory_squashes(&self, id: UnitId, number: u64, head: &str, commit: &str) {
        self.step(
            id,
            lane::PULL_REQUEST_MERGE_STEP,
            &json!({"number": number, "head": head, "method": "squash"}),
            &json!({"merge": "merged", "commit": commit}),
        );
        self.step(
            id,
            tracker::PULL_REQUEST_LANDED_STEP,
            &json!({"number": number, "commit": commit}),
            &json!({"commit": commit, "files": "unknown"}),
        );
    }

    fn left(&self, id: UnitId) -> Vec<String> {
        files_once_undone(&self.harness, id)
    }

    fn whys(&self, id: UnitId) -> Vec<WhyNotSure> {
        whys(&withheld(&self.harness, id))
    }
}

#[test]
fn units_that_landed_in_one_merge_get_no_revert() {
    let github = Github::new();
    let one = github.branch_with("one", "one.txt");
    let two = github.branch_with("two", "two.txt");
    let merge = github.merge_into("main", &[&one, &two]);
    github.push();
    let first = github.merged(1, &one, &merge);
    github.merged(2, &two, &merge);
    assert_eq!(github.whys(first)[0], WhyNotSure::Merge);
}

#[test]
fn a_pull_request_of_several_commits_that_was_rebased_onto_main_gets_no_revert() {
    let github = Github::new();
    github.branch_with("one", "one.txt");
    let head = github.commit("two.txt", "2");
    github.git(&["checkout", "-q", "main"]);
    github.commit("main.txt", "main");
    github.git(&["cherry-pick", "main..one"]);
    let landed = github.head();
    github.push();
    let id = github.merged(1, &head, &landed);
    let undone = withheld(&github.harness, id);
    assert_eq!(undone.commits.len(), 1, "{undone:?}");
    assert_eq!(whys(&undone), [WhyNotSure::BelowPullRequest(1)]);
    assert!(undone.not_sure[0].commit.ends_with("write one.txt"));
}

#[test]
fn a_branch_pushed_straight_onto_main_gets_no_revert() {
    let github = Github::new();
    github.commit("one.txt", "1");
    let head = github.commit("two.txt", "2");
    github.push();
    let id = github.merged(1, &head, &head);
    assert_eq!(github.whys(id), [WhyNotSure::BelowPullRequest(1)]);
}

#[test]
fn a_branch_pushed_straight_onto_main_before_the_factory_could_squash_it_gets_no_revert() {
    let github = Github::new();
    github.commit("one.txt", "1");
    let head = github.commit("two.txt", "2");
    github.push();
    let id = github.done("pushed while it waited for a lane");
    github.factory_squashes(id, 1, &head, &head);
    let undone = withheld(&github.harness, id);
    assert_eq!(whys(&undone), [WhyNotSure::BelowPullRequest(1)]);
    assert!(undone.not_sure[0].commit.ends_with("write one.txt"));
}

#[test]
fn a_squash_that_holds_more_than_the_recorded_head_or_whose_head_is_lost_gets_no_revert() {
    let github = Github::new();
    let seen = github.branch_with("one", "one.txt");
    github.commit("unseen.txt", "pushed at the last moment");
    let landed = github.squash("one");
    github.push();
    let more = github.merged(1, &seen, &landed);
    let lost = github.merged(2, &"1".repeat(40), &landed);
    for (id, number) in [(more, 1), (lost, 2)] {
        assert!(
            github
                .whys(id)
                .contains(&WhyNotSure::BelowPullRequest(number))
        );
    }
}

#[test]
fn a_unit_that_lands_after_anothers_squash_held_part_of_its_work_gets_no_revert() {
    for by_pull_request in [true, false] {
        let github = Github::new();
        let base = github.head();
        let lower = github.branch_with("one", "lower.txt");
        github.on("two", "one");
        let upper = github.commit("upper.txt", "upper");
        let first = github.squash("two");
        github.git(&["checkout", "-q", "one"]);
        let head = github.commit("more.txt", "more");
        let second = if by_pull_request {
            github.squash("one")
        } else {
            github.git(&["checkout", "-q", "main"]);
            github.git(&["cherry-pick", &head]);
            github.head()
        };
        github.push();
        github.merged(2, &upper, &first);
        let id = github.done("land the rest of it");
        if by_pull_request {
            let opened = json!({"number": 1, "head": lower});
            github.step(id, tracker::PULL_REQUEST_STEP, &json!({}), &opened);
            github.factory_squashes(id, 1, &head, &second);
        } else {
            github.candidate(id, &base, &head);
            github.pushed(id, &first, &second);
        }
        let undone = withheld(&github.harness, id);
        let mut expected = vec![(WhyNotSure::DidNotLandWhole, "write more.txt")];
        expected.extend(by_pull_request.then_some((LANDED_BEFORE, "write lower.txt")));
        assert_eq!(named(&undone), expected);
        assert_eq!(undone.commits.len(), 1, "{undone:?}");
    }
}

#[test]
fn a_unit_whose_branch_took_in_the_squash_that_held_part_of_its_work_gets_no_revert() {
    for merged_in in [true, false] {
        let github = Github::new();
        let base = github.head();
        let lower = github.branch_with("one", "lower.txt");
        github.on("two", "one");
        let upper = github.commit("upper.txt", "upper");
        let first = github.squash("two");
        let (head, second) = if merged_in {
            github.git(&["checkout", "-q", "one"]);
            github.commit("more.txt", "more");
            let head = github.merge_into("one", &["main"]);
            (head, github.squash("one"))
        } else {
            github.git(&["checkout", "-q", "one"]);
            github.git(&["rebase", "-q", "main"]);
            assert_eq!(github.head(), first, "nothing of it is left");
            let head = github.commit("more.txt", "more");
            github.git(&["checkout", "-q", "main"]);
            github.git(&["merge", "-q", "--ff-only", "one"]);
            (head.clone(), head)
        };
        github.push();
        github.merged(2, &upper, &first);
        let id = github.done("land the rest of it");
        if merged_in {
            let opened = json!({"number": 1, "head": lower});
            github.step(id, tracker::PULL_REQUEST_STEP, &json!({}), &opened);
            github.factory_squashes(id, 1, &head, &second);
        } else {
            github.candidate(id, &base, &lower);
            github.pushed_by_a_later_attempt(id, &first, &second);
        }
        let undone = withheld(&github.harness, id);
        assert_eq!(named(&undone), [(LANDED_BEFORE, "write lower.txt")]);
        assert_eq!(undone.commits.len(), 1, "{undone:?}");
    }
}

#[test]
fn earlier_work_withholds_the_revert_only_when_the_branch_below_holds_some_of_it_or_conflicts() {
    for (below, content, withholds) in [
        ("before.txt", "before", false),
        ("two.txt", "2", true),
        ("one.txt", "another one", true),
    ] {
        let github = Github::new();
        let base = github.head();
        github.on("work", "main");
        github.commit("one.txt", "1");
        let refused = github.commit("two.txt", "2");
        github.on("below", "main");
        github.commit(below, content);
        let before = github.squash("below");
        let landed = github.commit("three.txt", "3");
        github.push();
        let id = github.done("do it another way");
        github.candidate(id, &base, &refused);
        github.pushed_by_a_later_attempt(id, &before, &landed);
        if withholds {
            assert_eq!(github.whys(id), [LANDED_BEFORE], "{below}");
        } else {
            assert_eq!(github.left(id), [below]);
        }
    }
}

#[test]
fn a_second_pull_request_that_landed_in_part_right_on_the_first_gets_no_revert() {
    let github = Github::new();
    github.branch_with("second", "lower.txt");
    github.on("other", "second");
    let other = github.commit("upper.txt", "upper");
    let first = github.branch_with("first", "one.txt");
    let others = github.squash("other");
    let landed_first = github.squash("first");
    github.git(&["checkout", "-q", "second"]);
    let second = github.commit("more.txt", "more");
    let landed_second = github.squash("second");
    github.push();
    github.merged(1, &other, &others);
    let id = github.merged(2, &first, &landed_first);
    github.lands(id, 3, &second, &landed_second);
    assert_eq!(github.whys(id), [WhyNotSure::DidNotLandWhole]);
}

#[test]
fn a_pull_request_the_factory_squashed_is_undone_whole_unless_its_head_is_lost() {
    let github = Github::new();
    github.branch_with("one", "one.txt");
    let head = github.commit("two.txt", "2");
    github.git(&["checkout", "-q", "main"]);
    github.commit("before.txt", "before");
    let landed = github.squash("one");
    github.push();
    let whole = github.done("squashed whole");
    github.factory_squashes(whole, 1, &head, &landed);
    assert_eq!(github.left(whole), ["before.txt"]);
    let lost = github.done("squashed from a lost head");
    github.factory_squashes(lost, 2, &"1".repeat(40), &landed);
    assert!(github.whys(lost).contains(&WhyNotSure::LostFromTheCheckout));
}

#[test]
fn a_recorded_commit_the_checkout_lost_withholds_the_revert() {
    let github = Github::new();
    let base = github.head();
    let landed = github.commit("one.txt", "1");
    github.push();
    let id = github.done("land it");
    github.pushed(id, &base, &landed);
    assert_eq!(github.left(id), Vec::<String>::new());
    github.candidate(id, &base, &"1".repeat(40));
    assert_eq!(github.whys(id), [WhyNotSure::LostFromTheCheckout]);
}

#[test]
fn a_squashed_pull_request_built_on_another_ones_open_head_gets_no_revert() {
    let github = Github::new();
    let lower = github.branch_with("lower", "lower.txt");
    github.on("upper", "lower");
    let upper = github.commit("upper.txt", "upper");
    let landed = github.squash("upper");
    github.push();
    let open = github.done("still open");
    let opened = json!({"number": 1, "head": lower});
    github.step(open, tracker::PULL_REQUEST_STEP, &json!({}), &opened);
    let above = github.merged(2, &upper, &landed);
    assert_eq!(github.whys(above), [built_on(open)]);
}

#[test]
fn a_commit_that_landed_between_two_landings_of_a_unit_withholds_the_revert() {
    for recorded in [false, true] {
        let github = Github::new();
        let base = github.head();
        let first = github.commit("one.txt", "1");
        let between = github.commit("between.txt", "between");
        let second = github.commit("two.txt", "2");
        github.push();
        let id = github.done("land twice");
        github.pushed(id, &base, &first);
        let why = if recorded {
            let other = github.done("land between");
            github.pushed(other, &first, &between);
            recorded_by(other)
        } else {
            WhyNotSure::NobodyRecordedIt
        };
        github.pushed(id, &between, &second);
        let undone = withheld(&github.harness, id);
        assert_eq!(undone.commits.len(), 2, "{undone:?}");
        assert_eq!(whys(&undone), [why]);
    }
}

#[test]
fn a_hand_off_records_its_commit_only_when_its_base_is_directly_below_it() {
    for directly in [true, false] {
        let github = Github::new();
        let older = github.head();
        let base = github.commit("before.txt", "before");
        let lower = github.commit("one.txt", "1");
        let upper = github.commit("two.txt", "2");
        github.push();
        let id = github.done("hand off, then land");
        github.candidate(id, if directly { &base } else { &older }, &lower);
        github.pushed(id, &base, &upper);
        if directly {
            assert_eq!(github.left(id), ["before.txt"]);
        } else {
            assert_eq!(github.whys(id), [WhyNotSure::HandedOffOnAnOlderBase]);
        }
    }
}

#[test]
fn a_recorded_commit_that_something_else_brought_to_the_branch_withholds_the_revert() {
    let github = Github::new();
    let base = github.head();
    let early = github.commit("early.txt", "early");
    let between = github.commit("between.txt", "between");
    let late = github.commit("late.txt", "late");
    github.push();
    let id = github.done("half of it came earlier");
    github.candidate(id, &base, &early);
    github.pushed(id, &between, &late);
    assert_eq!(github.whys(id), [WhyNotSure::NotBroughtByItsLanding]);
}

#[test]
fn only_later_units_that_touched_the_same_files_are_named() {
    let github = Github::new();
    let merge = |number: u64, file: &str, content: &str| {
        let branch = format!("work-{number}");
        github.on(&branch, "main");
        let head = github.commit(file, content);
        let landed = github.squash(&branch);
        github.merged(number, &head, &landed)
    };
    merge(1, "shared.txt", "a\nb\nc\nd\ne\nf\ng\n");
    let undone = merge(2, "shared.txt", "A\nb\nc\nd\ne\nf\ng\n");
    let same = merge(3, "shared.txt", "A\nb\nc\nd\ne\nf\nG\n");
    merge(4, "other.txt", "other");
    github.push();
    let told = undo(&github.harness, undone).unwrap();
    let later: Vec<_> = told
        .later
        .iter()
        .map(|later| (later.unit, later.title.as_str(), later.files.clone()))
        .collect();
    assert_eq!(
        later,
        [(same, "pull request 3", vec![String::from("shared.txt")])]
    );
    let Revert::Made { commit, .. } = &told.revert else {
        panic!("{told:?}");
    };
    assert_eq!(
        git(
            &github.harness.root,
            &["show", &format!("{commit}:shared.txt")]
        ),
        "a\nb\nc\nd\ne\nf\nG"
    );
}

#[test]
fn a_revert_that_conflicts_names_its_files_and_leaves_no_ref() {
    let harness = world();
    let first = landed(&harness, "one.txt");
    undo(&harness, first).unwrap();
    assert!(ref_of(&harness, &lane::undo_ref(first)).is_some());
    add(&harness, "write it over");
    let over = SessionPlan::writes("one.txt", "built on top");
    let second = runs(&harness, one_session, &[over]);
    let undone = undo(&harness, first).unwrap();
    assert_eq!(
        undone.revert,
        Revert::Conflicts {
            files: vec![String::from("one.txt")]
        }
    );
    assert_eq!(undone.later[0].unit, second);
    assert_eq!(ref_of(&harness, &lane::undo_ref(first)), None);
}

#[test]
fn a_unit_with_nothing_on_the_branch_is_refused_with_what_to_do_instead() {
    let harness = world();
    let refused = |id: UnitId| undo(&harness, id).unwrap_err().to_string();
    let tracker = |act: &dyn Fn(&mut Tracker<'_>)| act(&mut Tracker::new(&mut harness.store()));
    let now = harness.clock.now();
    let id = add(&harness, "not landed");
    let told = refused(id);
    assert!(told.contains("it is queued"), "{told}");
    assert!(told.contains("tracker drop 1 --note WHY"), "{told}");
    let claim = harness.claim_next("lane");
    assert!(refused(id).contains("a lane is working it"));
    tracker(&|tracker| {
        tracker.finish(id, claim.attempt, "", now).unwrap();
    });
    assert!(refused(id).contains("finished without a commit"));
    let dropped = add(&harness, "dropped");
    tracker(&|tracker| {
        tracker.drop_unit(dropped, "", now).unwrap();
    });
    assert!(refused(dropped).contains("it was dropped"));
}

#[test]
fn a_change_the_branch_no_longer_holds_is_refused() {
    let harness = world();
    let seed = remote_head(&harness);
    let id = landed(&harness, "one.txt");
    let elsewhere = harness.dir.path().join("elsewhere");
    let origin = harness.origin.to_str().unwrap();
    git(harness.dir.path(), &["clone", "-q", origin, "elsewhere"]);
    git(&elsewhere, &["revert", "--no-edit", "HEAD"]);
    git(&elsewhere, &["push", "-q", "origin", "main"]);
    let refused = undo(&harness, id).unwrap_err();
    assert!(
        matches!(refused, NotUndone::GoneAlready { .. }),
        "{refused}"
    );
    git(
        &elsewhere,
        &["push", "-q", "-f", "origin", &format!("{seed}:main")],
    );
    let refused = undo(&harness, id).unwrap_err();
    assert!(
        matches!(refused, NotUndone::NotOnTheBranch { .. }),
        "{refused}"
    );
}
