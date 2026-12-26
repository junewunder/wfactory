use std::process::ExitCode;

use wf::{Factory, SignedDuration};

struct KeptForAMonth;

impl facts::Keeping for KeptForAMonth {
    const FORGET_AFTER: Option<SignedDuration> = Some(SignedDuration::from_hours(30 * 24));
}

fn main() -> ExitCode {
    facts::register::<KeptForAMonth>(Factory::new("facts-factory"))
        .tool(facts::find_tool())
        .main(wf::revision!())
}
