#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use jiff::{SignedDuration, Timestamp};
use lane::{
    ClaudeCode, Clock, Codex, Cx, Mode, Outcome, Plan, Programs, ReviewAsk, Reviewed, Said,
    SessionEnv, SessionRan, Stop, Transcript, Worker,
};
use machines::unit::State;
use os::{JobSpec, Observed, StartError, Unreachable};
use support::{
    Harness, SessionPlan, ask, claimed_at, ended_by_the_limit, exited, outcome_of, quiet_crashes,
    starts_of, usage_path,
};
use tracker::{Cause, Tracker, Unit, UnitId};

const OVERLOADED: &str = r#"{"type":"system","subtype":"init","session_id":"s"}
{"type":"result","subtype":"success","is_error":true,"api_error_status":529,"duration_ms":380,"num_turns":1,"result":"API Error: Repeated 529 Overloaded errors","session_id":"s"}
"#;
const ITS_OWN_ERROR: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"curl localhost:1"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"API Error: Overloaded, connection refused","is_error":true}]}}
{"type":"result","subtype":"error_during_execution","is_error":true,"result":"the build failed"}
"#;
const SERVED_THEN_DROPPED: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Read","input":{"file_path":"greeting.txt"}}]}}
{"type":"result","subtype":"success","is_error":true,"result":"API Error: Stream idle timeout - partial response received"}
"#;
const CODEX_AT_CAPACITY: &str = r#"{"type":"turn.started"}
{"type":"turn.failed","error":{"message":"Selected model is at capacity. Please try a different model."}}
"#;

const NOT_SIGNED_IN: &str = r#"{"type":"system","subtype":"init","session_id":"s"}
{"type":"assistant","error":"authentication_failed","message":{"content":[{"type":"text","text":"Failed to authenticate: this login reached its time limit and cannot be renewed"}]},"session_id":"s"}
{"type":"result","subtype":"success","is_error":true,"duration_ms":900,"num_turns":1,"result":"Failed to authenticate: this login reached its time limit and cannot be renewed","session_id":"s"}
"#;
const PRINTED_A_REFUSED_SIGN_IN: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"cat old-session.jsonl"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"{\"type\":\"assistant\",\"error\":\"authentication_failed\"} Failed to authenticate: this login reached its time limit and cannot be renewed","is_error":true}]}}
{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Failed to authenticate: this login reached its time limit and cannot be renewed"}
"#;

fn add(harness: &Harness, title: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(title, "Say hello.", "unit", harness.clock.now())
        .unwrap()
}

fn one_session(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    Ok(match cx.session(&workspace, &ask(&unit.body))? {
        Said::Done { report, .. } => Outcome::Finished { note: report },
        Said::Lost { how } => Outcome::HandedBack { why: how },
        other => unreachable!("{other:?}"),
    })
}

fn path_with_the_workers_installed(harness: &Harness) -> String {
    let programs = harness.dir.path().join("programs");
    if !programs.exists() {
        std::fs::create_dir(&programs).unwrap();
        for worker in ["claude", "codex"] {
            std::os::unix::fs::symlink("/bin/sh", programs.join(worker)).unwrap();
        }
    }
    programs.display().to_string()
}

fn work(harness: &Harness, worker: &dyn Worker, mode: Mode) -> Vec<lane::Settled> {
    work_with(harness, worker, mode, one_session)
}

fn work_with(
    harness: &Harness,
    worker: &dyn Worker,
    mode: Mode,
    program: lane::Program,
) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, worker);
    setup.settings.usage_file = Some(usage_path(harness));
    setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
    setup.passed_env.insert(
        String::from("PATH"),
        path_with_the_workers_installed(harness),
    );
    let programs = Programs::new().with("unit", program);
    lane::work(&mut setup, &programs, mode).unwrap()
}

fn work_until_done(harness: &Harness, unit: UnitId) {
    for _ in 0..1000 {
        work(harness, &harness.worker, Mode::UntilEmpty);
        let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
        if found.state == State::Done {
            return;
        }
    }
    panic!("unit {unit} was never done");
}

fn counted(harness: &Harness, unit: UnitId, attempts: u32) -> u32 {
    tracker::counted_attempts(harness.store().sql().unwrap(), unit, attempts).unwrap()
}

fn assert_waited(claimed: &[Timestamp], minutes: &[i64]) {
    assert_eq!(claimed.len(), minutes.len() + 1, "{claimed:?}");
    for (pair, minutes) in claimed.windows(2).zip(minutes) {
        let waited = pair[1].duration_since(pair[0]);
        let least = SignedDuration::from_mins(*minutes);
        assert!(
            waited >= least && waited < least + SignedDuration::from_secs(50),
            "waited {waited} where {minutes} minutes were due: {claimed:?}"
        );
    }
}

#[test]
fn an_overloaded_provider_costs_no_attempt_and_each_outage_in_a_row_doubles_the_wait() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    for _ in 0..6 {
        harness.plan(ended_by_the_limit("half a draft", OVERLOADED));
    }
    harness.plan(SessionPlan::done("hello, world"));
    work_until_done(&harness, unit);
    assert_waited(&claimed_at(&harness, unit), &[1, 2, 4, 8, 16, 30]);
    assert_eq!(counted(&harness, unit, 7), 1, "only the served session");
    let why: String = harness
        .sql()
        .query_row(
            "SELECT why FROM lane_wait WHERE waits_on = 'usage' ORDER BY started_at LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        why.starts_with("claude: ") && why.contains("Repeated 529 Overloaded"),
        "status shows the provider and the reason from here: {why}"
    );

    let next = add(&harness, "greet again");
    harness.plan(ended_by_the_limit("half a draft", OVERLOADED));
    harness.plan(SessionPlan::done("hello again"));
    work_until_done(&harness, next);
    assert_waited(&claimed_at(&harness, next), &[1]);
}

fn starts_that_cost_every_attempt() -> usize {
    usize::try_from(tracker::DEFAULT_MAX_ATTEMPTS).unwrap()
}

fn assert_only_the_last_session_counted(harness: &Harness, unit: UnitId, not_started: usize) {
    let claims = claimed_at(harness, unit).len();
    assert_eq!(claims, not_started + 1);
    assert_eq!(counted(harness, unit, u32::try_from(claims).unwrap()), 1);
    let (_, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    let released = moves
        .iter()
        .filter(|moved| {
            moved.event == machines::unit::Event::Release
                && moved.cause == Cause::Harness
                && moved.note.contains("the service manager did not start")
        })
        .count();
    assert_eq!(released, not_started, "{moves:?}");
}

fn first_starts_fail(
    harness: &Harness,
    failing: usize,
    error: impl Fn(&JobSpec) -> StartError + Send + Sync + 'static,
) {
    let tried = AtomicUsize::new(0);
    let installed = path_with_the_workers_installed(harness);
    harness.os.refuse_start(move |spec| {
        assert_eq!(
            spec.env["PATH"], installed,
            "a refused start is read by whether its program is on this PATH, so it must not be the machine's"
        );
        (tried.fetch_add(1, Ordering::SeqCst) < failing).then(|| error(spec))
    });
}

#[test]
fn sessions_the_service_manager_never_starts_cost_no_attempt_however_long_it_stalls() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    let stalled = starts_that_cost_every_attempt() + 2;
    for _ in 0..stalled {
        harness.plan(SessionPlan::ends(vec![Observed::NotStarted]));
    }
    harness.plan(SessionPlan::done("hello, world"));
    work_until_done(&harness, unit);
    assert_only_the_last_session_counted(&harness, unit, stalled);
}

#[test]
fn sessions_the_service_manager_gives_no_answer_about_cost_no_attempt_however_long_it_stalls() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    let stalled = starts_that_cost_every_attempt() + 2;
    first_starts_fail(&harness, stalled, |_| {
        StartError::Unreachable(Unreachable {
            runner: os::SERVICE_MANAGER,
            why: String::from("systemd-run gave no answer within 16s"),
        })
    });
    harness.plan(SessionPlan::done("hello, world"));
    work_until_done(&harness, unit);
    assert_only_the_last_session_counted(&harness, unit, stalled);
}

#[test]
fn sessions_whose_start_is_refused_or_never_asked_for_each_cost_an_attempt() {
    let refused = |spec: &JobSpec| StartError::Refused {
        runner: os::SERVICE_MANAGER,
        name: spec.name.clone(),
        message: String::from("the service manager could not be asked: these are only its words"),
    };
    let not_asked = |spec: &JobSpec| StartError::NotAsked {
        runner: os::SERVICE_MANAGER,
        name: spec.name.clone(),
        message: String::from("cannot run systemd-run"),
    };
    let errors: [fn(&JobSpec) -> StartError; 2] = [refused, not_asked];
    for error in errors {
        let harness = Harness::new();
        let unit = add(&harness, "greet");
        first_starts_fail(&harness, usize::MAX, error);
        work(&harness, &harness.worker, Mode::UntilEmpty);
        let (found, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
        assert_eq!(found.state, State::Stuck, "{moves:?}");
        assert_eq!(
            claimed_at(&harness, unit).len(),
            starts_that_cost_every_attempt()
        );
    }
}

#[test]
fn work_a_session_submitted_is_kept_when_its_job_is_never_seen_to_start() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    harness.plan(SessionPlan {
        then: vec![Observed::Absent],
        ..SessionPlan::done("hello, world")
    });
    work(&harness, &harness.worker, Mode::UntilEmpty);
    let how: String = harness
        .sql()
        .query_row(
            "SELECT event FROM transition WHERE machine = 'job' AND to_state = 'lost'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(how, "launch_timed_out");
    let (found, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(found.state, State::Done, "{moves:?}");
    assert_eq!(claimed_at(&harness, unit).len(), 1);
}

#[test]
fn sessions_served_and_then_dropped_each_wait_a_minute_and_cost_no_attempt() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    harness.plan(ended_by_the_limit("half a draft", OVERLOADED));
    harness.plan(ended_by_the_limit("half a draft", OVERLOADED));
    for _ in 0..3 {
        harness.plan(ended_by_the_limit("half a draft", SERVED_THEN_DROPPED));
    }
    harness.plan(SessionPlan::done("hello, world"));
    work_until_done(&harness, unit);
    assert_waited(&claimed_at(&harness, unit), &[1, 2, 1, 1, 1]);
    assert_eq!(counted(&harness, unit, 6), 1, "only the last session");
}

#[test]
fn a_session_that_printed_a_provider_failure_and_ended_in_its_own_error_costs_its_attempt() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    for (attempt, printed) in [(1, ITS_OWN_ERROR), (2, PRINTED_A_REFUSED_SIGN_IN)] {
        harness.plan(ended_by_the_limit("half a draft", printed));
        work(&harness, &harness.worker, Mode::Once);
        assert_eq!(counted(&harness, unit, attempt), attempt, "{printed}");
    }
    let usage = lane::read_usage(&usage_path(&harness));
    assert_eq!(usage.outage, None);
    assert_eq!(usage.pause(harness.clock.now(), 8), None);
}

#[test]
fn an_outage_of_one_provider_leaves_a_lane_on_the_other_claiming() {
    let harness = Harness::new();
    let codex = Codex::new("test");
    let first = add(&harness, "first");
    harness.plan(ended_by_the_limit("half a draft", OVERLOADED));
    let settled = work(&harness, &harness.worker, Mode::Once);
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.starts_with(lane::PROVIDER_OUTAGE_ENDED)),
        "{settled:?}"
    );
    assert!(work(&harness, &harness.worker, Mode::Once).is_empty());
    harness.plan(SessionPlan::done("hello, world"));
    assert_eq!(work(&harness, &codex, Mode::Once).len(), 1);
    let (found, _) = Tracker::new(&mut harness.store()).show(first).unwrap();
    assert_eq!(found.state, State::Done);
    let claude = lane::read_usage(&usage_path(&harness));
    assert_eq!(
        claude.outage.unwrap().in_a_row,
        1,
        "a session Codex served says nothing about Claude"
    );
}

#[test]
fn a_codex_turn_failed_at_capacity_costs_no_attempt_and_pauses_only_codex() {
    let harness = Harness::new();
    let codex = Codex::new("test");
    let unit = add(&harness, "greet");
    harness.plan(ended_by_the_limit("half a draft", CODEX_AT_CAPACITY));
    work(&harness, &codex, Mode::Once);
    assert_eq!(counted(&harness, unit, 1), 0);
    let file = usage_path(&harness);
    assert_eq!(lane::read_usage(&file).outage, None);
    let kept = lane::read_usage(&Plan::Codex.file(&file)).outage.unwrap();
    assert_eq!(kept.until, kept.at + SignedDuration::from_mins(1));
    assert!(work(&harness, &codex, Mode::Once).is_empty());
}

struct AnotherLaneFailedMeanwhile<'a> {
    inner: &'a ClaudeCode,
    harness: &'a Harness,
    ago: SignedDuration,
}

impl Worker for AnotherLaneFailedMeanwhile<'_> {
    fn plan(&self) -> Option<Plan> {
        self.inner.plan()
    }

    fn command(&self, prompt: &str, env: &SessionEnv) -> Result<Vec<String>, String> {
        self.inner.command(prompt, env)
    }

    fn read(&self, output: &Path) -> Transcript {
        let now = self.harness.clock.now();
        let failed = now - self.ago;
        let ran = SessionRan {
            launched_at: failed,
            ended_at: failed,
            was_served: false,
        };
        lane::take_outage(&usage_path(self.harness), "another lane's", ran, now).unwrap();
        self.inner.read(output)
    }
}

#[test]
fn sessions_of_several_lanes_that_fail_in_one_outage_wait_as_one() {
    for (failed_before, waits_from_its_own_end) in [(1, false), (59, false), (70, true)] {
        let harness = Harness::new();
        add(&harness, "greet");
        let mut plan = ended_by_the_limit("half a draft", OVERLOADED);
        plan.then = vec![
            Observed::Running {
                pid: 1,
                memory_in_use: None
            };
            100
        ];
        plan.then.push(exited(1));
        harness.plan(plan);
        let worker = AnotherLaneFailedMeanwhile {
            inner: &harness.worker,
            harness: &harness,
            ago: SignedDuration::from_secs(failed_before),
        };
        assert_eq!(work(&harness, &worker, Mode::Once).len(), 1);
        let outage = lane::read_usage(&usage_path(&harness)).outage.unwrap();
        assert_eq!(outage.in_a_row, 1, "{failed_before} s before: {outage:?}");
        assert_eq!(outage.until, outage.at + SignedDuration::from_mins(1));
        assert_eq!(
            outage.why.contains("Overloaded"),
            waits_from_its_own_end,
            "{failed_before} s before: {outage:?}"
        );
    }
}

fn session_then_review(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let candidate = match outcome_of(cx.session(&workspace, &ask(&unit.body))?) {
        Ok(outcome) => return Ok(outcome),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    let review = ReviewAsk {
        prompt: String::from("Review the greeting change against its unit."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    };
    Ok(match cx.review(&workspace, &candidate, &review)? {
        Reviewed::Pass { report } => Outcome::Finished { note: report },
        Reviewed::Fix { findings } => Outcome::Cant { why: findings },
        Reviewed::AnotherApproach { why } | Reviewed::NoVerdict { why } => Outcome::Cant { why },
    })
}

#[test]
fn a_reviewer_the_provider_could_not_serve_costs_no_attempt_and_pauses_the_lane() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(ended_by_the_limit("", OVERLOADED));
    let settled = work_with(&harness, &harness.worker, Mode::Once, session_then_review);
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.starts_with(lane::PROVIDER_OUTAGE_ENDED)),
        "{settled:?}"
    );
    let (found, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Queued, 1));
    assert_eq!(moves.last().unwrap().cause, Cause::ProviderUnreachable);
    assert_eq!(counted(&harness, unit, 1), 0);
    assert!(work(&harness, &harness.worker, Mode::Once).is_empty());
}

fn looks_before_it_lands(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
) -> Vec<lane::Landing> {
    entries
        .iter()
        .map(|entry| {
            desk.land(entry, |cx| {
                let workspace = cx.workspace_to_land()?;
                let said = cx.session(&workspace, &ask("Look the work over."))?;
                Ok(Err(lane::Refusal::Conflict {
                    onto: format!("{said:?}"),
                }))
            })
        })
        .collect()
}

#[test]
fn a_lander_session_the_provider_could_not_serve_is_put_back_with_nothing_counted() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    harness.check_ends("suite", vec![exited(0)]);
    harness.plan(SessionPlan::done("hello, world"));
    work_with(
        &harness,
        &harness.worker,
        Mode::Once,
        support::fix_and_hand_off,
    );
    harness.plan(ended_by_the_limit("half a look", OVERLOADED));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.usage_file = Some(usage_path(&harness));
    let mut land = || {
        lane::land_queue(
            &mut setup,
            looks_before_it_lands,
            &lane::LanderOf::Branch,
            Mode::Once,
        )
        .unwrap()
    };
    let settled = land();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0].outcome_name(), "put_back", "{settled:?}");
    assert!(land().is_empty(), "the lander takes nothing while it waits");
    let mut store = harness.store();
    let tracker = Tracker::new(&mut store);
    let (kept, moves) = tracker.show(unit).unwrap();
    assert_eq!((kept.state, kept.refusals), (State::ReadyToLand, 0));
    assert_eq!(moves.last().unwrap().cause, Cause::ProviderUnreachable);
    let candidate = tracker.candidates(unit).unwrap().pop().unwrap();
    assert_eq!((candidate.put_backs, candidate.refusal), (0, None));
}

const RECONNECTING: &str = r#"{"type":"error","message":"Reconnecting... waiting for network (Connection failed: error sending request)"}"#;
const TURN_STARTED: &str = r#"{"type":"turn.started"}"#;
const SAID_SOMETHING: &str =
    r#"{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"back at it"}}"#;
const PRINTED_THE_SAME_WORDS: &str = r#"{"type":"item.completed","item":{"id":"1","type":"command_execution","command":"cat log","aggregated_output":"{\"type\":\"error\",\"message\":\"Reconnecting... waiting for network\"}\nReconnecting... waiting for network"}}"#;
const ENDED_AS_UNREACHABLE: &str = "it did nothing but reconnect to its provider for 5m";

fn running() -> Observed {
    Observed::Running {
        pid: 4,
        memory_in_use: None,
    }
}

fn codex_that_prints(at_minute: fn(i64) -> Option<&'static str>, ends_at: i64) -> Arc<Harness> {
    let harness = Arc::new(Harness::new());
    harness.plan(SessionPlan {
        output: Some(format!("{TURN_STARTED}\n")),
        ..SessionPlan::ends(vec![running()])
    });
    harness.os.on_stop(|_| Some(Observed::Absent));
    let hooked = Arc::downgrade(&harness);
    let start = harness.clock.now();
    let printed_to = std::sync::atomic::AtomicI64::new(0);
    harness.clock.on_sleep(move |now| {
        let Some(harness) = hooked.upgrade() else {
            return;
        };
        let Some(session) = starts_of(&harness, "codex").pop() else {
            return;
        };
        let minute = now.duration_since(start).as_mins();
        let from = printed_to.swap(minute, std::sync::atomic::Ordering::SeqCst);
        let mut output = std::fs::OpenOptions::new()
            .append(true)
            .open(&session.output)
            .unwrap();
        for line in (from + 1..=minute).filter_map(at_minute) {
            writeln!(output, "{line}").unwrap();
        }
        if minute >= ends_at {
            harness.os.set(&session.name, exited(1));
        }
    });
    harness
}

fn codex_outage(harness: &Harness) -> Option<lane::Outage> {
    lane::read_usage(&Plan::Codex.file(&usage_path(harness))).outage
}

fn stop_notes(harness: &Harness) -> Vec<String> {
    harness
        .sql()
        .prepare("SELECT note FROM transition WHERE machine = 'job' AND event = 'stop'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn a_codex_session_that_only_reconnects_for_five_minutes_is_ended_as_an_outage() {
    let harness = codex_that_prints(|_| Some(RECONNECTING), 60);
    let unit = add(&harness, "greet");
    let start = harness.clock.now();
    let codex = Codex::new("test");
    let settled = work(&harness, &codex, Mode::Once);
    let ran = harness.clock.now().duration_since(start).as_mins();
    assert!((5..=7).contains(&ran), "ended after {ran} minutes");
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.starts_with(lane::PROVIDER_OUTAGE_ENDED)),
        "{settled:?}"
    );
    assert_eq!(stop_notes(&harness), [ENDED_AS_UNREACHABLE]);
    assert_eq!(counted(&harness, unit, 1), 0);
    let outage = codex_outage(&harness).unwrap();
    assert!(outage.why.contains("waiting for network"), "{outage:?}");
    assert_eq!(lane::read_usage(&usage_path(&harness)).outage, None);
    assert!(work(&harness, &codex, Mode::Once).is_empty());
}

#[test]
fn a_codex_session_that_carries_on_or_only_printed_the_words_is_left_alone() {
    let carries_on: fn(i64) -> Option<&'static str> = |minute| {
        Some(match minute % 5 {
            0 => SAID_SOMETHING,
            _ => RECONNECTING,
        })
    };
    let thinks_between_two_drops: fn(i64) -> Option<&'static str> =
        |minute| matches!(minute, 1 | 2 | 8 | 9).then_some(RECONNECTING);
    let printed_by_a_command: fn(i64) -> Option<&'static str> = |_| Some(PRINTED_THE_SAME_WORDS);
    for (prints, why) in [
        (carries_on, "it said something every five minutes"),
        (
            thinks_between_two_drops,
            "it got through and thought for six minutes",
        ),
        (printed_by_a_command, "only its command printed the words"),
    ] {
        let harness = codex_that_prints(prints, 9);
        let unit = add(&harness, "greet");
        work(&harness, &Codex::new("test"), Mode::Once);
        assert_eq!(stop_notes(&harness), Vec::<String>::new(), "{why}");
        assert_eq!(codex_outage(&harness), None, "{why}");
        assert_eq!(counted(&harness, unit, 1), 1, "{why}");
    }
}

#[test]
fn a_lane_that_dies_after_ending_a_reconnecting_session_still_counts_it_as_an_outage() {
    quiet_crashes();
    let harness = codex_that_prints(|_| Some(RECONNECTING), 60);
    let unit = add(&harness, "greet");
    let codex = Codex::new("test");
    harness
        .os
        .on_stop(|_| std::panic::panic_any(support::CRASH));
    assert!(catch_unwind(AssertUnwindSafe(|| work(&harness, &codex, Mode::Once))).is_err());
    assert_eq!(stop_notes(&harness), [ENDED_AS_UNREACHABLE]);
    let session = starts_of(&harness, "codex").pop().unwrap();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.os.set(&session.name, Observed::Absent);
    work(&harness, &codex, Mode::Once);
    assert_eq!(counted(&harness, unit, 1), 0);
    assert!(codex_outage(&harness).is_some());
    assert_eq!(starts_of(&harness, "codex").len(), 1);
}

fn two_lanes_try_once(harness: &Harness) {
    std::thread::scope(|scope| {
        for lane in 1..=2 {
            scope.spawn(move || {
                let mut store = harness.store();
                let mut setup = harness.setup(&mut store, &harness.worker);
                setup.settings.holder = format!("lane-{lane}");
                setup.settings.usage_file = Some(usage_path(harness));
                let programs = Programs::new().with("unit", one_session);
                lane::work(&mut setup, &programs, Mode::Once).unwrap();
            });
        }
    });
}

fn units_in(harness: &Harness, state: State) -> usize {
    let mut store = harness.store();
    Tracker::new(&mut store).list(Some(state)).unwrap().len()
}

#[test]
fn two_lanes_not_signed_in_leave_no_unit_stuck_and_work_all_three_once_served_again() {
    let harness = Harness::new();
    for n in 0..3 {
        add(&harness, &format!("greet {n}"));
    }
    let served = Arc::new(AtomicBool::new(false));
    let signed_in = served.clone();
    harness.sessions_know_their_unit(move |unit, _| {
        if signed_in.load(Ordering::SeqCst) {
            SessionPlan::done(&format!("hello, {unit}"))
        } else {
            ended_by_the_limit("half a draft", NOT_SIGNED_IN)
        }
    });
    let began = harness.clock.now();
    while harness.clock.now() < began + SignedDuration::from_mins(60) {
        two_lanes_try_once(&harness);
    }
    assert_eq!(units_in(&harness, State::Stuck), 0);
    assert_eq!(units_in(&harness, State::Queued), 3);
    let refused = lane::read_usage(&usage_path(&harness))
        .outage
        .unwrap()
        .sign_in
        .unwrap();
    assert!(refused.why.contains("this login reached its time limit"));
    let news = tracker::news(
        harness.store().sql().unwrap(),
        tracker::Cursor::START,
        harness.clock.now() + SignedDuration::from_mins(1),
        lane::USAGE_LIMIT_ENDED,
    )
    .unwrap();
    let [told] = news.items.as_slice() else {
        panic!("one refusal is one item: {:?}", news.items);
    };
    assert_eq!(told.kind, tracker::NewsKind::SignInRefused);
    for part in [
        "claude: ",
        "sign-in",
        "cannot be renewed",
        "claude auth login",
    ] {
        assert!(told.says.contains(part), "{part}: {}", told.says);
    }

    served.store(true, Ordering::SeqCst);
    let served_at = harness.clock.now();
    while units_in(&harness, State::Done) == 0 {
        two_lanes_try_once(&harness);
    }
    assert!(harness.clock.now() < served_at + SignedDuration::from_mins(45));
    for _ in 0..1000 {
        if units_in(&harness, State::Done) == 3 {
            break;
        }
        two_lanes_try_once(&harness);
    }
    assert_eq!(units_in(&harness, State::Done), 3);
    assert_eq!(lane::read_usage(&usage_path(&harness)).outage, None);
}
