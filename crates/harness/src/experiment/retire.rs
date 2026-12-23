use experiments::{AdoptionId, Id, NewRetirement, Retirements, Retires, Rewording, Scope};
use wf::Hand;
use wf::anyhow::Result;
use wf::clap::{self, ArgGroup, Args};

#[derive(Args)]
#[command(
    about = "Record that a file, a text in one or an adoption is retired, with the evidence that it is no longer needed and what would bring it back",
    long_about = "Record a retirement, as a file of its own under experiments/retirements/. Take out what it retires first: a path must be gone, and a text, or each text an adoption put in a file, must have left its file. Nothing checks that it was ever there, so copy the path and the text exactly from before the removal. A retired adoption keeps its own file. The gate holds the retirement to the same rules from then on.",
    group = ArgGroup::new("retires").required(true).args(["path", "adoption"]),
    group = ArgGroup::new("grounds").required(true).multiple(true).args(["evidence", "observed"])
)]
pub struct Retire {
    #[arg(long, help = "What was retired, on one line")]
    title: String,
    #[arg(
        long,
        help = "The file or directory it retires, or with --text the file that text was in: a path from the repo's root"
    )]
    path: Option<String>,
    #[arg(
        long,
        requires = "path",
        conflicts_with = "adoption",
        allow_hyphen_values = true,
        help = "The exact text it retires from the file at --path"
    )]
    text: Option<String>,
    #[arg(
        long,
        value_name = "ID",
        help = "The adoption it retires, such as A-001"
    )]
    adoption: Option<AdoptionId>,
    #[arg(
        long,
        value_name = "ID",
        help = "An experiment that shows it is no longer needed, such as E-001; repeat for each"
    )]
    evidence: Vec<Id>,
    #[arg(
        long,
        value_name = "TEXT",
        help = "What was observed that shows it is no longer needed, in a sentence"
    )]
    observed: Option<String>,
    #[arg(long, value_name = "TEXT", help = "What would bring it back")]
    return_when: String,
    #[arg(
        long,
        value_name = "TEXT=BEFORE..AFTER",
        help = "If it changes the wording of the ground rules or AGENTS.md: ground-rules or agents-md with that text's fingerprints, as the gate prints them; repeat for each"
    )]
    rewords: Vec<Rewording>,
}

impl Retire {
    pub fn run(self, hand: &Hand<'_>) -> Result<()> {
        let retirements = Retirements::of_checkout(hand.root()?);
        let retires = match self.adoption {
            Some(id) => Retires::Adoption(id),
            None => Retires::Scope(Scope {
                path: self.path.unwrap_or_default(),
                text: self.text,
            }),
        };
        let retired = retirements.retire(&NewRetirement {
            title: self.title,
            retires,
            evidence: self.evidence,
            observed: self.observed,
            return_when: self.return_when,
            rewords: self.rewords,
        })?;
        hand.show(
            &format!(
                "{}\nwrote {}",
                super::retirements::lines(&retired),
                retirements.path(retired.retirement.id()).display()
            ),
            &super::retirements::as_json(&retired)?,
        )
    }
}
