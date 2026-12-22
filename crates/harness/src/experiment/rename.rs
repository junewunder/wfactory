use experiments::Id;
use wf::Hand;
use wf::anyhow::Result;
use wf::clap::{self, Args};

#[derive(Args)]
#[command(
    about = "Give an experiment another name; its id, its file and every name it had stay",
    long_about = "Give an experiment another name; its id, its file and every name it had stay, so experiment find still finds it by the old ones. A name another experiment has or had is refused."
)]
pub struct Rename {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
    #[arg(help = "What to call it from now on, on one line")]
    name: String,
}

impl Rename {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let record = super::records(hand)?.rename(self.id, &self.name)?;
        hand.show(&super::line(&record), &super::as_json(&record)?)
    }
}
