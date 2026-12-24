mod compare;
mod list_functions;
mod record;
mod stale;

use std::process::ExitCode;

use wf::{Cx, Factory, Outcome, Stop, Unit};

pub const NOTHING_TO_WORK: &str = "this factory lists what a Python library does, records an original, compares a port with it and says which recordings are out of date, and works no unit yet";

fn main() -> ExitCode {
    let factory = Factory::new("py-to-rs-factory")
        .built_from(
            "examples/py-to-rs-factory/Cargo.toml",
            env!("CARGO_BIN_NAME"),
        )
        .program("unit", works_nothing);
    let factory = list_functions::register(compare::register(factory));
    stale::register(record::register(factory)).main(wf::revision!())
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from(NOTHING_TO_WORK),
    })
}
