use experiments::{Retired, Retirements, Retires};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

use super::adoptions::{evidence, rewording, scope};

#[derive(Args)]
#[command(
    about = "List what was retired, each with the evidence that it is no longer needed and what would bring it back"
)]
pub struct List {}

impl List {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let all = Retirements::of_checkout(hand.root()?).all()?;
        let human = if all.is_empty() {
            String::from("no retirements in this checkout: experiment retire records one")
        } else {
            all.iter().map(lines).collect::<Vec<_>>().join("\n")
        };
        let json = all.iter().map(as_json).collect::<Result<Vec<Value>>>()?;
        hand.show(&human, &Value::Array(json))
    }
}

pub fn lines(retired: &Retired) -> String {
    let retirement = &retired.retirement;
    let observed = retirement.observed.iter();
    [retirement.titled(), format!("  retires: {}", what(retired))]
        .into_iter()
        .chain(retired.evidence.iter().map(evidence))
        .chain(observed.map(|text| format!("  observed: {text}")))
        .chain([format!("  returns when: {}", retirement.return_when)])
        .chain(retirement.rewords.iter().map(rewording))
        .collect::<Vec<_>>()
        .join("\n")
}

fn what(retired: &Retired) -> String {
    match (&retired.retirement.retires, &retired.adoption) {
        (Retires::Scope(path), _) => scope(path),
        (Retires::Adoption(_), Some(adoption)) => adoption.titled(),
        (Retires::Adoption(id), None) => id.to_string(),
    }
}

pub fn as_json(retired: &Retired) -> Result<Value> {
    let mut shown = serde_json::to_value(&retired.retirement)?;
    shown["title"] = Value::String(retired.retirement.titled());
    shown["evidence"] = retired.evidence.iter().map(super::named).collect();
    if let Some(adoption) = &retired.adoption {
        shown["retires"]["adoption"] = json!({ "id": adoption.id(), "title": adoption.titled() });
    }
    Ok(shown)
}
