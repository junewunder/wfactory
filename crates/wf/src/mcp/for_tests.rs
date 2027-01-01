use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{
    Ask, Gh, MustRunTests, OwnerScope, Repo, Run, RunCheck, SessionScope, Submitter, Unanswered,
};
use serde_json::{Value, json};
use tracker::{Unit, UnitId};

use super::{OwnerSession, Served, Server};
use crate::asked_review::{FreshReviewer, Reviewing};
use crate::new_tests::Proving;
use crate::owner_take::Taking;

pub(crate) fn lane_session(submitter: Submitter, may_start: Vec<Run>) -> Served {
    let limit = SignedDuration::from_mins(1);
    let (may_run, read_first) = match submitter {
        Submitter::Review => Default::default(),
        Submitter::Session => (
            vec![gate()],
            vec![serde_json::from_value(json!({"name": "assignment.json", "bytes": 2})).unwrap()],
        ),
    };
    Served::Lane(Box::new(SessionScope {
        submitter,
        may_ask_for_another_approach: false,
        unit: Unit {
            id: UnitId(1),
            title: String::from("a unit"),
            body: String::new(),
            kind: String::from("unit"),
            state: machines::unit::State::Claimed,
            attempt: 1,
            holder: None,
            lease_until: None,
            created_at: Timestamp::UNIX_EPOCH,
            refusals: 0,
            candidate: None,
            starts_from: None,
            payload: Value::Null,
            key: None,
            labels: Vec::new(),
            priority: 0,
            requeued_at_work: false,
        },
        attempt: 1,
        effect: 1,
        session: String::from("a session"),
        ask: Ask {
            prompt: String::new(),
            time_limit: limit,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run,
            may_prove: may_start.clone(),
            may_start,
            read_first,
            worker: None,
            continues: None,
            silent_after: None,
            asks_once_for: Vec::new(),
        },
        workspace: PathBuf::from("/work"),
    }))
}

pub(crate) fn owner_session(takes: bool) -> Served {
    Served::Owner(Box::new(OwnerSession {
        ids: lane::SessionIds::of(|_| None),
        scope: OwnerScope::new(PathBuf::from("/repo"), vec![job()], None).with_checks(vec![gate()]),
        instructions: super::OwnerText::default(),
        taking: takes.then(|| Taking {
            holder: None,
            lease: SignedDuration::from_mins(1),
            max_attempts: 1,
            handover: Arc::default(),
            program: None,
            no_program: None,
            programs_with_lander: Default::default(),
            kinds: Vec::new(),
            repo: Repo::new("/repo"),
            git_limit: Duration::from_secs(1),
            gh: Gh::on(lane::VirtualClock::new(Timestamp::UNIX_EPOCH)),
            held_while_paused: None,
            probes: Vec::new(),
            wishes: None,
        }),
        started: crate::mcp::StartedJobs::default(),
        checks: lane::OwnerChecks::new(),
        repo: Repo::new("/repo"),
        session_lock: None,
        opened: None,
        hands_over_to: takes.then(|| Repo::new("/repo")),
        command_from_any_folder: String::from("f"),
    }))
}

pub(crate) fn gate() -> RunCheck {
    RunCheck {
        name: String::from("gate"),
        command: vec![String::from("true")],
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}

pub(crate) fn job() -> Run {
    Run {
        name: String::from("build"),
        command: vec![String::from("true")],
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

static REVIEWER: LazyLock<FreshReviewer> = LazyLock::new(|| FreshReviewer::new("Look."));
static DEV_SERVERS: LazyLock<Vec<lane::DevServer>> =
    LazyLock::new(|| vec![lane::DevServer::new("web", ["serve"], 1 << 30)]);
static NO_WORKER: lane::Script = lane::Script {
    command: Vec::new(),
};

pub(crate) fn serving<'a>(
    session: Served,
    state_dir: &Path,
    os: &'a test_services::Scripted,
) -> Server<'a> {
    Server {
        gh: Gh::on(lane::VirtualClock::new(Timestamp::UNIX_EPOCH)),
        default_branch: crate::DefaultBranch::default(),
        factory: "f",
        session,
        state_dir: state_dir.to_path_buf(),
        store: crate::commands::open_store(state_dir, Timestamp::UNIX_EPOCH).unwrap(),
        os,
        clock: &crate::SystemClock,
        harness_tools: super::HARNESS_TOOLS,
        tools: &[],
        job_targets: &[],
        job_variables: &[],
        dev_servers: &DEV_SERVERS,
        passed_env: BTreeMap::new(),
        memory_reserve: 0,
        slot_limits: Default::default(),
        machine_file: None,
        stop_timeout: Duration::from_secs(1),
        poll: SignedDuration::from_secs(1),
        room_poll: SignedDuration::from_secs(1),
        max_attempts: 1,
        questions_take_defaults_after: None,
        unanswered: Unanswered::new(),
        prepare: None,
        starting: lane::Starting::of(lane::Repo::new("/repo")),
        instructions_unheard: false,
        reads_github: true,
        copies: lane::FilesCopies::new(),
        moves: None,
        proving: Proving {
            in_owners_sessions: true,
            ..Proving::default()
        },
        reviewing: Some(Reviewing {
            reviewer: &REVIEWER,
            worker: &NO_WORKER,
            submit_command: Vec::new(),
            tools_command: None,
            settings: lane::Settings::new(
                "f",
                Vec::new(),
                os::ThisBuild::Running,
                Gh::on(lane::VirtualClock::new(Timestamp::UNIX_EPOCH)),
            ),
        }),
        panics: super::ToolPanics::default(),
        guards: super::GuardsHere::default(),
        explainers: super::Explainers::default(),
        searches_sessions: None,
        room_waits: None,
        this_call: None,
    }
}

pub(crate) fn every_job_runs() -> test_services::Scripted {
    let os = test_services::Scripted::new();
    os.on_start(|_| {
        vec![os::Observed::Running {
            pid: 9,
            memory_in_use: None,
        }]
    });
    os
}
