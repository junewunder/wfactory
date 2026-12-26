use std::process::ExitCode;

use wf::{Factory, MustRunTests, RunCheck, SignedDuration};

struct KeptForAMonth;

impl facts::Keeping for KeptForAMonth {
    const FIGURES: &'static [facts::Figures] = &[mining::FIGURES];
    const FORGET_AFTER: Option<SignedDuration> = Some(SignedDuration::from_hours(30 * 24));
}

fn main() -> ExitCode {
    let factory =
        facts::register_with::<KeptForAMonth>(Factory::new("facts-factory"), &[recaps::CHECKS])
            .owner_check(gate())
            .tool(facts::find_tool());
    let factory = if std::env::var_os("FACTS_READS_THE_CHECKOUT").is_some() {
        factory.script_tools("./tools/session").reads_wf_toml()
    } else {
        factory
    };
    factory.main(wf::revision!())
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
