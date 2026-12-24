use experiments::{Closing, Id, Outcome, Trials};
use wf::Hand;
use wf::anyhow::Result;
use wf::clap::{self, Args};

#[derive(Args)]
#[command(
    about = "Close an open or running experiment with its outcome, what was learned, what stays uncertain and what comes next",
    override_usage = "wfactory experiment close <ID> --outcome <OUTCOME> --learned <FINDING> [--learned <FINDING>]... --uncertain <TEXT> --next <TEXT>",
    after_help = "All four flags are required and none may be blank. When nothing is uncertain or nothing follows, say so in words.\n\nAn experiment whose cases were too easy to tell its arms apart, as experiment compare says, closes only as inconclusive or abandoned.\n\nClosing saves each arm's trial, verdict and session counts in the record. The trials stay in the state directory."
)]
pub struct Close {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
    #[arg(
        long,
        default_value = "",
        hide_default_value = true,
        help = format!("How it came out: one of {}", Outcome::choices())
    )]
    outcome: String,
    #[arg(
        long,
        value_name = "FINDING",
        help = "One finding, on one line; repeat the flag for each"
    )]
    learned: Vec<String>,
    #[arg(
        long,
        value_name = "TEXT",
        default_value = "",
        hide_default_value = true,
        help = "What it leaves uncertain"
    )]
    uncertain: String,
    #[arg(
        long,
        value_name = "TEXT",
        default_value = "",
        hide_default_value = true,
        help = "What comes next, such as the question to ask now"
    )]
    next: String,
}

impl Close {
    pub fn run(self, hand: &Hand<'_>) -> Result<()> {
        let trials = Trials::of_state_dir(hand.state_dir()).of_experiment(self.id)?;
        let record = super::records(hand)?.close(
            self.id,
            &Closing {
                outcome: self.outcome,
                learned: self.learned,
                uncertain: self.uncertain,
                next: self.next,
            },
            &trials,
        )?;
        hand.show(&super::line(&record), &super::as_json(&record)?)
    }
}
