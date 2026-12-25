use std::process::ExitCode;

use wf::{ClaudeCode, Cx, Factory, Outcome, Script, Stop, Unit};

#[allow(clippy::print_stderr)]
fn main() -> ExitCode {
    let does = std::env::var(toy::VARIANT_ENV).unwrap_or_default();
    let worker = std::env::var(toy::VARIANT_WORKER_ENV).ok();
    if does == toy::NEEDS_THE_WORKER && worker.is_none() {
        eprintln!("error: {} is not set", toy::VARIANT_WORKER_ENV);
        return ExitCode::FAILURE;
    }
    let factory = Factory::new("toy")
        .env(toy::VARIANT_ENV, &does)
        .program("unit", finish);
    let factory = match &worker {
        Some(worker) if does == toy::PASSES_THE_WORKER => {
            factory.env(toy::VARIANT_WORKER_ENV, worker)
        }
        _ => factory,
    };
    match worker.filter(|worker| !worker.is_empty()) {
        Some(worker) => factory.worker(Script {
            command: vec![worker],
        }),
        None => factory.worker(ClaudeCode::new("haiku")),
    }
    .main(wf::revision!())
}

fn finish(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: String::from("nothing to do"),
    })
}
