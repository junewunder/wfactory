use std::process::ExitCode;

use wf::{Factory, MustRunTests, RunCheck, SignedDuration};

struct KeptForAMonth;

impl facts::Keeping for KeptForAMonth {
    const FORGET_AFTER: Option<SignedDuration> = Some(SignedDuration::from_hours(30 * 24));
}

fn main() -> ExitCode {
    facts::register_with::<KeptForAMonth>(Factory::new("facts-factory"), &[recaps::CHECKS])
        .owner_check(gate())
        .tool(facts::find_tool())
        .main(wf::revision!())
}

fn gate() -> RunCheck {
    RunCheck {
        name: String::from("gate"),
        command: ["make", "gate"].map(String::from).to_vec(),
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}
