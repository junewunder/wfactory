mod compare;

use std::process::ExitCode;

use wf::{Cx, Factory, Outcome, Stop, Unit};

pub const NOTHING_TO_WORK: &str =
    "this factory compares a port with its original, and works no unit yet";

fn main() -> ExitCode {
    let factory = Factory::new("py-to-rs-factory")
        .built_from(
            "examples/py-to-rs-factory/Cargo.toml",
            env!("CARGO_BIN_NAME"),
        )
        .program("unit", works_nothing);
    compare::register(factory).main()
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from(NOTHING_TO_WORK),
    })
}
