use experiments::{Id, Trials};
use wf::anyhow::{Context, Result};
use wf::clap::{self, Args};
use wf::{Hand, json};

#[derive(Args)]
#[command(
    about = "Draft a finding from the experiment's case-by-case comparison",
    long_about = "Draft a finding from the experiment's case-by-case comparison. Write or replace findings/<ID>.txt under the state directory. The draft gives the counts, with the calls that matched the friction the experiment names under each arm, and recommends whether to keep, revise or discard the change. A comparison of whole arms, or of cost and time, gets the figures alone. When too few cases gave the baseline arm room to do better, the draft says that they were too easy to tell and recommends nothing: such a finding can neither be adopted nor close the experiment as supported or refuted. The experiment record and defaults stay as they are."
)]
pub struct Finding {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
}

impl Finding {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let _span = tracing::info_span!("experiment_finding", experiment = %self.id).entered();
        let record = super::records(hand)?.read(self.id)?;
        let trials = Trials::of_state_dir(hand.state_dir()).of_experiment(self.id)?;
        let finding = record.finding(&trials)?;
        let path = finding.write(hand.state_dir()).with_context(|| {
            format!(
                "cannot write the draft for {} under {}",
                self.id,
                hand.state_dir().display()
            )
        })?;
        let mut shown = json!({
            "title": record.title(),
            "path": path,
            "counts": finding.counts,
            "draft": finding.draft,
        });
        if let Some(recommendation) = finding.recommendation {
            shown["recommendation"] = json!(recommendation);
        }
        if let Some(too_easy) = finding.too_easy {
            shown["too_easy"] = json!(too_easy);
        }
        hand.show(
            &format!("{}wrote {}", finding.draft, path.display()),
            &shown,
        )
    }
}
