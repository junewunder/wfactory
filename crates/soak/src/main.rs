use std::process::ExitCode;
use std::time::Instant;

use anyhow::Context;
use clap::Parser;
use jiff::Timestamp;
use soak::{Clock, Options, Programs};

#[expect(clippy::print_stderr, reason = "the command says why it could not run")]
fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Error: {error:?}");
            ExitCode::FAILURE
        }
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the edge: the rig measures its bound and reads leases on the clock given to it"
)]
fn run() -> anyhow::Result<ExitCode> {
    let options = Options::parse();
    let exe = os::executable()?;
    let built_in = exe
        .parent()
        .context("this program is in no directory to look for the toy's binaries in")?;
    soak::run(
        &Programs::beside(built_in),
        &options,
        Clock {
            elapsing: &Instant::now,
            wall: &Timestamp::now,
        },
        &mut std::io::stdout(),
    )
}
