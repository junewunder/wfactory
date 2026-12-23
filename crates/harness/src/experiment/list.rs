use experiments::replacement;
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value};

#[derive(Args)]
#[command(
    about = "List this checkout's experiments with their status, outcome and goal, and what replaced each"
)]
pub struct List {}

impl List {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let records = super::records(hand)?.all()?;
        let lines: Vec<String> = records
            .iter()
            .map(|record| super::line_with(record, replacement(&records, record.id())))
            .collect();
        let human = if lines.is_empty() {
            String::from("no experiments in this checkout: experiment new starts one")
        } else {
            lines.join("\n")
        };
        let json = records
            .iter()
            .map(|record| super::as_json_with(record, replacement(&records, record.id())))
            .collect::<Result<Vec<Value>>>()?;
        hand.show(&human, &Value::Array(json))
    }
}
