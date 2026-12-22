use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value};

#[derive(Args)]
#[command(about = "List this checkout's experiments with their status, outcome and goal")]
pub struct List {}

impl List {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let records = super::records(hand)?.all()?;
        let lines: Vec<String> = records.iter().map(super::line).collect();
        let human = if lines.is_empty() {
            String::from("no experiments in this checkout: experiment new starts one")
        } else {
            lines.join("\n")
        };
        let json = records
            .iter()
            .map(super::as_json)
            .collect::<Result<Vec<Value>>>()?;
        hand.show(&human, &Value::Array(json))
    }
}
