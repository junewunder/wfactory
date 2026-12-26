use std::process::ExitCode;

use wf::{Factory, Hand, MustRunTests, RunCheck, SignedDuration, json};

const WEEK_PAGE: &str = "week-page";

struct KeptForAMonth;

impl facts::Keeping for KeptForAMonth {
    const FORGET_AFTER: Option<SignedDuration> = Some(SignedDuration::from_hours(30 * 24));
    const WEEK: &'static [facts::Section] = &[facts::Section {
        name: "added by the factory",
        tell: earlier_weeks,
    }];
}

fn earlier_weeks(weeks: &facts::Weeks<'_>) -> anyhow::Result<facts::SectionTold> {
    Ok(facts::SectionTold {
        whole: json!({"earlier_weeks": weeks.opened.before.len()}),
        ..facts::SectionTold::default()
    })
}

fn write_the_week_page(hand: &mut Hand<'_>) -> Result<(), String> {
    let page = facts::week_page::<KeptForAMonth, _>(hand).map_err(|why| format!("{why:#}"))?;
    std::fs::write(hand.state_dir().join("week.txt"), page).map_err(|why| why.to_string())
}

fn main() -> ExitCode {
    facts::register_with::<KeptForAMonth>(Factory::new("facts-factory"), &[recaps::CHECKS])
        .owner_check(gate())
        .tool(facts::find_tool())
        .every(
            WEEK_PAGE,
            SignedDuration::from_hours(7 * 24),
            write_the_week_page,
        )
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
