use experiments::{Adopted, Adoptions, Record, Scope};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

#[derive(Args)]
#[command(
    about = "List what was adopted from experiments, each with where it was adopted, the experiments it rests on and what retired it, if anything did"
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
    let scope = adopted
        .adoption
        .scope
        .iter()
        .map(|it| format!("  scope: {}", scope(it)));
    let evidence = adopted.evidence.iter().map(evidence);
    let title = adopted.adoption.titled();
    let title = match &adopted.retired_by {
        None => title,
        Some(by) => format!("{title}  retired by {}", by.titled()),
    };
    std::iter::once(title)
        .chain(scope)
        .chain(evidence)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn scope(scope: &Scope) -> String {
    match &scope.text {
        None => scope.path.clone(),
        Some(text) => {
            let words: Vec<&str> = text.split_whitespace().collect();
            format!("{}  text: {}", scope.path, words.join(" "))
        }
    }
}

pub fn evidence(record: &Record) -> String {
    format!("  evidence: {}  {}", record.title(), record.standing())
}

pub fn as_json(adopted: &Adopted) -> Result<Value> {
    let mut shown = serde_json::to_value(&adopted.adoption)?;
    shown["title"] = Value::String(adopted.adoption.titled());
    shown["evidence"] = adopted.evidence.iter().map(super::named).collect();
    if let Some(by) = &adopted.retired_by {
        shown["retired_by"] = json!({ "id": by.id(), "title": by.titled() });
    }
    Ok(shown)
}
