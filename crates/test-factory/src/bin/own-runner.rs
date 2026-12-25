use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;

use os::JobSpec;
use test_services::Scripted;
use wf::{Cx, Factory, Outcome, Run, SignedDuration, Stop, Unit};

const STARTS_ENV: &str = "WF_TEST_STARTS";
const RUNNER: &str = "the runner of this test";

fn keep_start(spec: &JobSpec) -> std::io::Result<()> {
    let file = std::env::var_os(STARTS_ENV).ok_or(std::io::ErrorKind::NotFound)?;
    let mut starts = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    writeln!(starts, "{}", spec.command.join(" "))
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from("this factory only starts jobs for its tests"),
    })
}

fn main() -> ExitCode {
    let runner = Scripted::called(RUNNER);
    runner.refuse_start(|spec| {
        keep_start(spec)
            .err()
            .map(|error| os::StartError::NotAsked {
                runner: RUNNER,
                name: spec.name.clone(),
                message: format!("{STARTS_ENV} names no file to write: {error}"),
            })
    });
    if os::stand_in_for_the_job_runner(Arc::new(runner)).is_err() {
        return ExitCode::FAILURE;
    }
    Factory::new("own-runner")
        .program("unit", works_nothing)
        .owner_job(Run {
            name: String::from("build"),
            command: vec![String::from("asked-by-the-tool-server")],
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        })
        .main(wf::revision!())
}
