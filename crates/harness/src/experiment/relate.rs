use experiments::Id;
use wf::Hand;
use wf::anyhow::{Context, Result};
use wf::clap::{self, ArgGroup, Args};

use super::link::Link;

#[derive(Args)]
#[command(
    about = "Say which earlier experiment this one follows from and how, in place of what its record says now",
    long_about = "Say which earlier experiment this one follows from and how, in place of what its record says now. An experiment follows from at most one other. Only this experiment's file is written: experiment show and experiment list find a replacement from the record that replaces.",
    group = ArgGroup::new("relation")
        .required(true)
        .args(["extends", "reproduces", "contradicts", "replaces"])
)]
pub struct Relate {
    #[arg(help = "The id of the experiment that follows from the other, such as E-002")]
    id: Id,
    #[command(flatten)]
    link: Link,
}

impl Relate {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let parent = self
            .link
            .parent()
            .context("give one of --extends, --reproduces, --contradicts and --replaces")?;
        let records = super::records(hand)?;
        records.relate(self.id, parent)?;
        let lineage = records.lineage(self.id)?;
        let mut lines = vec![super::line_with(&lineage.record, lineage.replacement())];
        lines.extend(super::show::chain(&lineage));
        hand.show(&lines.join("\n"), &super::show::as_json(&lineage)?)
    }
}
