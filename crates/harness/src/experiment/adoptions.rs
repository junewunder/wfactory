use experiments::{Adopted, Adoptions, Record, Rewording, Scope};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

use super::look_back::{self, Looks};

#[derive(Args)]
#[command(
    about = "List what was adopted from experiments, each with where it was adopted, the experiments it rests on, what retired it, if anything did, and whether the friction it targeted fell",
    long_about = "List what was adopted from experiments, each with where it was adopted, the experiments it rests on and what retired it, if anything did.\n\nAn adoption that gives the default arm's fingerprints is looked back at for each friction its experiments name: how many of the worker sessions started under each fingerprint had it. The answer is not active yet until a session has started under the later one, and too few sessions until enough were judged on each side. The scheduled function look-back-at-adoptions records the comparison once, when both sides first have enough. A session that made no call, or whose calls cannot all be read, is started and not judged."
)]
pub struct List {}

impl List {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let all = Adoptions::of_checkout(hand.root()?).all()?;
        let looks = look_back::at_each(&all, hand.state_dir())?;
        let human = if all.is_empty() {
            String::from("no adoptions in this checkout: experiment adopt records one")
        } else {
            all.iter()
                .zip(&looks)
                .flat_map(|(adopted, looks)| {
                    std::iter::once(lines(adopted)).chain(looks.iter().flat_map(Looks::lines))
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let json = all
            .iter()
            .zip(&looks)
            .map(|(adopted, looks)| {
                let mut shown = as_json(adopted)?;
                if let Some(looks) = looks {
                    shown["look_backs"] = looks.as_json();
                }
                Ok(shown)
            })
            .collect::<Result<Vec<Value>>>()?;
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
    let issue = adopted
        .adoption
        .issue
        .iter()
        .map(|issue| format!("  issue: {issue}"));
    let rewords = adopted.adoption.rewords.iter().map(rewording);
    let title = adopted.adoption.titled();
    let title = match &adopted.retired_by {
        None => title,
        Some(by) => format!("{title}  retired by {}", by.titled()),
    };
    std::iter::once(title)
        .chain(scope)
        .chain(evidence)
        .chain(issue)
        .chain(rewords)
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

pub fn rewording(rewording: &Rewording) -> String {
    format!("  rewords: {rewording}")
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
