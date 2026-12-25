#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::SignedDuration;
use lane::{Ask, Clock, Cx, Effort, Said, WorkerChoice};
use os::Observed;
use support::{Capture, Harness, SessionPlan, arg_after, ask, captured, exited, start, starts_of};
use tracker::{Acting, ClearedSettings, NewSetting, Runs, SetFor, SettingValue, Up};

fn one_lane() -> Up {
    Up {
        lanes: Some(1),
        ..Up::default()
    }
}

fn with_run() -> Harness {
    let harness = Harness::new();
    Runs::new(&mut harness.store())
        .up(&one_lane(), start())
        .unwrap();
    harness
}

fn change(db: &Path, act: impl FnOnce(&mut Runs<'_>)) {
    let id = uuid::Uuid::from_u128(support::STORE_ID);
    let mut store = store::Store::open(db, id).unwrap();
    let overseer = Acting::new("overseer-1", "the plan is nearly spent").unwrap();
    act(&mut Runs::new(&mut store).acting(&overseer));
}

fn set_value(db: &Path, set_for: SetFor<'_>, worker: Option<&str>, value: SettingValue) {
    let new = NewSetting {
        worker: worker.map(str::to_owned),
        value,
    };
    change(db, |runs| {
        runs.set(set_for, &[new], start()).unwrap();
    });
}

fn set(harness: &Harness, set_for: SetFor<'_>, effort: Effort) {
    set_value(&harness.db, set_for, None, SettingValue::Effort(effort));
}

fn clear(harness: &Harness, set_for: SetFor<'_>) {
    change(&harness.db, |runs| {
        runs.clear(set_for, ClearedSettings::default()).unwrap();
    });
}

fn last_told<'a>(starts: &'a [os::JobSpec], flag: &str) -> Option<&'a str> {
    arg_after(starts.last().unwrap(), flag)
}

fn efforts_logged(capture: &Capture) -> Vec<String> {
    capture
        .named("worker.selected")
        .iter()
        .map(|event| event["effort"].clone())
        .collect()
}

fn set_low_once_a_session_runs(harness: &Harness, then: impl Fn() + Send + Sync + 'static) {
    let (os, db) = (Arc::clone(&harness.os), harness.db.clone());
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if let Some(session) = os.starts().last()
            && armed.swap(false, Ordering::SeqCst)
        {
            set_value(
                &db,
                SetFor::OpenRun,
                None,
                SettingValue::Effort(Effort::Low),
            );
            os.set(&session.name, exited(0));
            then();
        }
    });
}

fn still_running(greeting: &str) -> SessionPlan {
    SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done(greeting)
    }
}

#[test]
fn an_effort_set_while_a_lane_works_reaches_its_next_session_and_not_the_one_that_runs() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    set(&harness, SetFor::OpenRun, Effort::High);
    harness.plan(still_running("one"));
    harness.plan(SessionPlan::done("two"));
    set_low_once_a_session_runs(&harness, || {});
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (_, capture) = captured(|| {
        let tree = cx.workspace().unwrap();
        cx.session(&tree, &ask("one")).unwrap();
        cx.session(&tree, &ask("two")).unwrap();
    });
    let starts = starts_of(&harness, "claude");
    let told: Vec<_> = starts
        .iter()
        .map(|spec| arg_after(spec, "--effort"))
        .collect();
    assert_eq!(told, [Some("high"), Some("low")]);
    assert_eq!(efforts_logged(&capture), ["high", "low"]);
}

#[test]
fn a_program_is_told_the_effort_set_for_its_next_session_and_what_a_begun_one_started_with() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let (default, second) = (WorkerChoice::default(), WorkerChoice::named("second"));
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    assert_eq!(cx.effort_set_for_next_session(&default).unwrap(), None);
    set(&harness, SetFor::OpenRun, Effort::High);
    let of_second = SettingValue::Effort(Effort::Max);
    set_value(&harness.db, SetFor::OpenRun, Some("second"), of_second);
    let high = Some(Effort::High);
    assert_eq!(cx.effort_set_for_next_session(&default).unwrap(), high);
    let max = Some(Effort::Max);
    assert_eq!(cx.effort_set_for_next_session(&second).unwrap(), max);
    harness.plan(SessionPlan::done("one"));
    cx.session(&tree, &ask("one")).unwrap();
    set(&harness, SetFor::OpenRun, Effort::Low);
    let low = Some(Effort::Low);
    assert_eq!(cx.effort_set_for_next_session(&default).unwrap(), low);

    let mut again = Cx::new(&mut setup, &claim);
    let tree = again.workspace().unwrap();
    assert_eq!(again.effort_set_for_next_session(&default).unwrap(), high);
    again.session(&tree, &ask("one")).unwrap();
    assert_eq!(again.effort_set_for_next_session(&default).unwrap(), low);
}

#[test]
fn a_session_a_restarted_lane_picks_up_is_logged_at_what_it_started_with() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    set(&harness, SetFor::OpenRun, Effort::High);
    harness.plan(still_running("one"));
    set_low_once_a_session_runs(&harness, || panic!("the lane died while its session ran"));
    let work = || {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        cx.session(&tree, &ask("one")).unwrap();
    };
    assert!(catch_unwind(AssertUnwindSafe(work)).is_err());
    let ((), capture) = captured(work);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(efforts_logged(&capture), ["high"]);
}

#[test]
fn a_session_that_waited_for_room_starts_with_what_is_set_when_it_starts() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let limits = harness.dir.path().join("machine.toml");
    std::fs::write(&limits, "[slots]\nheavy = 0\n").unwrap();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.machine_file = Some(limits.clone());
    let db = harness.db.clone();
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            let low = SettingValue::Effort(Effort::Low);
            set_value(&db, SetFor::OpenRun, None, low);
            std::fs::write(&limits, "[slots]\nheavy = 1\n").unwrap();
        }
    });
    harness.plan(SessionPlan::done("one"));
    let mut waits = ask("one");
    waits.slots = vec![String::from("heavy")];
    let mut cx = Cx::new(&mut setup, &claim);
    let (_, capture) = captured(|| {
        let tree = cx.workspace().unwrap();
        cx.session(&tree, &waits).unwrap()
    });
    assert_eq!(
        last_told(&starts_of(&harness, "claude"), "--effort"),
        Some("low")
    );
    assert_eq!(efforts_logged(&capture), ["low"]);
}

#[test]
fn the_narrowest_setting_counts_and_clearing_or_ending_the_run_brings_the_next_back() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let worker = harness.worker.clone().effort(Effort::Max);
    let mut setup = harness.setup(&mut store, &worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let mut request = ask("fix it");
    request.worker = Some(WorkerChoice::default().effort(Effort::Medium));
    let mut runs_at = |expected: &str| {
        harness.plan(SessionPlan::done("hello"));
        cx.session(&tree, &request).unwrap();
        let starts = starts_of(&harness, "claude");
        assert_eq!(last_told(&starts, "--effort"), Some(expected));
    };
    let unit = SetFor::Unit(claim.unit.id);
    let kind = SetFor::Kind("unit");
    runs_at("medium");
    set(&harness, unit, Effort::Xhigh);
    set(&harness, kind, Effort::High);
    set(&harness, SetFor::OpenRun, Effort::Low);
    set(&harness, SetFor::Kind("another"), Effort::Max);
    runs_at("xhigh");
    clear(&harness, unit);
    runs_at("high");
    clear(&harness, kind);
    runs_at("low");
    change(&harness.db, |runs| {
        let run = runs.open_run().unwrap().unwrap();
        assert!(runs.close(&run, start).unwrap());
        runs.up(&one_lane(), start()).unwrap();
        assert_eq!(runs.settings().unwrap().len(), 1);
    });
    runs_at("medium");
}

#[test]
fn a_model_reaches_only_the_worker_it_is_for_and_leaves_what_the_program_may_do() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup
        .named_workers
        .insert(String::from("second"), Arc::new(harness.worker.clone()));
    let model = |name: &str| SettingValue::Model(name.to_owned());
    set_value(&harness.db, SetFor::OpenRun, Some("default"), model("opus"));
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    for (choice, expected, mode) in [
        (WorkerChoice::model("sonnet"), "opus", "acceptEdits"),
        (WorkerChoice::named("second"), "haiku", "acceptEdits"),
        (WorkerChoice::default().read_only(), "opus", "dontAsk"),
    ] {
        harness.plan(SessionPlan::done("hello"));
        let mut request = ask("fix it");
        request.worker = Some(choice);
        cx.session(&tree, &request).unwrap();
        let starts = starts_of(&harness, "claude");
        assert_eq!(last_told(&starts, "--model"), Some(expected));
        assert_eq!(last_told(&starts, "--permission-mode"), Some(mode));
    }
}

#[test]
fn a_session_that_ended_before_a_setting_changed_replays_without_diverging() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    set(&harness, SetFor::OpenRun, Effort::High);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    harness.plan(SessionPlan::done("one"));
    let mut killed = Cx::new(&mut setup, &claim);
    let tree = killed.workspace().unwrap();
    let first = killed.session(&tree, &ask("one")).unwrap();
    set(&harness, SetFor::OpenRun, Effort::Low);
    set_value(
        &harness.db,
        SetFor::OpenRun,
        Some("default"),
        SettingValue::Model(String::from("opus")),
    );
    let mut again = Cx::new(&mut setup, &claim);
    let tree = again.workspace().unwrap();
    assert_eq!(again.session(&tree, &ask("one")).unwrap(), first);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    harness.plan(SessionPlan::done("two"));
    again.session(&tree, &ask("two")).unwrap();
    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 2);
    assert_eq!(last_told(&starts, "--effort"), Some("low"));
    assert_eq!(last_told(&starts, "--model"), Some("opus"));
}

#[test]
fn a_model_set_before_the_factory_pinned_the_worker_reaches_no_session_and_an_effort_still_does() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let pinned = harness.worker.clone().pin_model();
    let mut setup = harness.setup(&mut store, &pinned);
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    for (place, effort) in [
        (SetFor::OpenRun, Effort::Low),
        (SetFor::Kind("unit"), Effort::High),
        (SetFor::Unit(claim.unit.id), Effort::Max),
    ] {
        let model = SettingValue::Model(String::from("opus"));
        set_value(&harness.db, place, Some("default"), model);
        set(&harness, place, effort);
        for (choice, expected) in [
            (None, "haiku"),
            (Some(WorkerChoice::model("sonnet")), "sonnet"),
        ] {
            harness.plan(SessionPlan::done("hello"));
            let mut request = ask("fix it");
            request.worker = choice;
            let (_, capture) = captured(|| cx.session(&tree, &request).unwrap());
            let starts = starts_of(&harness, "claude");
            assert_eq!(last_told(&starts, "--model"), Some(expected), "{place:?}");
            assert_eq!(last_told(&starts, "--effort"), Some(effort.name()));
            let logged = &capture.named("worker.selected")[0]["model"];
            assert_eq!(logged, expected);
        }
    }
}

fn with_second<'a>(setup: &mut lane::Setup<'a>, worker: &lane::ClaudeCode) {
    let second = lane::ClaudeCode {
        model: String::from("second-model"),
        ..worker.clone()
    };
    setup
        .named_workers
        .insert(String::from("second"), Arc::new(second));
}

fn use_worker(db: &Path, set_for: SetFor<'_>, name: &str) {
    set_value(db, set_for, None, SettingValue::UseWorker(name.to_owned()));
}

fn continuing(prompt: &str, said: &Said) -> Ask {
    Ask {
        continues: said.session().cloned(),
        ..ask(prompt)
    }
}

fn models(harness: &Harness) -> Vec<String> {
    starts_of(harness, "claude")
        .iter()
        .map(|spec| arg_after(spec, "--model").unwrap().to_owned())
        .collect()
}

#[test]
fn a_unit_given_to_the_second_worker_goes_on_there_afresh_with_its_branch_and_earlier_work() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let unit = SetFor::Unit(claim.unit.id);
    let first_model = SettingValue::Model(String::from("first-model"));
    set_value(&harness.db, unit, Some("default"), first_model);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    with_second(&mut setup, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let branch = || support::git(&tree.path, &["branch", "--show-current"]);
    let before = branch();
    let mut session = |ask: &Ask| {
        harness.plan(SessionPlan::done("hello"));
        cx.session(&tree, ask).unwrap()
    };
    let one = session(&ask("one"));
    use_worker(&harness.db, unit, "second");
    let two = session(&continuing("two", &one));
    let three = session(&continuing("three", &two));
    clear(&harness, unit);
    session(&continuing("four", &three));

    let starts = starts_of(&harness, "claude");
    assert_eq!(
        models(&harness),
        ["first-model", "second-model", "second-model", "haiku"]
    );
    let resumed: Vec<_> = starts
        .iter()
        .map(|spec| arg_after(spec, "--resume"))
        .collect();
    let second = arg_after(&starts[1], "--session-id");
    assert!(second.is_some());
    assert_eq!(resumed, [None, None, second, None]);
    assert!(starts.iter().all(|spec| spec.dir == tree.path));
    assert_eq!(branch(), before);
    let Said::Done { candidate, .. } = &one else {
        panic!("{one:?}");
    };
    support::git(
        &tree.path,
        &["merge-base", "--is-ancestor", candidate.commit(), "HEAD"],
    );
}

#[test]
fn a_step_whose_program_names_a_worker_stays_there_and_a_model_it_gives_the_default_does_not_move()
{
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    with_second(&mut setup, &harness.worker);
    let third = lane::ClaudeCode {
        model: String::from("third-model"),
        ..harness.worker.clone()
    };
    setup
        .named_workers
        .insert(String::from("third"), Arc::new(third));
    use_worker(&harness.db, SetFor::OpenRun, "second");
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let mut session = |mut request: Ask, worker: Option<WorkerChoice>| {
        request.worker = worker;
        harness.plan(SessionPlan::done("hello"));
        cx.session(&tree, &request).unwrap()
    };
    let named = session(ask("one"), Some(WorkerChoice::named("third")));
    session(continuing("two", &named), None);
    session(ask("three"), Some(WorkerChoice::model("sonnet")));
    assert_eq!(
        models(&harness),
        ["third-model", "third-model", "second-model"]
    );
    let starts = starts_of(&harness, "claude");
    assert!(arg_after(&starts[1], "--resume").is_some());
}

#[test]
fn the_narrowest_worker_counts_and_none_counts_that_is_not_registered_or_that_the_factory_keeps() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let unit = SetFor::Unit(claim.unit.id);
    let expect = |keeps: bool, expected: &str| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.keeps_worker_choice = keeps;
        with_second(&mut setup, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        for _ in 0..starts_of(&harness, "claude").len() {
            cx.session(&tree, &ask("fix it")).unwrap();
        }
        harness.plan(SessionPlan::done("hello"));
        cx.session(&tree, &ask("fix it")).unwrap();
        assert_eq!(models(&harness).last().unwrap(), expected);
    };
    use_worker(&harness.db, SetFor::OpenRun, "second");
    expect(false, "second-model");
    expect(true, "haiku");
    use_worker(&harness.db, SetFor::Kind("unit"), "default");
    expect(false, "haiku");
    use_worker(&harness.db, unit, "second");
    expect(false, "second-model");
    use_worker(&harness.db, unit, "gone");
    expect(false, "haiku");
}

#[test]
fn a_session_that_waits_for_a_spent_plan_moves_to_the_worker_set_meanwhile() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let usage = support::usage_path(&harness);
    let now = harness.clock.now();
    let reset = now + SignedDuration::from_hours(3);
    let spent = lane::RateLimits {
        five_hour: Some(lane::Window {
            used_percent: 99,
            resets_at: reset,
            refused: false,
        }),
        ..lane::RateLimits::default()
    };
    lane::take_reading(lane::Plan::Claude, &usage, &spent, now, now).unwrap();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.usage_file = Some(usage);
    setup.settings.tools_command = Some(vec![String::from("toy"), String::from("mcp")]);
    setup
        .named_workers
        .insert(String::from("second"), Arc::new(lane::Codex::new("test")));
    let db = harness.db.clone();
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            use_worker(&db, SetFor::OpenRun, "second");
        }
    });
    harness.plan(SessionPlan::done("hello"));
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let (_, capture) = captured(|| cx.session(&tree, &ask("one")).unwrap());
    assert!(harness.clock.now() < reset);
    assert_eq!(starts_of(&harness, "claude").len(), 0);
    assert_eq!(starts_of(&harness, "codex").len(), 1);
    let selected = &capture.named("worker.selected")[0];
    assert_eq!(
        (selected["worker"].as_str(), selected["provider"].as_str()),
        ("second", "codex")
    );
    let ran = lane::sessions_ran(&harness.sql(), &harness.state_dir, claim.unit.id).unwrap();
    assert_eq!(ran[0].worker.name.as_deref(), Some("second"));
    assert_eq!(ran[0].provider, "codex");
}

#[test]
fn a_session_a_restarted_lane_picks_up_stays_with_the_worker_it_started_on() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    use_worker(&harness.db, SetFor::OpenRun, "second");
    harness.plan(still_running("one"));
    let db = harness.db.clone();
    set_low_once_a_session_runs(&harness, move || {
        use_worker(&db, SetFor::OpenRun, "default");
        panic!("the lane died while its session ran")
    });
    let work = || {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        with_second(&mut setup, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        cx.session(&tree, &ask("one")).unwrap()
    };
    assert!(catch_unwind(AssertUnwindSafe(work)).is_err());
    let (first, capture) = captured(work);
    assert_eq!(models(&harness), ["second-model"]);
    assert_eq!(capture.named("worker.selected")[0]["worker"], "second");
    assert_eq!(work(), first);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_session_and_a_reviewer_that_lost_their_tools_get_them_back_on_the_worker_that_was_set() {
    let harness = with_run();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.tools_command = Some(vec![String::from("toy"), String::from("mcp")]);
    with_second(&mut setup, &harness.worker);
    use_worker(&harness.db, SetFor::OpenRun, "second");
    let loses_them = |plan: SessionPlan| SessionPlan {
        output: Some(String::from(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"mcp__wf__submit","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","is_error":true,"content":"Connection closed"}]}}
{"type":"result","subtype":"success","num_turns":1}"#,
        )),
        submits: Vec::new(),
        ..plan
    };
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    harness.plan(loses_them(SessionPlan::done("hello")));
    harness.plan(SessionPlan::done("hello"));
    let said = cx.session(&tree, &ask("one")).unwrap();
    let Said::Done { candidate, .. } = &said else {
        panic!("{said:?}");
    };
    harness.plan_review(loses_them(SessionPlan::ends(vec![exited(0)])));
    harness.plan_review(SessionPlan::says(
        lane::Submitted::Fix,
        "wrong: the greeting",
    ));
    harness.plan_review(SessionPlan::finds_nothing_more());
    let review = lane::ReviewAsk {
        prompt: String::from("Review the greeting."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: true,
        another_approach: None,
    };
    cx.review(&tree, candidate, &review).unwrap();
    let starts = starts_of(&harness, "claude");
    assert_eq!(models(&harness), ["second-model"; 5]);
    for (resumed, of) in [(1, 0), (3, 2), (4, 2)] {
        let id = arg_after(&starts[of], "--session-id");
        assert!(id.is_some());
        assert_eq!(arg_after(&starts[resumed], "--resume"), id, "{resumed}");
    }
}
