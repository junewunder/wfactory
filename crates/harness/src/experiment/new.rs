use experiments::Goal;
use wf::Hand;
use wf::anyhow::Result;
use wf::clap::{self, Args};

use super::link::Link;

#[derive(Args)]
#[command(about = "Write the record of a new, open experiment under the next id")]
pub struct New {
    #[arg(long, help = "What to call it, on one line")]
    name: String,
    #[arg(long, help = "What it is to find out")]
    question: String,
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
        let records = super::records(hand)?;
        let record = records.create(&experiments::New {
            name: self.name,
            question: self.question,
            goal: self.goal,
            parent: self.link.parent(),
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
