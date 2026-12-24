mod answered;
mod committed;
mod compare;
mod keep_found;
mod land_recordings;
mod list_functions;
mod port;
mod port_library;
mod record;
mod rulings_said;
mod stale;

use std::process::ExitCode;

use wf::{Factory, Script, SignedDuration};

const WORKER_ENV: &str = "PY_TO_RS_FACTORY_WORKER";
const POLL_MS_ENV: &str = "PY_TO_RS_FACTORY_POLL_MS";
const CHECKS_RUN_AGAIN_ENV: &str = "PY_TO_RS_FACTORY_CHECKS_RUN_AGAIN";

fn main() -> ExitCode {
    let factory = Factory::new("py-to-rs-factory")
        .built_from(
            "examples/py-to-rs-factory/Cargo.toml",
            env!("CARGO_BIN_NAME"),
        )
        .program(port::KIND, port::port);
    let factory = list_functions::register(compare::register(keep_found::register(factory)));
    let factory = stale::register(record::register(factory));
    let factory = port_library::register(land_recordings::register(factory));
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
    .main(wf::revision!())
}
