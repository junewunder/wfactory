#![deny(clippy::print_stdout, clippy::print_stderr)]

mod cli;
mod commands;
mod logging;
mod output;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::Cli;
use crate::output::Output;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            output::error(&error);
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    let state_dir = logging::resolve_state_dir(cli.global.state_dir.as_deref())?;
    let invocation = uuid::Uuid::now_v7().to_string();
    let _log = logging::init(&state_dir, cli.global.verbosity(), &invocation)?;
    let span = tracing::info_span!("cmd", command = cli.command.name());
    let result = span.in_scope(|| {
        let out = Output {
            json: cli.global.json,
        };
        let now = now();
        let result = commands::execute(&cli.command, &state_dir, now, out);
        match &result {
            Ok(()) => tracing::debug!(name: "cmd.end", ok = true, "cmd.end"),
            Err(error) => {
                tracing::debug!(name: "cmd.end", ok = false, error = format!("{error:#}"), "cmd.end");
            }
        }
        result
    });
    drop(span);
    result
}

fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}
