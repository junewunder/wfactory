use experiments::{Adopted, Adoptions, Record, Scope};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value};

#[derive(Args)]
#[command(
    about = "List what was adopted from experiments, each with where it was adopted and the experiments it rests on"
)]
pub struct List {}

impl List {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let all = Adoptions::of_checkout(hand.root()?).all()?;
        let human = if all.is_empty() {
            String::from("no adoptions in this checkout: experiment adopt records one")
        } else {
            all.iter().map(lines).collect::<Vec<_>>().join("\n")
        };
        let json = all.iter().map(as_json).collect::<Result<Vec<Value>>>()?;
        hand.show(&human, &Value::Array(json))
    }
}

pub fn lines(adopted: &Adopted) -> String {
    let scope = adopted.adoption.scope.iter().map(scope);
    let evidence = adopted.evidence.iter().map(evidence);
    std::iter::once(adopted.adoption.titled())
        .chain(scope)
        .chain(evidence)
        .collect::<Vec<_>>()
        .join("\n")
}

fn scope(scope: &Scope) -> String {
    match &scope.text {
        None => format!("  scope: {}", scope.path),
        Some(text) => {
            let words: Vec<&str> = text.split_whitespace().collect();
            format!("  scope: {}  text: {}", scope.path, words.join(" "))
        }
    }
}

fn evidence(record: &Record) -> String {
    format!("  evidence: {}  {}", record.title(), record.standing())
}

pub fn as_json(adopted: &Adopted) -> Result<Value> {
    let mut shown = serde_json::to_value(&adopted.adoption)?;
    shown["title"] = Value::String(adopted.adoption.titled());
    shown["evidence"] = adopted.evidence.iter().map(super::named).collect();
    Ok(shown)
}
