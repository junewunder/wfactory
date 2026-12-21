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
    land_under(harness, clock, factory_scopes(), of, mode)
}

fn land_under(
    harness: &Harness,
    clock: &dyn Clock,
    scopes: Scopes,
    of: &LanderOf,
    mode: Mode,
) -> Vec<LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.scopes = Some(scopes);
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
            named_workers: Default::default(),
            repo: lane::Repo::new(&self.root),
            state_dir: self.state_dir.clone(),
            settings: lane::Settings::new(of.holder(), Vec::new(), support::first_build()),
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
    harness.check_ends(
        "check-zelda",
        vec![
            Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ],
    );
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
    harness.check_ends(
        "check-zelda",
        vec![
            Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ],
    );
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
    let removed = capture.named("branch.turn_of_earlier_life_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["turn"], left[0].id.to_string());
    let asked = capture.named("branch.turn_asked");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(!asked[0].contains_key("replaced"), "{asked:?}");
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

#[test]
fn a_ticket_left_by_an_earlier_life_of_a_lander_is_removed_when_it_starts_with_nothing_to_land_and_the_landing_behind_it_goes()
 {
    let harness = Harness::new();
    passing_checks(&harness);
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    let _shared_lives = lane::hold_lander(&harness.state_dir, BRANCH, Some("shared")).unwrap();
    let left = ticket(&harness, "shared", true, zelda_unit);
    let parts = Parts::of(&harness);
    let shared_landed = Arc::new(Mutex::new(None));
    {
        let shared_landed = shared_landed.clone();
        let sleeps = std::sync::atomic::AtomicU32::new(0);
        harness
            .clock
            .on_sleep(move |_| match sleeps.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    let settled = parts.land(&LanderOf::SharedScope);
                    *shared_landed.lock().unwrap() = Some(settled.len());
                }
                100.. => panic!(
                    "zelda still waits behind the shared lander's ticket from its earlier life"
                ),
                _ => {}
            });
    }
    let (settled, capture) = captured(|| land_as(&harness, &zelda(), Mode::Once));
    harness.clock.clear_on_sleep();
    assert_eq!(outcomes(&settled), [(zelda_unit, "landed")]);
    assert_eq!(
        *shared_landed.lock().unwrap(),
        Some(0),
        "the shared lander started while zelda waited, with nothing to land"
    );
    let removed = capture.named("branch.turn_of_earlier_life_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["turn"], left.to_string());
    assert_eq!(removed[0]["lander"], "shared");
    assert!(
        capture
            .named("branch.turn_of_dead_lander_removed")
            .is_empty()
    );
    assert!(turns(&harness).is_empty());
}

type RemoteAndTurns = (String, Vec<TurnId>);

#[test]
fn a_shared_landing_waits_for_both_unit_scopes_tickets_ahead_of_it() {
    let harness = Harness::new();
    passing_checks(&harness);
    let zelda_unit = hand_off(&harness, "zelda", "zelda-a.txt");
    let link_unit = hand_off(&harness, "link", "link-b.txt");
    let shared_unit = hand_off(&harness, "shared", "src-a.txt");
    let before = remote_head(&harness);
    let _zelda_lives = lane::hold_lander(&harness.state_dir, BRANCH, Some("zelda")).unwrap();
    let _link_lives = lane::hold_lander(&harness.state_dir, BRANCH, Some("link")).unwrap();
    let zelda_ticket = ticket(&harness, "zelda", false, zelda_unit);
    let link_ticket = ticket(&harness, "link", false, link_unit);
    let parts = Parts::of(&harness);
    let origin = harness.origin.clone();
    let seen: Arc<Mutex<Vec<RemoteAndTurns>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let seen = seen.clone();
        harness.clock.on_sleep(move |_| {
            let mut seen = seen.lock().unwrap();
            let ahead = match seen.len() {
                0 => zelda_ticket,
                1 => link_ticket,
                _ => return,
            };
            let mut store = parts.store();
            let left: Vec<TurnId> = BranchTurns::new(&mut store)
                .on_branch(BRANCH)
                .unwrap()
                .iter()
                .map(|turn| turn.id)
                .collect();
            seen.push((support::git(&origin, &["rev-parse", "main"]), left));
            assert!(BranchTurns::new(&mut store).give_back(ahead).unwrap());
        });
    }
    let settled = land_as(&harness, &LanderOf::SharedScope, Mode::Once);
    harness.clock.clear_on_sleep();
    assert_eq!(outcomes(&settled), [(shared_unit, "landed")]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].0, before);
    assert_eq!(
        seen[1].0, before,
        "it still waited with only link's ticket ahead"
    );
    assert_eq!(&seen[0].1[..2], [zelda_ticket, link_ticket]);
    assert_eq!(&seen[1].1[..1], [link_ticket]);
    assert!(turns(&harness).is_empty());
}

fn scopes_without_checks() -> Scopes {
    Scopes::new(
        vec![
            Scope::shared(["src-*"]).unwrap(),
            Scope::new("zelda", ["zelda-*"]).unwrap(),
            Scope::new("link", ["link-*"]).unwrap(),
        ],
        scope_by_title,
    )
    .unwrap()
}

fn work_in_scope_with_no_landing_checks(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &ask(&unit.body))?;
    let candidate = match outcome_of(said) {
        Ok(outcome) => return Ok(outcome),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    let gate = cx.scope_gate()?;
    match cx.check(&workspace, &candidate, &gate)? {
        Verdict::Pass(checked) => Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &[])?)),
        other => Ok(Outcome::HandedBack {
            why: format!("{other:?}"),
        }),
    }
}

fn hand_off_with_no_checks(harness: &Harness, scope: &str, file: &str) -> UnitId {
    let id = Tracker::new(&mut harness.store())
        .add(scope, "Write the file.", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan::writes(file, file));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(scopes_without_checks());
    let settled = lane::work(
        &mut setup,
        &Programs::new().with("unit", work_in_scope_with_no_landing_checks),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    id
}

fn land_without_checks(harness: &Harness, of: &LanderOf) -> Vec<LanderSettled> {
    land_under(
        harness,
        &*harness.clock,
        scopes_without_checks(),
        of,
        Mode::Once,
    )
}

fn push_once_the_landing_has_rebased(harness: &Harness, file: &str) {
    let racer = harness.dir.path().join("racer");
    support::git(
        harness.dir.path(),
        &["clone", "-q", harness.origin.to_str().unwrap(), "racer"],
    );
    std::fs::write(racer.join(file), file).unwrap();
    support::git(&racer, &["add", "-A"]);
    support::git(&racer, &["commit", "-q", "-m", &format!("racer: {file}")]);
    let marker = harness.dir.path().join("racer-pushed");
    let hook = harness
        .root
        .join(".git")
        .join("hooks")
        .join("reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    os::write_program(
        &hook,
        format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\n[ -e '{marker}' ] && exit 0\ntip=$(git rev-parse refs/remotes/origin/main)\ngrep -q \" $tip HEAD$\" || exit 0\n: > '{marker}'\nenv -u GIT_DIR -u GIT_WORK_TREE -u GIT_INDEX_FILE -u GIT_COMMON_DIR git -C '{racer}' push -q origin HEAD:main >&2\n",
            marker = marker.display(),
            racer = racer.display(),
        ),
    )
    .unwrap();
}

fn walked_events(capture: &support::Capture) -> Vec<String> {
    capture
        .named("landing.moved")
        .iter()
        .map(|fields| fields["event"].clone())
        .collect()
}

#[test]
fn a_unit_scope_with_no_landing_checks_lands_after_rebasing_around_another_unit_scopes_landing_and_a_lost_push()
 {
    let harness = Harness::new();
    let zelda_unit = hand_off_with_no_checks(&harness, "zelda", "zelda-a.txt");
    let link_unit = hand_off_with_no_checks(&harness, "link", "link-b.txt");
    assert_eq!(
        outcomes(&land_without_checks(&harness, &link())),
        [(link_unit, "landed")]
    );
    push_once_the_landing_has_rebased(&harness, "link-c.txt");
    let (settled, capture) = captured(|| land_without_checks(&harness, &zelda()));
    assert_eq!(outcomes(&settled), [(zelda_unit, "landed")], "{settled:?}");
    for file in ["zelda-a.txt", "link-b.txt", "link-c.txt"] {
        assert_eq!(remote_file(&harness, file), file);
    }
    assert_eq!(
        walked_events(&capture),
        [
            "unit_scope",
            "branch_held",
            "rebased_around_what_its_checks_read",
            "moved",
            "rebased_around_what_its_checks_read",
            "pushed"
        ]
    );
    assert_eq!(capture.named("land.checks_kept").len(), 2);
}

#[test]
fn a_unit_scope_with_no_landing_checks_that_loses_its_push_to_shared_code_pushed_by_hand_is_put_back()
 {
    let harness = Harness::new();
    let zelda_unit = hand_off_with_no_checks(&harness, "zelda", "zelda-a.txt");
    push_elsewhere(&harness.origin, "link-by-hand.txt", "by hand");
    push_once_the_landing_has_rebased(&harness, "src-by-hand.txt");
    let (settled, capture) = captured(|| land_without_checks(&harness, &zelda()));
    assert_eq!(
        outcomes(&settled),
        [(zelda_unit, "put_back")],
        "{settled:?}"
    );
    assert_eq!(
        settled[0].note(),
        lane::MOVED_WITHOUT_LANDING_CHECK,
        "{settled:?}"
    );
    assert_eq!(remote_file(&harness, "src-by-hand.txt"), "src-by-hand.txt");
    assert_eq!(
        walked_events(&capture),
        [
            "unit_scope",
            "branch_held",
            "rebased_around_what_its_checks_read",
            "moved",
            "rebased_onto_what_its_checks_read",
            "no_verdict"
        ]
    );
}

fn scopes_before_zelda_was_narrowed() -> Scopes {
    Scopes::new(
        vec![
            Scope::shared(["src-*"]).unwrap(),
            Scope::new("zelda", ["zelda-*", "src-*", "link-*"]).unwrap(),
        ],
        scope_by_title,
    )
    .unwrap()
}

struct TwoDroppedTips {
    kept: String,
    session: Vec<Vec<String>>,
}

const NEWER_THAN_ANY_OTHER_COMMIT: &str = "--date=@4102444800 +0000";

fn two_dropped_tips(harness: &Harness) -> TwoDroppedTips {
    let kept = remote_head(harness);
    let origin = harness.origin.to_str().unwrap();
    support::git(harness.dir.path(), &["clone", "-q", origin, "author"]);
    let author = harness.dir.path().join("author");
    let git = |args: &[&str]| support::git(&author, args);
    let commit = |file: &str, date: &str| {
        std::fs::write(author.join(file), file).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", file, date]);
    };
    commit("src-dropped.txt", "--date=now");
    git(&["push", "-q", "origin", "HEAD:main"]);
    git(&["reset", "-q", "--hard", &kept]);
    commit("link-dropped.txt", NEWER_THAN_ANY_OTHER_COMMIT);
    git(&[
        "rebase",
        "-q",
        "--force-rebase",
        "--committer-date-is-author-date",
        &kept,
    ]);
    git(&["push", "-q", "origin", "HEAD:link-dropped"]);
    let newer = git(&["rev-parse", "HEAD"]);
    let main_at = |tip: &str| {
        ["--git-dir", origin, "update-ref", "refs/heads/main", tip]
            .map(String::from)
            .to_vec()
    };
    let session = vec![
        main_at(&newer),
        ["fetch", "-q", "origin"].map(String::from).to_vec(),
        ["merge", "-q", "--no-edit", "origin/main"]
            .map(String::from)
            .to_vec(),
        main_at(&kept),
    ];
    TwoDroppedTips { kept, session }
}

#[test]
fn a_unit_scope_with_no_landing_checks_is_put_back_when_one_of_two_dropped_tips_held_shared_code() {
    let harness = Harness::new();
    harness.check_ends("own-check", vec![exited(0)]);
    let tips = two_dropped_tips(&harness);
    let unit = Tracker::new(&mut harness.store())
        .add("zelda", "Write the file.", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan {
        git_first: tips.session,
        ..SessionPlan::writes("zelda-a.txt", "zelda-a.txt")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(scopes_before_zelda_was_narrowed());
    let programs = Programs::new().with("unit", hand_off_ungated);
    let worked = lane::work(&mut setup, &programs, Mode::Once).unwrap();
    assert_eq!(worked[0].outcome_name(), "handed_off", "{worked:?}");
    let (settled, capture) = captured(|| land_without_checks(&harness, &zelda()));
    assert_eq!(outcomes(&settled), [(unit, "put_back")], "{settled:?}");
    assert_eq!(settled[0].note(), lane::MOVED_WITHOUT_LANDING_CHECK);
    assert_eq!(remote_head(&harness), tips.kept);
    assert_eq!(capture.named("base.rewound").len(), 2);
}

fn as_if_written_at_version_24(harness: &Harness) {
    harness
        .sql()
        .execute_batch(
            "DROP TRIGGER branch_keeps_its_name_once_claimed;
             CREATE TRIGGER branch_keeps_its_name BEFORE UPDATE ON branch
             BEGIN
               SELECT RAISE(ABORT, 'a unit keeps the branch name it was added with');
             END;
             ALTER TABLE effect DROP COLUMN session_start;
             DROP TABLE draft_close;
             DROP TABLE session_check_tree;
             ALTER TABLE probe DROP COLUMN why;
             DROP TABLE job_memory;
             ALTER TABLE job DROP COLUMN seen;
             DROP TABLE cache_entry;
             ALTER TABLE run DROP COLUMN build_schema;
             ALTER TABLE run DROP COLUMN build_at;
             ALTER TABLE run DROP COLUMN build;
             DROP TABLE branch_turn;
             DROP TRIGGER scope_seat_is_never_given_back;
             DROP TABLE scope_seat;
             DROP TRIGGER candidate_keeps_its_scope;
             ALTER TABLE candidate DROP COLUMN scope;
             PRAGMA user_version = 24;",
        )
        .unwrap();
    let version: i64 = harness
        .sql()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 24);
}

fn landing_killed_at_version_24(harness: &Harness) -> UnitId {
    support::quiet_crashes();
    harness.check_ends("check-greeting", vec![exited(0)]);
    let id = handed_off_greeting(harness);
    harness.check_ends(
        "suite",
        vec![
            Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ],
    );
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        land_only(harness, lane::serial)
    }));
    assert!(crashed.is_err(), "the lander was meant to be killed");
    harness.clock.clear_on_sleep();
    assert_eq!(unit(harness, id).state, State::Landing);
    let steps: i64 = harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect JOIN candidate ON candidate.unit = effect.unit
             WHERE effect.unit = ?1 AND effect.seq >= candidate.steps_from",
            [id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(steps > 0, "the landing journaled its steps");
    as_if_written_at_version_24(harness);
    id
}

#[test]
fn a_landing_in_a_store_at_version_24_resumes_and_finishes_after_the_migration() {
    let harness = Harness::new();
    let id = landing_killed_at_version_24(&harness);
    let (settled, _) = land_only(&harness, lane::serial);
    assert_eq!(outcomes(&settled), [(id, "landed")], "{settled:?}");
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert_eq!(
        starts_of(&harness, "suite").len(),
        1,
        "the check was resumed"
    );
    assert_eq!(candidate_of(&harness, id).scope, None);
    assert!(turns(&harness).is_empty());
}

#[test]
fn a_landing_in_a_store_at_version_24_is_taken_by_the_shared_lander_once_the_factory_has_scopes() {
    let harness = Harness::new();
    passing_checks(&harness);
    let id = landing_killed_at_version_24(&harness);
    assert!(land_as(&harness, &zelda(), Mode::Once).is_empty());
    let resumed = land_as(&harness, &LanderOf::SharedScope, Mode::Once);
    assert_eq!(outcomes(&resumed), [(id, "put_back")], "{resumed:?}");
    assert!(
        matches!(resumed[0].ended, Err(Stop::Diverged { .. })),
        "the landing's journal holds the checks of a factory with no scopes, so the shared lander puts it back and lands it afresh under every scope's checks: {resumed:?}"
    );
    let fresh = land_as(&harness, &LanderOf::SharedScope, Mode::Once);
    assert_eq!(outcomes(&fresh), [(id, "landed")], "{fresh:?}");
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert!(turns(&harness).is_empty());
}

fn scope_build(scope: &str) -> lane::Build {
    lane::Build {
        name: format!("{scope}-out"),
        command: vec![format!("make-{scope}")],
        time_limit: jiff::SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: lane::Keyed::reads([format!("{scope}-*")]).unwrap(),
        keeps: lane::Keeps::new(["out/**"]).unwrap(),
    }
}

fn keyed_scope(scope: &str) -> Scope {
    Scope::new(scope, [format!("{scope}-*")])
        .unwrap()
        .check(lane::RunCheck {
            keyed: Some(
                lane::Keyed::reads([format!("{scope}-*")])
                    .unwrap()
                    .uses([scope_build(scope)])
                    .unwrap(),
            ),
            ..run_check(scope, &format!("check-{scope}"))
        })
}

fn keyed_scopes() -> Scopes {
    Scopes::new(
        vec![
            Scope::shared(["src-*"]).unwrap(),
            keyed_scope("zelda"),
            keyed_scope("link"),
        ],
        scope_by_title,
    )
    .unwrap()
}

fn hand_off_ungated(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &ask(&unit.body))?;
    let candidate = match outcome_of(said) {
        Ok(outcome) => return Ok(outcome),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    match cx.check(&workspace, &candidate, &[check("own", "own-check")])? {
        Verdict::Pass(checked) => Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &[])?)),
        other => Ok(Outcome::HandedBack {
            why: format!("{other:?}"),
        }),
    }
}

fn hand_off_keyed(harness: &Harness, scope: &str, file: &str) -> UnitId {
    let id = Tracker::new(&mut harness.store())
        .add(scope, "Write the file.", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan::writes(file, file));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(keyed_scopes());
    let settled = lane::work(
        &mut setup,
        &Programs::new().with("unit", hand_off_ungated),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    id
}

type Seen = Arc<Mutex<Vec<(String, PathBuf, Vec<PathBuf>, Option<String>)>>>;

fn keyed_jobs_seen(harness: &Harness, scope: &'static str, seen: &Seen) {
    let made = seen.clone();
    harness.check_does(&format!("make-{scope}"), move |spec| {
        std::fs::create_dir_all(spec.dir.join("out")).unwrap();
        std::fs::write(spec.dir.join("out/lib.a"), scope).unwrap();
        made.lock().unwrap().push((
            spec.command.join(" "),
            spec.dir.clone(),
            spec.sandbox.clone().unwrap().writable,
            None,
        ));
        vec![exited(0)]
    });
    let checked = seen.clone();
    let first = Arc::new(AtomicBool::new(true));
    harness.check_does(&format!("check-{scope}"), move |spec| {
        let library = std::fs::read_to_string(spec.dir.join("out/lib.a")).ok();
        checked.lock().unwrap().push((
            spec.command.join(" "),
            spec.dir.clone(),
            spec.sandbox.clone().unwrap().writable,
            library,
        ));
        if scope == "zelda" && first.swap(false, Ordering::SeqCst) {
            vec![
                Observed::Running {
                    pid: 7,
                    memory_in_use: None,
                },
                exited(0),
            ]
        } else {
            vec![exited(0)]
        }
    });
}

#[test]
fn two_unit_scopes_landers_run_their_keyed_checks_and_builds_side_by_side_each_in_its_own_tree_and_kept_folder()
 {
    let harness = Harness::new();
    let seen: Seen = Arc::default();
    harness.check_ends("own-check", vec![exited(0)]);
    keyed_jobs_seen(&harness, "zelda", &seen);
    keyed_jobs_seen(&harness, "link", &seen);
    let zelda_unit = hand_off_keyed(&harness, "zelda", "zelda-a.txt");
    let link_unit = hand_off_keyed(&harness, "link", "link-b.txt");
    assert!(seen.lock().unwrap().is_empty(), "the gate ran nothing");
    let parts = Parts::of(&harness);
    let armed = AtomicBool::new(true);
    let link_landed = Arc::new(Mutex::new(Vec::new()));
    let seen_inside: Seen = Arc::default();
    {
        let link_landed = link_landed.clone();
        let seen = seen.clone();
        let seen_inside = seen_inside.clone();
        harness.clock.on_sleep(move |_| {
            if armed.swap(false, Ordering::SeqCst) {
                let mut store = parts.store();
                let worker = lane::Script {
                    command: Vec::new(),
                };
                let of = link();
                let mut setup = lane::Setup {
                    store: &mut store,
                    os: &*parts.os,
                    clock: &*parts.clock,
                    worker: &worker,
                    named_workers: Default::default(),
                    repo: lane::Repo::new(&parts.root),
                    state_dir: parts.state_dir.clone(),
                    settings: lane::Settings::new(of.holder(), Vec::new(), support::first_build()),
                    passed_env: Default::default(),
                    prepare: None,
                    watched: lane::Watched::default(),
                    between_polls: None,
                    kind: None,
                    taken_by: None,
                    scopes: Some(keyed_scopes()),
                };
                let before = seen.lock().unwrap().len();
                let settled = lane::land_queue(&mut setup, lane::serial, &of, Mode::Once).unwrap();
                seen_inside
                    .lock()
                    .unwrap()
                    .extend(seen.lock().unwrap()[before..].iter().cloned());
                link_landed
                    .lock()
                    .unwrap()
                    .extend(settled.iter().map(|one| (one.unit, one.outcome_name())));
            }
        });
    }
    let settled = land_under(
        &harness,
        &*harness.clock,
        keyed_scopes(),
        &zelda(),
        Mode::Once,
    );
    harness.clock.clear_on_sleep();
    assert_eq!(outcomes(&settled), [(zelda_unit, "landed")]);
    assert_eq!(*link_landed.lock().unwrap(), [(link_unit, "landed")]);
    assert_eq!(remote_file(&harness, "zelda-a.txt"), "zelda-a.txt");
    assert_eq!(remote_file(&harness, "link-b.txt"), "link-b.txt");
    let inside: Vec<String> = seen_inside
        .lock()
        .unwrap()
        .iter()
        .map(|(command, ..)| command.clone())
        .collect();
    assert_eq!(
        inside,
        ["make-link", "check-link"],
        "link's lander built and checked while zelda's check still ran"
    );
    let keyed = harness.state_dir.join(lane::KEYED_DIR);
    let kept = harness.state_dir.join(lane::KEPT_DIR);
    let seen = seen.lock().unwrap();
    let commands: Vec<&str> = seen.iter().map(|(command, ..)| command.as_str()).collect();
    assert_eq!(
        commands,
        ["make-zelda", "check-zelda", "make-link", "check-link"],
        "{commands:?}"
    );
    for (command, dir, writable, library) in seen.iter() {
        let holder = if command.ends_with("zelda") {
            "lander.zelda"
        } else {
            "lander.link"
        };
        let other = if holder == "lander.zelda" {
            "lander.link"
        } else {
            "lander.zelda"
        };
        assert!(
            dir.starts_with(keyed.join(holder)),
            "{command} ran in {}",
            dir.display()
        );
        assert!(
            writable
                .iter()
                .any(|path| path
                    .ends_with(kept.strip_prefix(&harness.state_dir).unwrap().join(holder))),
            "{command} may write {writable:?}"
        );
        assert!(
            !writable.iter().any(|path| path.ends_with(other)),
            "{command} may write {writable:?}"
        );
        if command.starts_with("check-") {
            let scope = holder.strip_prefix("lander.").unwrap();
            assert_eq!(library.as_deref(), Some(scope), "{command}");
        }
    }
}
