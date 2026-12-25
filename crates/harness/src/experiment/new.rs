use experiments::{GUIDANCE, Goal, Targeted};
use mining::{Measured, StateLog};
use wf::Hand;
use wf::anyhow::{Context, Result};
use wf::clap::{self, Args};

use super::link::Link;

#[derive(Args)]
#[command(
    about = "Write the record of a new, open experiment under the next id",
    after_help = GUIDANCE,
    long_about = "Write the record of a new, open experiment under the next id.\n\nThe file starts with the advice below on choosing what to compare, as comments that go once the experiment starts.\n\nWith --from-friction the record names the friction it targets, asks whether one change reduces it, and has its baseline filled in from the whole log: the friction's name, the judged sessions and the units that had it, and the period those sessions ended in, as friction compare takes one. Only what the log holds of lanes and reviewers counts, as in friction compare --sessions lanes, and a session logged twice counts once. The change is left to state. The record is public, and a call or a title can hold a path, so neither is written to it: friction show has them. An experiment on a friction that another already targets must follow from it, by one of --extends, --reproduces, --contradicts and --replaces."
)]
pub struct New {
    #[arg(long, help = "What to call it, on one line")]
    name: String,
    #[arg(
        long,
        required_unless_present = "from_friction",
        conflicts_with = "from_friction",
        help = "What it is to find out"
    )]
    question: Option<String>,
    #[arg(
        long,
        value_name = "FRICTION",
        help = "In place of --question: the friction it is to reduce, by the name friction list gives, such as command:1a2b3c4d"
    )]
    from_friction: Option<String>,
    #[arg(
        long,
        help = "The issue it serves: #12, owner/repo#12 or the issue's GitHub URL"
    )]
    goal: Goal,
    #[command(flatten)]
    link: Link,
}

impl New {
    pub fn run(self, hand: &Hand<'_>) -> Result<()> {
        let measured = self
            .from_friction
            .map(|name| StateLog::open(hand.state_dir())?.measured(&name))
            .transpose()?;
        let question = self
            .question
            .or_else(|| measured.as_ref().map(asks_to_reduce))
            .context("give one of --question and --from-friction")?;
        let records = super::records(hand)?;
        let record = records.create(&experiments::New {
            name: self.name,
            question,
            goal: self.goal,
            parent: self.link.parent(),
            targets: measured.map(|measured| Targeted {
                baseline: measured.to_string(),
                friction: measured.name,
            }),
        })?;
        hand.show(
            &format!(
                "{}\nwrote {}",
                super::line(&record),
                records.path(record.id()).display()
            ),
            &super::as_json(&record)?,
        )
    }
}

fn asks_to_reduce(measured: &Measured) -> String {
    format!("Does one change reduce the friction {}?", measured.name)
}
