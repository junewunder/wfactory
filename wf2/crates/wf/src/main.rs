#![deny(clippy::print_stdout, clippy::print_stderr)]

mod cli;
mod commands;
mod job;
mod logging;
mod output;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::Cli;
use crate::output::Output;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(error) => {
            output::error(&error);
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let state_dir = logging::resolve_state_dir(cli.global.state_dir.as_deref())?;
    let now = now();
    let invocation = uuid_v7(now).to_string();
    let _log = logging::init(&state_dir, cli.global.verbosity(), &invocation)?;
    let span = tracing::info_span!("cmd", command = cli.command.name());
    let result = span.in_scope(|| {
        let out = Output {
            json: cli.global.json,
        };
        let result = commands::execute(&cli.command, &state_dir, &clock_after(now), out);
        match &result {
            Ok(code) => {
                tracing::debug!(name: "cmd.end", ok = true, exit = format!("{code:?}"), "cmd.end");
            }
            Err(error) => {
                tracing::debug!(name: "cmd.end", ok = false, error = format!("{error:#}"), "cmd.end");
            }
        }
        result
    });
    drop(span);
    result
}

#[expect(
    clippy::disallowed_methods,
    reason = "the binary is the edge: it reads the clock and passes the time to everything that needs it"
)]
fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

fn clock_after(first: jiff::Timestamp) -> impl Fn() -> jiff::Timestamp {
    let read = std::cell::Cell::new(false);
    move || {
        if read.replace(true) { now() } else { first }
    }
}

pub fn uuid_v7(now: jiff::Timestamp) -> uuid::Uuid {
    let seconds = u64::try_from(now.as_second()).unwrap_or(0);
    let nanos = u32::try_from(now.subsec_nanosecond()).unwrap_or(0);
    uuid::Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, seconds, nanos))
}
