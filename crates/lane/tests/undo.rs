#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use lane::{
    BaseMoved, Clock, Cx, MergeMethod, Merges, Mode, NotUndone, Outcome, Programs, PullRequest,
    Repo, Revert, Stop, Submitted, Undoing, Undone,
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
    sessions_then(cx, unit, 2, Some(Merges::Owner))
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
    sessions_then_hand_off(cx, unit, 1)
}

fn hands_off_after_two_sessions(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    sessions_then_hand_off(cx, unit, 2)
}

fn sessions_then_hand_off(cx: &mut Cx<'_>, unit: &Unit, sessions: u32) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    for _ in 1..sessions {
        cx.session(&workspace, &ask(&unit.body))?;
    }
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
    handed_off_by(harness, hands_off, &[SessionPlan::writes(file, file)])
}

fn handed_off_by(
    harness: &Harness,
    program: lane::Program,
    plans: &[SessionPlan],
) -> (UnitId, String) {
    for plan in plans {
        harness.plan(plan.clone());
    }
    let claim = harness.claim_next("lane");
    let id = claim.unit.id;
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        program,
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
fn a_unit_pushed_with_the_unlanded_candidate_it_started_from_is_undone_alone() {
    for moved in [false, true] {
        let harness = world();
        let (lower, candidate) = handed_off(&harness, "lower.txt");
        add_from(&harness, "build on it", &candidate);
        let mut others = Vec::new();
        if moved {
            support::push_elsewhere(&harness.origin, "before.txt", "landed before");
            others.push("before.txt");
        }
        let upper = runs(
            &harness,
            one_session,
            &[SessionPlan::writes("upper.txt", "upper")],
        );
        let without_upper = [others.clone(), vec!["lower.txt"]].concat();
        let without_lower = [others, vec!["upper.txt"]].concat();
        let undone = undo(&harness, upper).unwrap();
        assert_eq!(undone.commits.len(), 1, "{undone:?}");
        assert_eq!(files_once_undone(&harness, upper), without_upper);
        let open = undo(&harness, lower).unwrap_err();
        assert!(matches!(open, NotUndone::NotLanded { .. }), "{open}");
        let landed = lander_takes_one(&harness);
        assert_eq!(landed.outcome_name(), "landed", "{landed:?}");
        assert_eq!(files_once_undone(&harness, upper), without_upper);
        assert_eq!(files_once_undone(&harness, lower), without_lower);
    }
}

#[test]
fn a_unit_that_landed_only_the_candidate_it_took_in_is_refused_and_names_whose_work_it_is() {
    for (moved, started_from_it) in [(false, true), (true, true), (true, false)] {
        let harness = world();
        let older = (!started_from_it).then(|| add(&harness, "take it in"));
        if let Some(older) = older {
            Tracker::new(&mut harness.store())
                .park(older, "later", harness.clock.now())
                .unwrap();
        }
        let (maker, candidate) = handed_off(&harness, "lower.txt");
        harness.clock.advance(EVERY);
        let mut others = Vec::new();
        if moved {
            support::push_elsewhere(&harness.origin, "before.txt", "landed before");
            others.push("before.txt");
        }
        let plan = if let Some(older) = older {
            Tracker::new(&mut harness.store())
                .unpark(older, "now", harness.clock.now())
                .unwrap();
            SessionPlan {
                git_first: vec![["cherry-pick", &candidate].map(String::from).to_vec()],
                ..says_done()
            }
        } else {
            add_from(&harness, "land it as it is", &candidate);
            says_done()
        };
        let lander = runs(&harness, one_session, &[plan]);
        let refused = undo(&harness, lander).unwrap_err();
        assert!(
            matches!(&refused, NotUndone::OnlyWorkOfOthers { others, .. } if others.contains(&maker)),
            "{refused}"
        );
        let named = format!("tracker undo {maker} --note WHY");
        assert!(refused.to_string().contains(&named), "{refused}");
        assert_eq!(ref_of(&harness, &lane::undo_ref(lander)), None);
        let landed = lander_takes_one(&harness);
        assert_eq!(landed.outcome_name(), "landed", "{landed:?}");
        assert_eq!(files_once_undone(&harness, maker), others);
    }
}

fn picks_then_writes(commit: &str, file: &str) -> SessionPlan {
    SessionPlan {
        git_first: vec![["cherry-pick", commit].map(String::from).to_vec()],
        ..SessionPlan::writes(file, file)
    }
}

#[test]
fn a_candidate_taken_in_between_a_units_own_commits_is_told_apart_from_them() {
    for moved in [false, true] {
        let harness = world();
        let (taken, candidate) = handed_off(&harness, "taken.txt");
        let mut others = Vec::new();
        if moved {
            support::push_elsewhere(&harness.origin, "before.txt", "landed before");
            others.push("before.txt");
        }
        add(&harness, "take it in halfway");
        let taker = runs(
            &harness,
            two_sessions,
            &[
                SessionPlan::writes("one.txt", "1"),
                picks_then_writes(&candidate, "two.txt"),
            ],
        );
        let undone = undo(&harness, taker).unwrap();
        assert_eq!(undone.commits.len(), 2, "{undone:?}");
        let without_taker = [others.clone(), vec!["taken.txt"]].concat();
        assert_eq!(files_once_undone(&harness, taker), without_taker);
        Tracker::new(&mut harness.store())
            .drop_unit(taken, "it landed with the other", harness.clock.now())
            .unwrap();
        let undone = undo(&harness, taken).unwrap();
        assert_eq!(undone.commits.len(), 1, "{undone:?}");
        let without_taken = [others, vec!["one.txt", "two.txt"]].concat();
        assert_eq!(files_once_undone(&harness, taken), without_taken);
    }
}

#[test]
fn a_candidate_of_several_commits_taken_in_apart_is_told_apart_from_the_work_around_it() {
    let harness = world();
    add(&harness, "write two files");
    let (taken, candidate) = handed_off_by(
        &harness,
        hands_off_after_two_sessions,
        &["first.txt", "second.txt"].map(|file| SessionPlan::writes(file, file)),
    );
    add(&harness, "take it in piece by piece");
    let taker = runs(
        &harness,
        two_sessions,
        &[
            picks_then_writes(&format!("{candidate}~1"), "one.txt"),
            picks_then_writes(&candidate, "two.txt"),
        ],
    );
    assert_eq!(
        files_once_undone(&harness, taker),
        ["first.txt", "second.txt"]
    );
    Tracker::new(&mut harness.store())
        .drop_unit(taken, "it landed with the other", harness.clock.now())
        .unwrap();
    assert_eq!(files_once_undone(&harness, taken), ["one.txt", "two.txt"]);
}

#[test]
fn a_candidate_that_changes_the_lines_of_the_commit_below_it_gets_no_revert() {
    let harness = world();
    let (taken, candidate) = handed_off(&harness, "shared.txt");
    add(&harness, "write over it");
    let taker = runs(
        &harness,
        two_sessions,
        &[
            SessionPlan::writes("shared.txt", "its own"),
            SessionPlan {
                git_first: vec![
                    ["cherry-pick", "-X", "theirs", &candidate]
                        .map(String::from)
                        .to_vec(),
                ],
                ..SessionPlan::writes("two.txt", "2")
            },
        ],
    );
    let undone = undo(&harness, taker).unwrap();
    assert_eq!(undone.mixed_with, [taken]);
    assert_eq!(
        undone.revert,
        Revert::Conflicts {
            files: vec![String::from("shared.txt")]
        }
    );
}

#[test]
fn a_dropped_unit_whose_work_another_unit_landed_can_be_undone() {
    let harness = world();
    let (lower, candidate) = handed_off(&harness, "lower.txt");
    add_from(&harness, "build on it", &candidate);
    let plan = SessionPlan::writes("upper.txt", "upper");
    runs(&harness, one_session, &[plan]);
    Tracker::new(&mut harness.store())
        .drop_unit(lower, "it landed with the other", harness.clock.now())
        .unwrap();
    assert_eq!(files_once_undone(&harness, lower), ["upper.txt"]);
}

#[test]
fn a_unit_that_melted_another_ones_candidate_into_its_own_commit_gets_no_revert() {
    let harness = world();
    let (lower, candidate) = handed_off(&harness, "lower.txt");
    add_from(&harness, "melt it in", &candidate);
    let melted = SessionPlan {
        git_first: vec![
            ["reset", "-q", "--soft", "HEAD~1"]
                .map(String::from)
                .to_vec(),
        ],
        ..SessionPlan::writes("upper.txt", "upper")
    };
    let upper = runs(&harness, one_session, &[melted]);
    let undone = undo(&harness, upper).unwrap();
    assert_eq!(undone.mixed_with, [lower]);
    assert_eq!(
        undone.revert,
        Revert::Conflicts {
            files: vec![String::from("lower.txt"), String::from("upper.txt")]
        }
    );
    assert_eq!(ref_of(&harness, &lane::undo_ref(upper)), None);
}

#[test]
fn work_landed_again_after_it_was_undone_belongs_to_the_unit_that_landed_it_again() {
    let harness = world();
    let first = landed(&harness, "one.txt");
    let work = remote_head(&harness);
    let Revert::Made { commit, .. } = undo(&harness, first).unwrap().revert else {
        panic!("nothing landed since");
    };
    add_undo(&harness, first, Some(&commit));
    runs(&harness, one_session, &[says_done()]);
    add(&harness, "bring it back");
    let again = SessionPlan {
        git_first: vec![["cherry-pick", &work].map(String::from).to_vec()],
        ..SessionPlan::writes("two.txt", "two")
    };
    let again = runs(&harness, one_session, &[again]);
    assert_eq!(files_at(&harness.origin, "main"), ["one.txt", "two.txt"]);
    assert_eq!(files_once_undone(&harness, again), Vec::<String>::new());
}

#[test]
fn a_unit_that_landed_as_several_commits_is_undone_whole() {
    let harness = world();
    add(&harness, "write two files");
    let id = runs(
        &harness,
        two_sessions,
        &[
            SessionPlan::writes("one.txt", "1"),
            SessionPlan::writes("two.txt", "2"),
        ],
    );
    landed(&harness, "later.txt");
    assert_eq!(undo(&harness, id).unwrap().commits.len(), 2);
    assert_eq!(files_once_undone(&harness, id), ["later.txt"]);
}

fn lands_twice(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    sessions_then(cx, unit, 1, None)?;
    sessions_then(cx, unit, 1, None)
}

#[test]
fn a_unit_that_landed_twice_has_both_landings_taken_out() {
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
    let undone = undo(&harness, id).unwrap();
    assert_eq!(undone.landed.len(), 2, "{undone:?}");
    assert_eq!(files_once_undone(&harness, id), Vec::<String>::new());
}

#[test]
fn a_pull_request_is_undone_whole_however_github_merged_it() {
    for method in ["--squash", "--rebase", "--merge"] {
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
        assert_eq!(
            files_once_undone(&harness, id),
            ["after.txt", "before.txt"],
            "{method}"
        );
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
        self.git(&["push", "-q", "origin", "main"]);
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

    fn left(&self, id: UnitId) -> Vec<String> {
        files_once_undone(&self.harness, id)
    }
}

#[test]
fn units_that_landed_in_one_merge_of_a_shared_branch_are_each_undone_alone() {
    let github = Github::new();
    let one = github.branch_with("one", "one.txt");
    let two = github.branch_with("two", "two.txt");
    github.on("train", "one");
    github.merge_into("train", &[&two]);
    let merge = github.merge_into("main", &["train"]);
    github.commit("later.txt", "later");
    github.push();
    let first = github.merged(1, &one, &merge);
    let second = github.merged(2, &two, &merge);
    assert_eq!(github.left(first), ["later.txt", "two.txt"]);
    assert_eq!(github.left(second), ["later.txt", "one.txt"]);
}

#[test]
fn units_that_landed_in_one_merge_of_many_branches_are_each_undone_alone() {
    let github = Github::new();
    let one = github.branch_with("one", "one.txt");
    let two = github.branch_with("two", "two.txt");
    let three = github.branch_with("three", "three.txt");
    let merge = github.merge_into("main", &[&one, &two, &three]);
    github.push();
    let ids = [(1, &one), (2, &two), (3, &three)]
        .map(|(number, head)| github.merged(number, head, &merge));
    assert_eq!(github.left(ids[0]), ["three.txt", "two.txt"]);
    assert_eq!(github.left(ids[1]), ["one.txt", "three.txt"]);
    assert_eq!(github.left(ids[2]), ["one.txt", "two.txt"]);
}

#[test]
fn a_unit_built_on_another_ones_branch_and_merged_with_it_is_undone_alone() {
    let github = Github::new();
    let lower = github.branch_with("lower", "lower.txt");
    github.on("upper", "lower");
    let upper = github.commit("upper.txt", "upper");
    let merge = github.merge_into("main", &["upper"]);
    github.push();
    let below = github.merged(1, &lower, &merge);
    let above = github.merged(2, &upper, &merge);
    assert_eq!(github.left(above), ["lower.txt"]);
    assert_eq!(github.left(below), ["upper.txt"]);
}

#[test]
fn a_branch_that_merged_main_in_is_undone_without_what_main_brought() {
    let github = Github::new();
    github.branch_with("one", "one.txt");
    github.git(&["checkout", "-q", "main"]);
    github.commit("main.txt", "main");
    let head = github.merge_into("one", &["main"]);
    let merge = github.merge_into("main", &["one"]);
    github.push();
    let id = github.merged(1, &head, &merge);
    assert_eq!(github.left(id), ["main.txt"]);
}

#[test]
fn a_branch_pushed_straight_onto_main_is_undone_from_where_the_unit_began() {
    let github = Github::new();
    let base = github.head();
    github.commit("one.txt", "1");
    let head = github.commit("two.txt", "2");
    github.commit("later.txt", "later");
    github.push();
    let id = github.done("pushed straight");
    github.step(id, "workspace", &json!({}), &json!({"base": base}));
    github.lands(id, 1, &head, &head);
    assert_eq!(github.left(id), ["later.txt"]);
}

#[test]
fn commits_pushed_after_the_last_look_stay_in_and_are_named() {
    let github = Github::new();
    let seen = github.branch_with("one", "one.txt");
    github.commit("unseen.txt", "pushed at the last moment");
    let merge = github.merge_into("main", &["one"]);
    github.push();
    let id = github.merged(1, &seen, &merge);
    let undone = undo(&github.harness, id).unwrap();
    assert_eq!(undone.left_beside.len(), 1, "{undone:?}");
    assert!(undone.left_beside[0].ends_with("write unseen.txt"));
    assert_eq!(github.left(id), ["unseen.txt"]);
}

#[test]
fn a_lost_head_is_asked_for_and_a_rewritten_landing_without_it_is_refused_with_the_fetch_to_run() {
    let github = Github::new();
    let gone = "1".repeat(40);
    github.on("one", "main");
    github.commit("one.txt", "1");
    let head = github.commit("two.txt", "2");
    github.git(&["checkout", "-q", "main"]);
    github.commit("main.txt", "main");
    github.git(&["cherry-pick", "one~2..one"]);
    let landed = github.head();
    github.push();
    let id = github.merged(7, &gone, &landed);
    let refused = undo(&github.harness, id).unwrap_err().to_string();
    assert!(
        refused.contains("git fetch origin refs/pull/7/head"),
        "{refused}"
    );
    github.git(&["push", "-q", "origin", &format!("{head}:refs/pull/7/head")]);
    assert_eq!(github.left(id), ["main.txt"]);
}

#[test]
fn only_later_units_that_touched_the_same_files_are_named() {
    let github = Github::new();
    let merge = |number: u64, file: &str, content: &str| {
        github.on("work", "main");
        let head = github.commit(file, content);
        let merge = github.merge_into("main", &["work"]);
        github.merged(number, &head, &merge)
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
    let Revert::Made { commit, .. } = told.revert else {
        panic!("the two changes are lines apart");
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
