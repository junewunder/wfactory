use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;

use guards::heavy::{self, Heavy};
use os::{HeldFolder, JobName, JobRunner, JobSpec, Observed};
use test_services::Scripted;
use wf::hook::Limits;
use wf::{
    Cx, DevServer, Factory, JobVariables, Outcome, ReadyWhen, Run, Script, SignedDuration, Stop,
    Unit,
};

const STARTS_ENV: &str = "WF_TEST_STARTS";
const PROCESS_OF_A_JOB_ENV: &str = "WF_TEST_PROCESS_OF_A_JOB";
const JOBS_ENDED_ENV: &str = "WF_TEST_JOBS_ENDED";
const SUPERVISES_ENV: &str = "WF_TEST_SUPERVISES_ITS_JOBS";
const HAS_NO_MANAGER_ENV: &str = "WF_TEST_HAS_NO_MANAGER";
const ASKS_THE_SERVICE_MANAGER_ENV: &str = "WF_TEST_ASKS_THE_SERVICE_MANAGER";
const ROOM_ONCE_THERE_IS_ENV: &str = "WF_TEST_ROOM_ONCE_THERE_IS";
const GUARD_THAT_ASKS_THE_RUNNER: &str = "killing";
const BUILD_FOLDER: &str = "the-build-folder";
const DEV_SERVER_ENV: &str = "WF_TEST_DEV_SERVER";
const READY_LINE_ENV: &str = "WF_TEST_DEV_SERVER_READY_LINE";
const READY_ADDRESS_ENV: &str = "WF_TEST_DEV_SERVER_READY_ADDRESS";
const READY_WITHIN_SECS_ENV: &str = "WF_TEST_DEV_SERVER_READY_WITHIN_SECS";
const LISTENS_ENV: &str = "WF_TEST_LISTENS_ON";
const DEV_SERVER_PORTS_ENV: &str = "WF_TEST_DEV_SERVER_PORTS";
const SAYS_ITS_VARIABLES: &str =
    r#"echo "${WF_TEST_TOKEN-not set}|${WF_TEST_DISPLAY-not set}|${WF_TEST_OTHER-not set}""#;
const RUNNER: &str = "the runner of this test";

const FAILED: os::End = os::End {
    how: os::How::Exited { code: 1 },
    ended_at: None,
    memory_peak: None,
    cpu_ns: None,
    timed_out: false,
    asleep: None,
};

struct Builds;

impl Heavy for Builds {
    const COMMANDS: &'static [&'static str] = &["cargo build", "cargo test"];
}

fn keep_start(spec: &JobSpec) -> std::io::Result<()> {
    let file = std::env::var_os(STARTS_ENV).ok_or(std::io::ErrorKind::NotFound)?;
    let mut starts = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    writeln!(starts, "{} {}", spec.name, spec.command.join(" "))
}

fn go_on_with_what_was_started(runner: &Scripted) {
    let kept = std::env::var_os(STARTS_ENV)
        .and_then(|file| std::fs::read_to_string(file).ok())
        .unwrap_or_default();
    let started = kept
        .lines()
        .filter_map(|line| JobName::new(line.split(' ').next()?).ok());
    let process = std::env::var(PROCESS_OF_A_JOB_ENV)
        .ok()
        .and_then(|id| id.parse().ok());
    let have_ended = std::env::var_os(JOBS_ENDED_ENV).is_some();
    for name in started {
        if let Some(process) = process {
            runner.set_job_of_process(process, &name);
        }
        if have_ended {
            runner.set(&name, Observed::Ended(FAILED));
            continue;
        }
        runner.set(
            &name,
            Observed::Running {
                pid: std::process::id(),
                memory_in_use: None,
            },
        );
        let waits = HeldFolder {
            folder: BUILD_FOLDER.into(),
            holder: None,
        };
        runner.set_waits_for_folder(&name, Ok(Some(waits)));
    }
}

fn has_memory(runner: &Scripted, bytes: u64) {
    runner.set_available(os::Memory::Known { bytes });
}

fn frees_memory_later(runner: &Arc<Scripted>) {
    let Some(file) = std::env::var_os(ROOM_ONCE_THERE_IS_ENV).map(std::path::PathBuf::from) else {
        return;
    };
    has_memory(runner, 0);
    let runner = runner.clone();
    std::thread::spawn(move || {
        test_services::until("the test to make room", || file.exists());
        has_memory(&runner, 64 << 30);
    });
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from("this factory only starts jobs for its tests"),
    })
}

fn scripted() -> JobRunner {
    let runner = Scripted::called(RUNNER);
    go_on_with_what_was_started(&runner);
    runner.refuse_start(|spec| {
        keep_start(spec)
            .err()
            .map(|error| os::StartError::NotAsked {
                runner: RUNNER,
                name: spec.name.clone(),
                message: format!("{STARTS_ENV} names no file to write: {error}"),
            })
    });
    let runner = Arc::new(runner);
    frees_memory_later(&runner);
    runner
}

fn dev_server(script: &str) -> DevServer {
    let server = DevServer::new("web", ["sh", "-c", script], 1 << 30);
    let told = |name: &str| std::env::var(name).ok();
    let when = told(READY_LINE_ENV)
        .map(ReadyWhen::LogHas)
        .or_else(|| told(READY_ADDRESS_ENV).map(ReadyWhen::Accepts));
    let server = match when {
        Some(when) => server.ready_when(when),
        None => server,
    };
    let server = match told(READY_WITHIN_SECS_ENV).and_then(|secs| secs.parse().ok()) {
        Some(secs) => server.ready_within(SignedDuration::from_secs(secs)),
        None => server,
    };
    let first = std::env::var(DEV_SERVER_PORTS_ENV)
        .ok()
        .and_then(|first| first.parse().ok());
    match first {
        Some(first) => server.port("PORT", first..=u16::MAX),
        None => server,
    }
}

fn listens_until_stopped(address: &str) -> ExitCode {
    let Ok(listener) = std::net::TcpListener::bind(address) else {
        return ExitCode::FAILURE;
    };
    for _ in listener.incoming() {}
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    if let Ok(address) = std::env::var(LISTENS_ENV) {
        return listens_until_stopped(&address);
    }
    let asks_the_service_manager = std::env::var_os(ASKS_THE_SERVICE_MANAGER_ENV).is_some();
    let runner = if std::env::var_os(SUPERVISES_ENV).is_some() {
        Arc::new(os::Supervised::new())
    } else if std::env::var_os(HAS_NO_MANAGER_ENV).is_some() {
        let runner = Scripted::called(os::SERVICE_MANAGER);
        runner.unreachable("no bus here");
        Arc::new(runner)
    } else {
        scripted()
    };
    if !asks_the_service_manager && os::stand_in_for_the_job_runner(runner).is_err() {
        return ExitCode::FAILURE;
    }
    let limit = SignedDuration::from_mins(1);
    let factory = Factory::new("own-runner").hook_limits(Limits {
        session_starts: limit,
        prompt_sent: limit,
        before_tool: limit,
        after_tool: limit,
        stops: limit,
        session_ends: limit,
    });
    let factory = match std::env::var(DEV_SERVER_ENV) {
        Ok(script) => factory.dev_server(dev_server(&script)),
        Err(_) => factory,
    };
    guards::all()
        .into_iter()
        .filter(|guard| guard.name == GUARD_THAT_ASKS_THE_RUNNER)
        .chain([heavy::guard::<Builds>()])
        .fold(factory, Factory::guard)
        .tells_a_session_when_its_job_ended()
        .worker(Script {
            command: vec![String::from("true")],
        })
        .program("unit", works_nothing)
        .operator_job(Run {
            name: String::from("build"),
            command: vec![String::from("asked-by-the-tool-server")],
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        })
        .operator_job(Run {
            name: String::from("heavy"),
            command: vec![String::from("asked-while-there-was-no-room")],
            time_limit: SignedDuration::from_mins(30),
            memory_max: None,
            memory_needed: Some(1 << 30),
            slots: Vec::new(),
        })
        .operator_job(Run {
            name: String::from("deploy"),
            command: ["sh", "-c", SAYS_ITS_VARIABLES].map(String::from).to_vec(),
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        })
        .job_variables(
            JobVariables::of("deploy")
                .needs(["WF_TEST_TOKEN"])
                .takes(["WF_TEST_DISPLAY"]),
        )
        .checkout_job(Run {
            name: String::from("load"),
            command: vec![String::from("asked-for-the-checkout")],
            time_limit: SignedDuration::from_mins(30),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        })
        .main(wf::revision!())
}
