mod compare;
mod list_functions;

use std::process::ExitCode;

use wf::{Cx, Factory, Outcome, Stop, Unit};

const NOTHING_TO_WORK: &str = "this factory lists what a Python library does and compares a port with its original, and works no unit yet";

fn main() -> ExitCode {
    let factory = Factory::new("py-to-rs-factory")
        .built_from(
            "examples/py-to-rs-factory/Cargo.toml",
            env!("CARGO_BIN_NAME"),
        )
        .program("unit", works_nothing);
    list_functions::register(compare::register(factory)).main(wf::revision!())
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from(NOTHING_TO_WORK),
    })
}
