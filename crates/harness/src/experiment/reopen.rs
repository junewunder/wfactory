use experiments::Id;
use wf::Hand;
use wf::anyhow::Result;
use wf::clap::{self, Args};

#[derive(Args)]
#[command(
    about = "Reopen a closed experiment on new evidence, keeping what its closing said",
    long_about = "Reopen a closed experiment on new evidence, keeping what its closing said. The outcome, findings, uncertainty and next step move to the record's earlier closings together with the evidence, and experiment show prints them after the current state. The design stays as it was and may be changed until experiment start.",
    override_usage = "wfactory experiment reopen <ID> --evidence <TEXT>"
)]
pub struct Reopen {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
    #[arg(
        long,
        value_name = "TEXT",
        default_value = "",
        hide_default_value = true,
        help = "The new evidence that puts its closing in doubt; required and not blank"
    )]
    evidence: String,
}

impl Reopen {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let record = super::records(hand)?.reopen(self.id, &self.evidence)?;
        hand.show(&super::line(&record), &super::as_json(&record)?)
    }
}
