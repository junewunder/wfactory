use experiments::{Trials, replacement};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value};

#[derive(Args)]
#[command(
    about = "List this checkout's experiments with their status, outcome, goal, session count and budget, and what replaced each"
)]
pub struct List {}

impl List {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let records = super::records(hand)?.all()?;
        let trials = Trials::of_state_dir(hand.state_dir());
        let mut lines = Vec::new();
        let mut json = Vec::new();
        for record in &records {
            let by = replacement(&records, record.id());
            let sessions = trials.session_count(record)?;
            let line = super::line_with(record, by);
            lines.push(if sessions.budget.is_some() {
                format!("{line}  {sessions}")
            } else {
                line
            });
            let shown = super::as_json_with(record, by)?;
            json.push(super::with_sessions(shown, sessions));
        }
        let human = if lines.is_empty() {
            String::from("no experiments in this checkout: experiment new starts one")
        } else {
            lines.join("\n")
        };
        hand.show(&human, &Value::Array(json))
    }
}
