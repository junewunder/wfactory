use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Gh, JOB_TOOL, Run, SessionIds, VirtualClock};
use os::{JobName, Observed};
use serde_json::{Value, json};
use test_services::{Call, Scripted};

use super::{ASKS_EVERY, Patience, concerns, tell_what_ended};
use crate::commands::open_store;
use crate::hand::{DefaultBranch, Hand};
use crate::hook::{Answer, App, Event, StateDir, Step};
use crate::mcp::for_tests::{every_job_runs, job, owner_session, serving};
use crate::mcp::{Served, Server, ToolsOffered};
use crate::output::Output;

const SESSION: &str = "0193b3c4-builds";
const ANOTHER: &str = "claude-session-0193b3c4-another";
const RAN_FOR: SignedDuration = SignedDuration::from_secs(90);

struct World {
    state: tempfile::TempDir,
    os: Arc<Scripted>,
    clock: VirtualClock,
}

fn runs() -> Vec<Run> {
    ["build", "pages", "types"]
        .map(|name| Run {
            name: name.to_owned(),
            command: vec![format!("make-{name}")],
            ..job()
        })
        .to_vec()
}

fn after_a_call(more: &Value) -> Event {
    let mut input = json!({
        "session_id": SESSION,
        "cwd": "/repo",
        "hook_event_name": "PostToolUse",
        "tool_name": "Read",
        "tool_input": { "file_path": "/repo/a.txt" },
        "tool_response": { "type": "text" },
    });
    for (name, value) in more.as_object().unwrap() {
        input[name] = value.clone();
    }
    Event::read(App::ClaudeCode, input.to_string().as_bytes(), None).unwrap()
}

fn call(server: &mut Server<'_>, tool: &str, arguments: &Value) -> String {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    });
    let mut answer = Vec::new();
    server
        .serve([Ok(request.to_string())].into_iter(), &mut answer)
        .unwrap();
    let answer: Value = serde_json::from_slice(&answer).unwrap();
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

impl World {
    fn new() -> World {
        World {
            state: tempfile::tempdir().unwrap(),
            os: Arc::new(every_job_runs()),
            clock: VirtualClock::new(Timestamp::from_second(1_800_000_000).unwrap()),
        }
    }

    fn state(&self) -> &Path {
        self.state.path()
    }

    fn holder(&self) -> String {
        let store = open_store(self.state(), self.clock.now()).unwrap();
        SessionIds::on_record(store.sql().unwrap(), "claude-code", SESSION)
            .unwrap()
            .holder()
            .unwrap()
    }

    fn server_of(&self, holder: &str) -> Server<'_> {
        let mut session = owner_session(false);
        if let Served::Owner(owner) = &mut session {
            owner.scope.holder = Some(holder.to_owned());
            owner.scope.may_start = runs();
        }
        let mut server = serving(session, self.state(), &self.os);
        server.clock = &self.clock;
        server
    }

    fn starts(&self, server: &mut Server<'_>, name: &str) -> i64 {
        let said = call(server, "start_job", &json!({ "name": name }));
        assert!(said.starts_with("started the job"), "{said}");
        i64::try_from(self.os.starts().len()).unwrap()
    }

    fn unit_of(&self, job: i64) -> JobName {
        self.os.starts()[usize::try_from(job).unwrap() - 1]
            .name
            .clone()
    }

    fn ends(&self, job: i64, code: i32) {
        self.os.set(
            &self.unit_of(job),
            Observed::Ended(os::End {
                how: os::How::Exited { code },
                ended_at: Some(self.clock.now()),
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
        );
    }

    fn asked(&self) -> usize {
        let calls = self.os.calls();
        calls
            .iter()
            .filter(|call| matches!(call, Call::Observe(_)))
            .count()
    }

    fn told_within(&self, left: Option<Duration>) -> String {
        let mut store = open_store(self.state(), self.clock.now()).unwrap();
        let now = || self.clock.now();
        let mut hand = Hand {
            store: &mut store,
            state_dir: self.state(),
            clock: &now,
            root: None,
            gh: Gh::on(VirtualClock::new(self.clock.now())),
            scopes: None,
            owner_checks: Vec::new(),
            checks_by_eye: Vec::new(),
            deciding_files: None,
            issue_queues: Vec::new(),
            starts: Default::default(),
            default_branch: DefaultBranch::default(),
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            runs_checks_with: None,
            offers: ToolsOffered {
                to_owners_sessions: vec![JOB_TOOL],
                ..ToolsOffered::default()
            },
            answer_by: left.map(|left| os::call_began() + left),
            guards: Vec::new(),
            owner_jobs: runs(),
            default_worker: None,
            stack_gates: Vec::new(),
            out: Output::of(false),
        };
        let runner: os::JobRunner = self.os.clone();
        let patience = Patience::within(left);
        let event = after_a_call(&json!({}));
        match tell_what_ended(&event, &mut hand, &runner, &patience).unwrap() {
            Answer::Nothing => String::new(),
            Answer::ForAgent(text) => text,
            other => panic!("{other:?}"),
        }
    }

    fn told(&self) -> String {
        self.told_within(None)
    }
}

#[test]
fn a_job_that_ended_with_nobody_looking_is_told_once_with_how_it_ended_and_for_how_long_it_ran() {
    let world = World::new();
    let mut server = world.server_of(&world.holder());
    let job = world.starts(&mut server, "build");
    world.clock.advance(RAN_FOR);
    world.ends(job, 1);
    let told = world.told();
    assert!(
        told.starts_with(&format!(
            "A job this session started has ended: the job build (job {job}) failed (exit 1), after 1m 30s."
        )),
        "{told}"
    );
    assert_eq!(told.lines().count(), 1, "{told}");
    world.clock.advance(ASKS_EVERY);
    assert_eq!(world.told(), "");
}

#[test]
fn the_job_tool_is_named_while_the_sessions_server_can_show_the_job() {
    let ended = lane::HasEnded {
        job: jobs::JobId(7),
        how: String::from("the job build (job 7) failed."),
        is_shown_by_job_tool: true,
    };
    let of_another_server = lane::HasEnded {
        is_shown_by_job_tool: false,
        ..ended.clone()
    };
    let left = lane::LeftWaiting {
        unit: tracker::UnitId(3),
        title: String::from("mend it"),
        name: String::from("build"),
        job: ended.job,
        still_runs_since: None,
    };
    let shown = " Call job with id 7 to see how its output ends.";
    assert!(super::line_on(&ended, &[], true).ends_with(shown));
    for line in [
        super::line_on(&ended, &[], false),
        super::line_on(&of_another_server, &[], true),
    ] {
        assert!(line.ends_with("(job 7) failed."), "{line}");
    }
    let to_take = super::line_on(&of_another_server, &[left], true);
    assert!(to_take.contains("call take with unit 3"), "{to_take}");
}

#[test]
fn an_ending_the_session_read_with_the_job_tool_is_not_told() {
    let world = World::new();
    let mut server = world.server_of(&world.holder());
    let job = world.starts(&mut server, "build");
    world.ends(job, 0);
    let read = call(&mut server, "job", &json!({ "id": job, "wait_seconds": 0 }));
    assert!(read.contains("succeeded (exit 0)"), "{read}");
    assert_eq!(world.told(), "");
}

#[test]
fn an_ending_the_session_read_with_run_check_is_not_told() {
    let world = World::new();
    let mut server = world.server_of(&world.holder());
    let check = json!({ "check": "gate", "wait_seconds": 0 });
    call(&mut server, "run_check", &check);
    world.ends(1, 1);
    let read = call(&mut server, "run_check", &check);
    assert!(read.contains("exit 1"), "{read}");
    assert_eq!(world.told(), "");
}

#[test]
fn a_job_of_another_session_is_neither_told_nor_asked_about() {
    let world = World::new();
    let job = world.starts(&mut world.server_of(ANOTHER), "build");
    world.ends(job, 1);
    let asked = world.asked();
    assert_eq!(world.told(), "");
    assert_eq!(world.asked(), asked);
}

#[test]
fn three_jobs_that_ended_together_give_three_lines_in_one_answer() {
    let world = World::new();
    let mut server = world.server_of(&world.holder());
    let jobs = ["build", "pages", "types"].map(|name| world.starts(&mut server, name));
    for job in jobs {
        world.ends(job, 0);
    }
    let told = world.told();
    let lines: Vec<&str> = told.lines().collect();
    assert_eq!(lines.len(), 3, "{told}");
    for (line, job) in lines.into_iter().zip(jobs) {
        assert!(line.contains(&format!("(job {job}) succeeded")), "{told}");
    }
}

#[test]
fn the_service_manager_is_asked_about_running_jobs_once_in_ten_seconds() {
    let world = World::new();
    let mut server = world.server_of(&world.holder());
    let job = world.starts(&mut server, "build");
    let asked = world.asked();
    assert_eq!(world.told(), "");
    assert_eq!(world.asked(), asked + 1);

    world.ends(job, 1);
    world
        .clock
        .advance(ASKS_EVERY - SignedDuration::from_secs(1));
    for _ in 0..5 {
        assert_eq!(world.told(), "");
    }
    assert_eq!(world.asked(), asked + 1);

    world.clock.advance(SignedDuration::from_secs(1));
    assert!(world.told().contains("failed (exit 1)"));
    assert_eq!(world.asked(), asked + 2);
}

#[test]
fn a_session_that_started_no_job_has_the_service_manager_asked_nothing() {
    let world = World::new();
    assert_eq!(world.told(), "");
    assert_eq!(world.os.calls(), []);
}

#[test]
fn a_manager_that_gives_no_answer_is_left_alone_for_ten_seconds_and_the_ending_is_told_later() {
    let world = World::new();
    let mut server = world.server_of(&world.holder());
    let job = world.starts(&mut server, "build");
    world.ends(job, 1);
    world.os.unreachable("jammed");
    let asked = world.asked();
    assert_eq!(world.told(), "");
    assert_eq!(world.told(), "");
    assert_eq!(world.asked(), asked + 1);
    world.os.reachable();
    world.clock.advance(ASKS_EVERY);
    assert!(world.told().contains("failed (exit 1)"));
}

#[test]
fn an_ending_found_with_no_time_left_to_answer_is_told_at_the_next_call() {
    let world = World::new();
    let mut server = world.server_of(&world.holder());
    let job = world.starts(&mut server, "build");
    world.ends(job, 1);
    let mut store = open_store(world.state(), world.clock.now()).unwrap();
    jobs::Jobs::new(&mut store, &*world.os)
        .observe(jobs::JobId(job), world.clock.now())
        .unwrap();
    assert_eq!(world.told_within(Some(Duration::ZERO)), "");
    assert!(world.told().contains("failed (exit 1)"));
}

#[test]
fn a_stalled_manager_cannot_use_up_the_time_a_hook_has() {
    let limit = Duration::from_millis(500);
    let patience = Patience::within(Some(limit));
    let one_job = patience.reads.total();
    let last_asked_with = patience.asks_while_left;
    assert!(patience.has_time_for_a_job(Some(limit)));
    assert!(!patience.has_time_for_a_job(Some(last_asked_with)));
    assert!(last_asked_with > one_job);
}

#[test]
fn a_lanes_session_a_subagent_and_a_state_with_no_database_are_not_concerned() {
    let world = World::new();
    let state_dir = StateDir::given_as(Some(world.state()));
    let event = after_a_call(&json!({}));
    assert!(!concerns(&event, &state_dir));
    world.holder();
    assert!(concerns(&event, &state_dir));
    let of_a_lane = Event {
        step: Some(Step {
            unit: tracker::UnitId(1),
            attempt: 1,
            effect: 1,
        }),
        ..event
    };
    assert!(!concerns(&of_a_lane, &state_dir));
    let of_a_subagent = after_a_call(&json!({ "agent_id": "a1" }));
    assert!(of_a_subagent.subagent.is_some());
    assert!(!concerns(&of_a_subagent, &state_dir));
}
