#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use jiff::SignedDuration;
use jobs::Request;
use lane::{Clock, Keeper, Kept, Member, Scope, Scopes};
use machines::Machine;
use os::{How, Observed};
use serde_json::json;
use support::{Harness, ended, exited};
use tracker::{
    CandidateId, HandOff, LanderTakes, Run, RunId, Runs, ScopeSeats, StopTime, Tracker, Unit,
    UnitId, Up,
};

fn scope_by_title(unit: &Unit) -> String {
    unit.title.clone()
}

fn factory_scopes() -> Scopes {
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

fn launch_for(harness: &Harness) -> impl Fn(Member, &Run) -> Request + use<> {
    let (dir, output_dir) = (harness.root.clone(), harness.state_dir.join(lane::JOBS_DIR));
    move |member, _run| Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("member"), member.to_string()],
        dir: dir.clone(),
        env: Default::default(),
        output_dir: output_dir.clone(),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
        tag: None,
    }
}

fn members_run(harness: &Harness) {
    for member in [
        "member lane-1",
        "member lander",
        "member lander.zelda",
        "member lander.link",
    ] {
        harness.check_ends(
            member,
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }],
        );
    }
}

fn open_run(harness: &Harness, up: Up) -> Run {
    Runs::new(&mut harness.store())
        .up(&up, harness.clock.now())
        .unwrap()
        .run
}

fn one_lane(harness: &Harness) -> Run {
    open_run(
        harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    )
}

fn keep_once(harness: &Harness) -> Kept {
    let mut store = harness.store();
    let launch = launch_for(harness);
    let scopes = factory_scopes();
    Keeper::new(
        &mut store,
        &*harness.os,
        &*harness.clock,
        &launch,
        support::first_build(),
        &support::installed_first_build,
    )
    .with_scopes(Some(&scopes))
    .keep(&mut || Ok(()))
    .unwrap()
}

fn member_jobs(harness: &Harness, member: &str) -> Vec<jobs::Job> {
    let mut store = harness.store();
    jobs::Jobs::new(&mut store, &*harness.os)
        .list(None)
        .unwrap()
        .into_iter()
        .filter(|job| job.spec.command.join(" ") == format!("member {member}"))
        .collect()
}

fn ready_to_land(harness: &Harness, scope: &str) -> (UnitId, CandidateId) {
    let now = harness.clock.now();
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add(scope, "Change it.", "unit", now).unwrap();
    let claimed = tracker.claim("lane-9", support::TTL, now).unwrap().unwrap();
    assert_eq!(claimed.unit.id, id);
    let (_, candidate) = tracker
        .hand_off(
            id,
            claimed.attempt,
            &HandOff {
                commit: format!("c{}", id.0),
                base: String::from("t0"),
                checked: json!({ "commit": format!("c{}", id.0), "checks": [] }),
                checks: json!([]),
                scope: Some(scope.to_owned()),
            },
            now,
        )
        .unwrap();
    (id, candidate)
}

fn land(harness: &Harness, scope: &str, (id, candidate): (UnitId, CandidateId)) {
    let now = harness.clock.now();
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let taken = tracker
        .take(now, None, &LanderTakes::Scope(scope.to_owned()))
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, id);
    tracker.land(id, candidate, "landed", now).unwrap();
}

fn tag_of(run: RunId, seat: u32, start: u32) -> String {
    lane::MemberTag { run, seat, start }.to_string()
}

#[test]
fn a_unit_scopes_lander_comes_up_with_its_first_candidate_and_after_it_exits_with_its_scope_empty_only_with_new_work()
 {
    let harness = Harness::new();
    members_run(&harness);
    let run = one_lane(&harness);
    assert_eq!(keep_once(&harness), Kept::Keeping(run.id));
    assert_eq!(member_jobs(&harness, "lander").len(), 1);
    assert!(
        member_jobs(&harness, "lander.zelda").is_empty(),
        "a scope with nothing to land has no lander"
    );
    let first = ready_to_land(&harness, "zelda");
    keep_once(&harness);
    let zelda = member_jobs(&harness, "lander.zelda");
    assert_eq!(zelda.len(), 1);
    let seat = ScopeSeats::new(&mut harness.store())
        .seat_of("zelda")
        .unwrap();
    assert_eq!(seat, tracker::SCOPE_SEATS_FROM);
    assert_eq!(
        zelda[0].tag.as_deref(),
        Some(tag_of(run.id, seat, 1).as_str())
    );
    assert!(member_jobs(&harness, "lander.link").is_empty());
    land(&harness, "zelda", first);
    harness.os.set(&zelda[0].name, exited(0));
    harness.clock.advance(SignedDuration::from_mins(1));
    keep_once(&harness);
    assert_eq!(
        member_jobs(&harness, "lander.zelda").len(),
        1,
        "a scope lander that exited with its scope empty is not started again"
    );
    ready_to_land(&harness, "zelda");
    keep_once(&harness);
    assert_eq!(
        member_jobs(&harness, "lander.zelda").len(),
        2,
        "new work in its scope brings it up again"
    );
    ready_to_land(&harness, "mario");
    keep_once(&harness);
    assert!(
        member_jobs(&harness, "lander.mario").is_empty(),
        "a scope the factory no longer names gets no lander: the shared lander takes it"
    );
    assert_eq!(member_jobs(&harness, "lander").len(), 1);
}

#[test]
fn a_scope_lander_that_dies_fast_twice_is_left_down_in_its_seat_named_by_its_scope_until_up() {
    let harness = Harness::new();
    members_run(&harness);
    let run = one_lane(&harness);
    ready_to_land(&harness, "zelda");
    keep_once(&harness);
    for kill in 1..=2 {
        let mut store = harness.store();
        tracker::LaneWaits::new(&mut store)
            .paused_for_usage(
                "lander.zelda",
                harness.clock.now() + SignedDuration::from_hours(1),
                "the limit",
                || harness.clock.now(),
            )
            .unwrap();
        drop(store);
        let job = member_jobs(&harness, "lander.zelda").pop().unwrap();
        harness
            .os
            .set(&job.name, ended(How::Signaled { signal: 9 }));
        harness.clock.advance(SignedDuration::from_mins(3));
        keep_once(&harness);
        assert!(
            tracker::open_lane_waits(harness.store().sql().unwrap())
                .unwrap()
                .is_empty(),
            "the keeper ends a dead scope lander's waits by its holder"
        );
        assert_eq!(
            member_jobs(&harness, "lander.zelda").len(),
            2,
            "kill {kill}"
        );
    }
    let seat = ScopeSeats::new(&mut harness.store())
        .seat_of("zelda")
        .unwrap();
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    let why = &run.left_down[&seat].why;
    assert!(why.contains("lander.zelda died 2 times within"), "{why}");
    let (link, _) = ready_to_land(&harness, "link");
    let downed = run.downed(None, harness.clock.now());
    let listed = lane::units_at_down(
        &mut harness.store(),
        Some(&factory_scopes()),
        &downed,
        harness.clock.now(),
    )
    .unwrap();
    assert_eq!(
        listed[0].at_down,
        lane::AtDown::LandingLeft {
            lander_down: Some(why.clone())
        },
        "nothing lands zelda again before the run ends"
    );
    assert_eq!(
        (listed[1].unit, &listed[1].at_down),
        (
            link,
            &lane::AtDown::LandsUntil {
                until: downed.grace_ends().unwrap()
            }
        )
    );
    keep_once(&harness);
    assert_eq!(member_jobs(&harness, "lander.zelda").len(), 2);
    assert_eq!(member_jobs(&harness, "lander").len(), 1);
    open_run(&harness, Up::default());
    keep_once(&harness);
    assert_eq!(
        member_jobs(&harness, "lander.zelda").len(),
        3,
        "up again brings it back"
    );
}

#[test]
fn a_run_with_only_a_scope_lander_alive_stays_open_until_it_exits() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            until: StopTime::At(harness.clock.now() + SignedDuration::from_hours(1)),
            ..Up::default()
        },
    );
    let zelda = ready_to_land(&harness, "zelda");
    keep_once(&harness);
    assert_eq!(member_jobs(&harness, "lander.zelda").len(), 1);
    land(&harness, "zelda", zelda);
    harness.clock.advance(SignedDuration::from_mins(61));
    let lane = member_jobs(&harness, "lane-1").pop().unwrap();
    harness.os.set(&lane.name, exited(0));
    assert_eq!(keep_once(&harness), Kept::Keeping(run.id));
    assert_eq!(
        member_jobs(&harness, "lander").pop().unwrap().state,
        machines::job::State::Stopping,
        "past the stop time with nothing to land the shared lander is stopped"
    );
    assert_eq!(
        keep_once(&harness),
        Kept::Keeping(run.id),
        "the scope lander is still alive"
    );
    let scope_lander = member_jobs(&harness, "lander.zelda").pop().unwrap();
    assert!(!scope_lander.state.is_final(), "{scope_lander:?}");
    harness.os.set(&scope_lander.name, exited(0));
    assert_eq!(keep_once(&harness), Kept::Closed(run.id));
}

#[test]
fn past_the_grace_a_scope_lander_is_stopped_and_none_is_started() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            until: StopTime::At(harness.clock.now() + SignedDuration::from_hours(1)),
            grace: Some(SignedDuration::from_mins(20)),
            ..Up::default()
        },
    );
    ready_to_land(&harness, "zelda");
    keep_once(&harness);
    harness.clock.advance(SignedDuration::from_mins(61));
    keep_once(&harness);
    assert_eq!(
        member_jobs(&harness, "lander.zelda").len(),
        1,
        "within the grace the scope lander keeps landing"
    );
    harness.clock.advance(SignedDuration::from_mins(21));
    keep_once(&harness);
    let zelda = member_jobs(&harness, "lander.zelda");
    assert_eq!(zelda.len(), 1);
    assert_eq!(zelda[0].state, machines::job::State::Stopping);
    ready_to_land(&harness, "link");
    let lane = member_jobs(&harness, "lane-1").pop().unwrap();
    harness.os.set(&lane.name, exited(0));
    harness.clock.advance(SignedDuration::from_secs(5));
    let kept = keep_once(&harness);
    assert!(
        member_jobs(&harness, "lander.link").is_empty(),
        "past the grace no scope lander is started"
    );
    assert_eq!(member_jobs(&harness, "lander.zelda").len(), 1);
    assert_eq!(kept, Kept::Closed(run.id));
}

#[test]
fn a_scope_lander_left_down_in_the_grace_period_is_restarted_while_its_scope_has_work() {
    let harness = Harness::new();
    members_run(&harness);
    let run = one_lane(&harness).id;
    let zelda = ready_to_land(&harness, "zelda");
    keep_once(&harness);
    let grace = SignedDuration::from_mins(30);
    Runs::new(&mut harness.store())
        .down(Some(grace), harness.clock.now())
        .unwrap();
    for _ in 0..2 {
        let job = member_jobs(&harness, "lander.zelda").pop().unwrap();
        harness
            .os
            .set(&job.name, ended(How::Signaled { signal: 9 }));
        keep_once(&harness);
    }
    let there = || -> Vec<Member> {
        let mut store = harness.store();
        let run = Runs::new(&mut store).get(run).unwrap();
        let scopes = factory_scopes();
        lane::members_to_restart(
            &mut store,
            &*harness.os,
            Some(&scopes),
            &run,
            &*harness.clock,
        )
        .unwrap()
    };
    let lander = Member::of_scope(&mut harness.store(), "zelda").unwrap();
    let mut store = harness.store();
    let found = Runs::new(&mut store).get(run).unwrap();
    assert!(found.left_down.contains_key(&lander.seat()));
    assert!(there().contains(&lander));
    let acting = tracker::Acting::new("overseer-2", "fixed").unwrap();
    let now = harness.clock.now();
    lane::Restarts::ask(
        &mut store,
        &*harness.os,
        &found,
        vec![lander.clone()],
        &acting,
        now,
    )
    .unwrap();
    keep_once(&harness);
    assert_eq!(member_jobs(&harness, "lander.zelda").len(), 3);
    land(&harness, "zelda", zelda);
    assert!(!there().contains(&lander), "its scope has nothing to land");
    ready_to_land(&harness, "zelda");
    assert!(there().contains(&lander));
    harness.clock.advance(grace);
    assert!(!there().contains(&lander), "the grace period is over");
}
