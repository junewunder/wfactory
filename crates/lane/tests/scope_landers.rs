#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lane::{
    Check, Clock, Cx, Error, LanderOf, LanderSettled, Mode, Outcome, Programs, Said, Scope, Scopes,
    Stop, Verdict, VirtualClock,
};
use machines::unit::State;
use os::{Observed, Scripted};
use store::Store;
use support::{
    GREETING, Harness, SessionPlan, ask, captured, check, exited, outcome_of, push_elsewhere,
    remote_file, remote_head, run_check, starts_of,
};
use tracker::{BranchTurns, CandidateId, Tracker, TurnAsked, TurnId, Unit, UnitId};

const BRANCH: &str = "main";

fn scope_by_title(unit: &Unit) -> String {
    unit.title.clone()
}

fn factory_scopes() -> Scopes {
    Scopes::new(
        vec![
            Scope::shared(["src-*"])
                .unwrap()
                .check(run_check("build", "build")),
            Scope::new("zelda", ["zelda-*"])
                .unwrap()
                .check(run_check("zelda", "check-zelda")),
            Scope::new("link", ["link-*"])
                .unwrap()
                .check(run_check("link", "check-link")),
        ],
        scope_by_title,
    )
    .unwrap()
}

fn scopes_with_mario() -> Scopes {
    let mut scopes = factory_scopes().all().to_vec();
    scopes.push(
        Scope::new("mario", ["mario-*"])
            .unwrap()
            .check(run_check("mario", "check-mario")),
    );
    Scopes::new(scopes, scope_by_title).unwrap()
}

fn work_in_scope(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &ask(&unit.body))?;
    let candidate = match outcome_of(said) {
        Ok(outcome) => return Ok(outcome),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    let gate: Vec<Check> = cx.scope_gate()?.into_iter().take(1).collect();
    match cx.check(&workspace, &candidate, &gate)? {
        Verdict::Pass(checked) => Ok(Outcome::HandedOff(cx.hand_off(
            &workspace,
            checked,
            &[check("own", "own-check")],
        )?)),
        other => Ok(Outcome::HandedBack {
            why: format!("{other:?}"),
        }),
    }
}

fn passing_checks(harness: &Harness) {
    for command in [
        "build",
        "check-zelda",
        "check-link",
        "check-mario",
        "own-check",
    ] {
        harness.check_ends(command, vec![exited(0)]);
    }
}

fn hand_off_with(harness: &Harness, scopes: Scopes, scope: &str, file: &str) -> UnitId {
    let id = Tracker::new(&mut harness.store())
        .add(scope, "Write the file.", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan::writes(file, file));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(scopes);
    let settled = lane::work(
        &mut setup,
        &Programs::new().with("unit", work_in_scope),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    id
}

fn hand_off(harness: &Harness, scope: &str, file: &str) -> UnitId {
    hand_off_with(harness, factory_scopes(), scope, file)
}

fn land_as(harness: &Harness, of: &LanderOf, mode: Mode) -> Vec<LanderSettled> {
    land_on(harness, &*harness.clock, of, mode)
}

fn land_on(harness: &Harness, clock: &dyn Clock, of: &LanderOf, mode: Mode) -> Vec<LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.scopes = Some(factory_scopes());
    setup.settings.holder = of.holder();
    lane::land_queue(&mut setup, lane::serial, of, mode).unwrap()
}

fn zelda() -> LanderOf {
    LanderOf::UnitScope(String::from("zelda"))
}

fn link() -> LanderOf {
    LanderOf::UnitScope(String::from("link"))
}

struct Parts {
    db: PathBuf,
    os: Arc<Scripted>,
    clock: Arc<VirtualClock>,
    root: PathBuf,
    state_dir: PathBuf,
}

impl Parts {
    fn of(harness: &Harness) -> Parts {
        Parts {
            db: harness.db.clone(),
            os: harness.os.clone(),
            clock: harness.clock.clone(),
            root: harness.root.clone(),
            state_dir: harness.state_dir.clone(),
        }
    }

    fn store(&self) -> Store {
        Store::open(&self.db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap()
    }

    fn land(&self, of: &LanderOf) -> Vec<LanderSettled> {
        let mut store = self.store();
        let worker = lane::Script {
            command: Vec::new(),
        };
        let mut setup = lane::Setup {
            store: &mut store,
            os: &*self.os,
            clock: &*self.clock,
            worker: &worker,
            repo: lane::Repo::new(&self.root),
            state_dir: self.state_dir.clone(),
            settings: lane::Settings::new(of.holder(), Vec::new()),
            passed_env: Default::default(),
            prepare: None,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: Some(factory_scopes()),
        };
        lane::land_queue(&mut setup, lane::serial, of, Mode::Once).unwrap()
    }
}

fn unit(harness: &Harness, id: UnitId) -> Unit {
    Tracker::new(&mut harness.store()).show(id).unwrap().0
}

fn candidate_of(harness: &Harness, id: UnitId) -> tracker::Candidate {
    Tracker::new(&mut harness.store())
        .candidates(id)
        .unwrap()
        .pop()
        .unwrap()
}

fn turns(harness: &Harness) -> Vec<tracker::Turn> {
    BranchTurns::new(&mut harness.store())
        .on_branch(BRANCH)
        .unwrap()
}

fn ticket(harness: &Harness, lander: &str, alone: bool, id: UnitId) -> TurnId {
    let candidate: CandidateId = candidate_of(harness, id).id;
    let now = harness.clock.now();
    BranchTurns::new(&mut harness.store())
        .ask(
            &TurnAsked {
                branch: BRANCH,
                lander: Some(lander),
                alone,
                unit: id,
                candidate,
            },
            || now,
        )
        .unwrap()
}

fn landing_starts(harness: &Harness, commands: &[&str]) -> Vec<String> {
    let landing = harness.state_dir.join(lane::LANDING_DIR);
    harness
        .os
        .starts()
        .into_iter()
        .filter(|spec| spec.dir.starts_with(&landing))
        .map(|spec| spec.command.join(" "))
        .filter(|command| commands.contains(&command.as_str()))
        .collect()
}

const EVERY_CHECK: [&str; 5] = [
    "build",
    "check-zelda",
    "check-link",
    "check-mario",
    "own-check",
];

fn outcomes(settled: &[LanderSettled]) -> Vec<(UnitId, &'static str)> {
    settled
        .iter()
        .map(|one| (one.unit, one.outcome_name()))
        .collect()
}

#[test]
fn a_lander_is_chosen_by_its_scope_and_a_mismatch_names_the_fix() {
    let scopes = factory_scopes();
    assert_eq!(LanderOf::chosen(None, None).unwrap(), LanderOf::Branch);
    assert_eq!(
        LanderOf::chosen(Some(&scopes), Some("shared")).unwrap(),
        LanderOf::SharedScope
    );
    assert_eq!(
        LanderOf::chosen(Some(&scopes), Some("zelda")).unwrap(),
        zelda()
    );
    let needs = LanderOf::chosen(Some(&scopes), None).unwrap_err();
    assert!(
        matches!(&needs, Error::LanderNeedsScope { names } if names == "shared, zelda, link"),
        "{needs:?}"
    );
    assert!(
        needs
            .to_string()
            .contains("--scope and one of shared, zelda, link"),
        "{needs}"
    );
    let unknown = LanderOf::chosen(Some(&scopes), Some("mario")).unwrap_err();
    assert!(
        unknown
            .to_string()
            .contains("its scopes are shared, zelda, link"),
        "{unknown}"
    );
    let without = LanderOf::chosen(None, Some("zelda")).unwrap_err();
    assert!(
        without.to_string().contains("start it without --scope"),
        "{without}"
    );
    assert_eq!(
        [LanderOf::Branch, LanderOf::SharedScope, zelda()].map(|of| of.holder()),
        ["lander", "lander", "lander.zelda"]
    );
    assert_eq!(
        [LanderOf::Branch, LanderOf::SharedScope, zelda()].map(|of| of.goes_alone()),
        [true, true, false]
    );
}

#[test]
fn a_lander_whose_scope_does_not_fit_the_factory_refuses_to_start() {
    let harness = Harness::new();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(factory_scopes());
    let refused =
        lane::land_queue(&mut setup, lane::serial, &LanderOf::Branch, Mode::Once).unwrap_err();
    assert!(
        matches!(refused, Error::LanderNeedsScope { .. }),
        "{refused:?}"
    );
    setup.scopes = None;
    let refused = lane::land_queue(&mut setup, lane::serial, &zelda(), Mode::Once).unwrap_err();
    assert!(
        matches!(refused, Error::LanderScopeWithoutScopes { .. }),
        "{refused:?}"
    );
}

#[test]
fn two_unit_scopes_land_side_by_side_and_the_one_that_loses_the_push_lands_without_running_its_checks_again()
 {
    let harness = Harness::new();
    passing_checks(&harness);
    harness.check_ends("check-zelda", vec![Observed::Running { pid: 7 }, exited(0)]);
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    let link_unit = hand_off(&harness, "link", "link-b.txt");
    let parts = Parts::of(&harness);
    let armed = AtomicBool::new(true);
    let link_landed = Arc::new(Mutex::new(Vec::new()));
    {
        let link_landed = link_landed.clone();
        harness.clock.on_sleep(move |_| {
            if armed.swap(false, Ordering::SeqCst) {
                let settled = parts.land(&link());
                link_landed
                    .lock()
                    .unwrap()
                    .extend(settled.iter().map(|one| (one.unit, one.outcome_name())));
            }
        });
    }
    let (settled, capture) = captured(|| land_as(&harness, &zelda(), Mode::Once));
    harness.clock.clear_on_sleep();
    assert_eq!(outcomes(&settled), [(zelda_unit, "landed")]);
    assert_eq!(*link_landed.lock().unwrap(), [(link_unit, "landed")]);
    assert_eq!(unit(&harness, zelda_unit).state, State::Done);
    assert_eq!(unit(&harness, link_unit).state, State::Done);
    assert_eq!(remote_file(&harness, "zelda-a.txt"), "zelda-a.txt");
    assert_eq!(remote_file(&harness, "link-b.txt"), "link-b.txt");
    assert_eq!(
        landing_starts(&harness, &EVERY_CHECK),
        ["check-zelda", "check-link", "own-check", "own-check"],
        "each scope ran only its own checks, once"
    );
    let kept = capture.named("land.checks_kept");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["unit"], zelda_unit.to_string());
    assert_eq!(kept[0]["commit"], remote_head(&harness));
    let rounds: Vec<(String, String)> = capture
        .named("land.ended")
        .iter()
        .map(|fields| (fields["unit"].clone(), fields["rounds"].clone()))
        .collect();
    assert_eq!(
        rounds,
        [
            (link_unit.to_string(), String::from("1")),
            (zelda_unit.to_string(), String::from("2"))
        ],
        "link landed inside zelda's landing, and zelda lost one push race to it"
    );
    assert!(turns(&harness).is_empty());
}

#[test]
fn a_unit_scopes_lander_takes_only_its_scope_and_is_quiet_when_its_scope_has_nothing_to_land() {
    let harness = Harness::new();
    passing_checks(&harness);
    let link_unit = hand_off(&harness, "link", "link-b.txt");
    let shared_unit = hand_off(&harness, "shared", "src-a.txt");
    assert!(land_as(&harness, &zelda(), Mode::UntilEmpty).is_empty());
    assert_eq!(unit(&harness, link_unit).state, State::ReadyToLand);
    let mut store = harness.store();
    assert!(zelda().is_quiet(&mut store, harness.clock.now()).unwrap());
    assert!(!link().is_quiet(&mut store, harness.clock.now()).unwrap());
    assert!(
        !LanderOf::SharedScope
            .is_quiet(&mut store, harness.clock.now())
            .unwrap()
    );
    drop(store);
    assert_eq!(
        outcomes(&land_as(&harness, &link(), Mode::UntilEmpty)),
        [(link_unit, "landed")]
    );
    assert_eq!(unit(&harness, shared_unit).state, State::ReadyToLand);
}

#[test]
fn the_shared_lander_runs_every_scopes_checks_then_the_candidates_own() {
    let harness = Harness::new();
    passing_checks(&harness);
    let id = hand_off(&harness, "shared", "src-a.txt");
    let settled = land_as(&harness, &LanderOf::SharedScope, Mode::Once);
    assert_eq!(outcomes(&settled), [(id, "landed")]);
    assert_eq!(
        landing_starts(&harness, &EVERY_CHECK),
        ["build", "check-zelda", "check-link", "own-check"]
    );
    assert!(turns(&harness).is_empty());
}

#[test]
fn a_candidate_whose_scope_the_factory_no_longer_names_lands_through_the_shared_lander_with_every_check()
 {
    let harness = Harness::new();
    passing_checks(&harness);
    let id = hand_off_with(&harness, scopes_with_mario(), "mario", "mario-a.txt");
    assert_eq!(candidate_of(&harness, id).scope.as_deref(), Some("mario"));
    assert!(land_as(&harness, &zelda(), Mode::Once).is_empty());
    let (settled, capture) = captured(|| land_as(&harness, &LanderOf::SharedScope, Mode::Once));
    assert_eq!(outcomes(&settled), [(id, "landed")]);
    assert_eq!(
        landing_starts(&harness, &EVERY_CHECK),
        ["build", "check-zelda", "check-link", "own-check"]
    );
    let moved: Vec<String> = capture
        .named("landing.moved")
        .iter()
        .map(|fields| fields["event"].clone())
        .collect();
    assert_eq!(moved[0], "shared_scope");
}

struct Waited {
    sleeps: u32,
    remote_while_waiting: Option<String>,
}

fn wait_then(
    harness: &Harness,
    then: impl Fn(&Parts) + Send + Sync + 'static,
) -> Arc<Mutex<Waited>> {
    let parts = Parts::of(harness);
    let origin = harness.origin.clone();
    let waited = Arc::new(Mutex::new(Waited {
        sleeps: 0,
        remote_while_waiting: None,
    }));
    let seen = waited.clone();
    harness.clock.on_sleep(move |_| {
        let mut seen = seen.lock().unwrap();
        seen.sleeps += 1;
        if seen.sleeps == 1 {
            seen.remote_while_waiting = Some(support::git(&origin, &["rev-parse", "main"]));
            then(&parts);
        }
    });
    waited
}

#[test]
fn a_shared_landing_waits_while_a_unit_scopes_ticket_is_ahead() {
    let harness = Harness::new();
    passing_checks(&harness);
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    let shared_unit = hand_off(&harness, "shared", "src-a.txt");
    let before = remote_head(&harness);
    let _zelda_lives = lane::hold_lander(&harness.state_dir, BRANCH, Some("zelda")).unwrap();
    let ahead = ticket(&harness, "zelda", false, zelda_unit);
    let waited = wait_then(&harness, move |parts| {
        assert!(
            BranchTurns::new(&mut parts.store())
                .give_back(ahead)
                .unwrap()
        );
    });
    let settled = land_as(&harness, &LanderOf::SharedScope, Mode::Once);
    harness.clock.clear_on_sleep();
    assert_eq!(outcomes(&settled), [(shared_unit, "landed")]);
    let waited = waited.lock().unwrap();
    assert!(waited.sleeps >= 1);
    assert_eq!(
        waited.remote_while_waiting.as_deref(),
        Some(before.as_str())
    );
    assert_eq!(unit(&harness, zelda_unit).state, State::ReadyToLand);
    assert!(turns(&harness).is_empty());
}

#[test]
fn a_unit_landing_waits_while_a_shared_ticket_is_ahead() {
    let harness = Harness::new();
    passing_checks(&harness);
    let shared_unit = hand_off(&harness, "shared", "src-a.txt");
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    let before = remote_head(&harness);
    let _shared_lives = lane::hold_lander(&harness.state_dir, BRANCH, Some("shared")).unwrap();
    let ahead = ticket(&harness, "shared", true, shared_unit);
    let waited = wait_then(&harness, move |parts| {
        assert!(
            BranchTurns::new(&mut parts.store())
                .give_back(ahead)
                .unwrap()
        );
    });
    let (settled, capture) = captured(|| land_as(&harness, &zelda(), Mode::Once));
    harness.clock.clear_on_sleep();
    assert_eq!(outcomes(&settled), [(zelda_unit, "landed")]);
    let waited = waited.lock().unwrap();
    assert!(waited.sleeps >= 1);
    assert_eq!(
        waited.remote_while_waiting.as_deref(),
        Some(before.as_str())
    );
    let walked: Vec<(String, String)> = capture
        .named("landing.moved")
        .iter()
        .map(|fields| (fields["from"].clone(), fields["to"].clone()))
        .collect();
    assert_eq!(
        walked[..2],
        [
            (
                String::from("taken"),
                String::from("waiting_beside_other_scopes")
            ),
            (
                String::from("waiting_beside_other_scopes"),
                String::from("rebasing")
            ),
        ]
    );
    assert!(turns(&harness).is_empty());
}

#[test]
fn a_recall_while_a_landing_waits_for_the_branch_stops_it_with_its_candidate_kept() {
    let harness = Harness::new();
    passing_checks(&harness);
    let shared_unit = hand_off(&harness, "shared", "src-a.txt");
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    let before = remote_head(&harness);
    let _shared_lives = lane::hold_lander(&harness.state_dir, BRANCH, Some("shared")).unwrap();
    let ahead = ticket(&harness, "shared", true, shared_unit);
    let now = harness.clock.now();
    wait_then(&harness, move |parts| {
        Tracker::new(&mut parts.store())
            .recall(zelda_unit, "the owner changed their mind", now)
            .unwrap();
    });
    let settled = land_as(&harness, &zelda(), Mode::Once);
    harness.clock.clear_on_sleep();
    assert!(
        matches!(settled[0].ended, Err(Stop::Recalled)),
        "{settled:?}"
    );
    assert_eq!(settled[0].outcome_name(), "stopped");
    let parked = unit(&harness, zelda_unit);
    assert_eq!((parked.state, parked.candidate), (State::Parked, None));
    let kept = candidate_of(&harness, zelda_unit);
    assert_eq!((&kept.refusal, &kept.landed), (&None, &None));
    assert_eq!(
        support::ref_of(&harness, &lane::candidate_ref(zelda_unit, 1)),
        Some(kept.commit)
    );
    assert_eq!(remote_head(&harness), before);
    let left: Vec<TurnId> = turns(&harness).iter().map(|turn| turn.id).collect();
    assert_eq!(left, [ahead], "the stopped landing gave its turn back");
}

#[test]
fn a_dead_landers_ticket_ahead_is_removed_and_the_waiting_landing_goes() {
    let harness = Harness::new();
    passing_checks(&harness);
    let shared_unit = hand_off(&harness, "shared", "src-a.txt");
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    ticket(&harness, "shared", true, shared_unit);
    let (settled, capture) = captured(|| land_as(&harness, &zelda(), Mode::Once));
    assert_eq!(outcomes(&settled), [(zelda_unit, "landed")]);
    let removed = capture.named("branch.turn_of_dead_lander_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["lander"], "shared");
    assert!(turns(&harness).is_empty());
}

#[test]
fn a_unit_landing_that_loses_its_push_to_shared_code_pushed_by_hand_runs_its_checks_again() {
    let harness = Harness::new();
    passing_checks(&harness);
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    let origin = harness.origin.clone();
    let pushed = AtomicBool::new(false);
    harness.check_does("check-zelda", move |_| {
        if !pushed.swap(true, Ordering::SeqCst) {
            push_elsewhere(&origin, "src-by-hand.txt", "by hand");
        }
        vec![exited(0)]
    });
    let (settled, capture) = captured(|| land_as(&harness, &zelda(), Mode::Once));
    assert_eq!(outcomes(&settled), [(zelda_unit, "landed")]);
    assert_eq!(remote_file(&harness, "src-by-hand.txt"), "by hand");
    assert_eq!(
        landing_starts(&harness, &EVERY_CHECK),
        ["check-zelda", "own-check", "check-zelda", "own-check"]
    );
    assert!(capture.named("land.checks_kept").is_empty());
}

#[test]
fn a_lander_killed_mid_landing_asks_for_a_turn_again_when_it_starts_and_finishes() {
    support::quiet_crashes();
    let harness = Harness::new();
    passing_checks(&harness);
    harness.check_ends("check-zelda", vec![Observed::Running { pid: 7 }, exited(0)]);
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        land_as(&harness, &zelda(), Mode::Once)
    }));
    assert!(crashed.is_err(), "the lander was meant to be killed");
    harness.clock.clear_on_sleep();
    assert_eq!(unit(&harness, zelda_unit).state, State::Landing);
    let left = turns(&harness);
    assert_eq!(left.len(), 1, "{left:?}");
    let (settled, capture) = captured(|| land_as(&harness, &zelda(), Mode::Once));
    assert_eq!(outcomes(&settled), [(zelda_unit, "landed")]);
    let asked = capture.named("branch.turn_asked");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0]["replaced"], left[0].id.to_string());
    assert_eq!(starts_of(&harness, "check-zelda").len(), 1);
    assert!(turns(&harness).is_empty());
}

fn handed_off_greeting(harness: &Harness) -> UnitId {
    let id = Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("unit", support::fix_and_hand_off),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    id
}

fn land_only(harness: &Harness, lander: lane::Lander) -> (Vec<LanderSettled>, support::Capture) {
    captured(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.holder = String::from(lane::LANDER_HOLDER);
        lane::land_queue(&mut setup, lander, &LanderOf::Branch, Mode::Once).unwrap()
    })
}

fn assert_turn_given_back(harness: &Harness, capture: &support::Capture) {
    assert_eq!(capture.named("branch.turn_asked").len(), 1);
    assert_eq!(capture.named("branch.turn_given_back").len(), 1);
    assert!(turns(harness).is_empty());
}

#[test]
fn the_only_lander_gives_its_turn_back_after_a_landing_that_landed() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    handed_off_greeting(&harness);
    let (settled, capture) = land_only(&harness, lane::serial);
    assert_eq!(settled[0].outcome_name(), "landed", "{settled:?}");
    assert_turn_given_back(&harness, &capture);
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
}

#[test]
fn the_turn_is_given_back_after_a_landing_that_was_refused() {
    let harness = Harness::new();
    handed_off_greeting(&harness);
    push_elsewhere(&harness.origin, GREETING, "hi there");
    let (settled, capture) = land_only(&harness, lane::serial);
    assert_eq!(settled[0].outcome_name(), "refused", "{settled:?}");
    assert_turn_given_back(&harness, &capture);
}

#[test]
fn the_turn_is_given_back_after_a_landing_that_was_put_back() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(127)]);
    handed_off_greeting(&harness);
    let (settled, capture) = land_only(&harness, lane::serial);
    assert_eq!(settled[0].outcome_name(), "put_back", "{settled:?}");
    assert_turn_given_back(&harness, &capture);
}

#[test]
fn the_turn_is_given_back_after_a_landing_that_was_stopped() {
    let harness = Harness::new();
    let id = handed_off_greeting(&harness);
    let db = harness.db.clone();
    let now = harness.clock.now();
    harness.check_does("suite", move |_| {
        let mut store = Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        Tracker::new(&mut store).recall(id, "", now).unwrap();
        vec![exited(0)]
    });
    let (settled, capture) = land_only(&harness, lane::serial);
    assert_eq!(settled[0].outcome_name(), "stopped", "{settled:?}");
    assert_turn_given_back(&harness, &capture);
}

fn leaves_a_stray_file_then_lands(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
) -> Vec<lane::Landing> {
    entries
        .iter()
        .map(|entry| {
            desk.land(entry, |cx| {
                let workspace = cx.workspace_to_land()?;
                std::fs::write(workspace.path.join("stray.txt"), "stray").unwrap();
                cx.land(&workspace, entry.checked.clone(), &entry.checks)
            })
        })
        .collect()
}

#[test]
fn the_turn_is_given_back_after_a_landing_that_broke() {
    let harness = Harness::new();
    handed_off_greeting(&harness);
    let (settled, capture) = land_only(&harness, leaves_a_stray_file_then_lands);
    assert!(
        matches!(
            settled[0].ended,
            Err(Stop::Broken(Error::NotLandable { .. }))
        ),
        "{settled:?}"
    );
    assert_eq!(settled[0].outcome_name(), "put_back");
    let walked: Vec<String> = capture
        .named("landing.moved")
        .iter()
        .map(|fields| fields["to"].clone())
        .collect();
    assert_eq!(walked.last().map(String::as_str), Some("put_back"));
    assert_turn_given_back(&harness, &capture);
}

#[test]
fn a_program_landing_under_its_claim_walks_the_machine_alone_and_asks_for_no_turn() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            support::fix_and_land,
            &claim,
        )
    });
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let walked: Vec<String> = capture
        .named("landing.moved")
        .iter()
        .map(|fields| fields["to"].clone())
        .collect();
    assert_eq!(
        walked,
        ["waiting_alone", "rebasing", "checking", "pushing", "landed"]
    );
    assert!(capture.named("branch.turn_asked").is_empty());
}
