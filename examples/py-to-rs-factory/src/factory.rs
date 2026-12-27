use std::process::ExitCode;

use wf::{Factory, Program, Revision, Script, SignedDuration};

use crate::{
    compare, keep_found, land_recordings, ledger, list_functions, port, port_again, port_library,
    record, stale, starts_no_program,
};

const WORKER_ENV: &str = "PY_TO_RS_FACTORY_WORKER";
const POLL_MS_ENV: &str = "PY_TO_RS_FACTORY_POLL_MS";
const CHECKS_RUN_AGAIN_ENV: &str = "PY_TO_RS_FACTORY_CHECKS_RUN_AGAIN";

pub fn run_factory(built_as: &str, program: Program, revision: Revision) -> ExitCode {
    let factory = Factory::new("py-to-rs-factory")
        .built_from("examples/py-to-rs-factory/Cargo.toml", built_as)
        .program_with_lander(port::KIND, program);
    let factory = list_functions::register(compare::register(keep_found::register(factory)));
    let factory = starts_no_program::register(stale::register(record::register(factory)));
    let factory = ledger::register(factory);
    let factory = port_library::register(land_recordings::register(factory));
    let factory = port_again::register(factory);
    let factory = match std::env::var(WORKER_ENV) {
        Ok(command) => factory.env(WORKER_ENV, &command).worker(Script {
            command: vec![command],
        }),
        Err(_) => factory,
    };
    let factory = match std::env::var(POLL_MS_ENV).map(|ms| ms.parse()) {
        Ok(Ok(ms)) => factory
            .looks_at_jobs_every(SignedDuration::from_millis(ms))
            .env(POLL_MS_ENV, &ms.to_string()),
        _ => factory,
    };
    match std::env::var(CHECKS_RUN_AGAIN_ENV).map(|times| times.parse()) {
        Ok(Ok(times)) => factory
            .checks_run_again(times)
            .env(CHECKS_RUN_AGAIN_ENV, &times.to_string()),
        _ => factory,
    }
    .main(revision)
}
