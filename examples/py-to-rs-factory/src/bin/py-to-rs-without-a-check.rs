use std::process::ExitCode;

use py_to_rs_factory::{CHECK_LEFT_OUT_ENV, CHECKS, port_without};
use wf::{Cx, Outcome, Stop, Unit};

fn main() -> ExitCode {
    py_to_rs_factory::run_factory(
        env!("CARGO_BIN_NAME"),
        port_without_the_check_named_in_the_environment,
        wf::revision!(),
    )
}

fn port_without_the_check_named_in_the_environment(
    cx: &mut Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    let named = std::env::var(CHECK_LEFT_OUT_ENV).unwrap_or_default();
    match CHECKS.iter().find(|check| **check == named) {
        Some(left_out) => port_without(cx, unit, left_out),
        None => Ok(Outcome::Cant {
            why: format!("{CHECK_LEFT_OUT_ENV} is {named:?}: name one of {CHECKS:?}"),
        }),
    }
}
