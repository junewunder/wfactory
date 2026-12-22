use experiments::Id;
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value};

const EARLIER: &str = "earlier_closings";
const IN_THE_FIRST_LINE: [&str; 5] = ["title", "id", "name", "status", "goal"];

#[derive(Args)]
#[command(about = "Show everything the record of one experiment holds")]
pub struct Show {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
}

impl Show {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let record = super::records(hand)?.read(self.id)?;
        let json = super::as_json(&record)?;
        let mut lines = vec![super::line(&record)];
        for (key, value) in json.as_object().into_iter().flatten() {
            if key != EARLIER && !IN_THE_FIRST_LINE.contains(&key.as_str()) {
                lines.extend(described(&key.replace('_', " "), value));
            }
        }
        for (nth, earlier) in (1..).zip(json[EARLIER].as_array().into_iter().flatten()) {
            lines.extend(described(&format!("earlier closing {nth}"), earlier));
        }
        hand.show(&lines.join("\n"), &json)
    }
}

fn described(label: &str, value: &Value) -> Vec<String> {
    match value {
        Value::Array(entries) => entries
            .iter()
            .flat_map(|entry| described(label, entry))
            .collect(),
        Value::Object(fields) => fields
            .iter()
            .flat_map(|(key, value)| {
                described(&format!("{label} {}", key.replace('_', " ")), value)
            })
            .collect(),
        Value::String(text) => vec![format!("{label}: {text}")],
        other => vec![format!("{label}: {other}")],
    }
}
