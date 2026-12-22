use experiments::{Design, Id};
use wf::Hand;
use wf::anyhow::Result;
use wf::clap::{self, Args};

#[derive(Args)]
#[command(
    about = "Start an open experiment once its record states its baseline, its one change, its session budget and its stop rule",
    long_about = "Start an open experiment once its record states its baseline, its one change, its session budget and its stop rule. Each flag writes its field to the record, over what the file says; a field the file already states needs no flag. The start also writes a fingerprint of the design to the record: while it is running or closed, a change to its question, baseline, change, friction, cases, session budget, stop rule or arms is refused. A refused start writes nothing."
)]
pub struct Start {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
    #[arg(long, help = "What the change is compared with")]
    baseline: Option<String>,
    #[arg(long, help = "The one thing that differs from the baseline")]
    change: Option<String>,
    #[arg(long, help = "How many sessions it may spend, above zero")]
    session_budget: Option<u32>,
    #[arg(long, help = "When to stop")]
    stop_rule: Option<String>,
    #[arg(
        long = "case",
        value_name = "CASE",
        help = "A case it is tried on; repeat for each. Together they replace the cases in the file"
    )]
    cases: Vec<String>,
    #[arg(
        long,
        help = "For trials under arms: the arm without the change. Needs --changed-arm and --repeats too"
    )]
    baseline_arm: Option<String>,
    #[arg(
        long,
        help = "For trials under arms: the arm with the change. Needs --baseline-arm and --repeats too"
    )]
    changed_arm: Option<String>,
    #[arg(
        long,
        help = "For trials under arms: how often each arm runs each case, above zero. Needs --baseline-arm and --changed-arm too"
    )]
    repeats: Option<u32>,
}

impl Start {
    pub fn run(self, hand: &Hand<'_>) -> Result<()> {
        let record = super::records(hand)?.start(
            self.id,
            Design {
                baseline: self.baseline,
                change: self.change,
                session_budget: self.session_budget,
                stop_rule: self.stop_rule,
                cases: self.cases,
                baseline_arm: self.baseline_arm,
                changed_arm: self.changed_arm,
                repeats: self.repeats,
            },
        )?;
        hand.show(&super::line(&record), &super::as_json(&record)?)
    }
}
