use experiments::{Adopted, Adoptions, Due, Record, Rewording, Scope};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

use super::look_back::{self, Looks};

#[derive(Args)]
#[command(
    about = "List what was adopted from experiments, each with where it was adopted, the experiments it rests on, what retired it, if anything did, and whether the friction it targeted fell",
    long_about = "List what was adopted from experiments, each with where it was adopted, the experiments it rests on and what retired it, if anything did.\n\nOne is due for review when an experiment it rests on is no longer closed, is replaced by another, or is contradicted by another that is closed as supported. It then says why, and what its adoption said would reopen it. A retired adoption is never due.\n\nAn adoption that gives the default arm's fingerprints is looked back at for each friction its experiments name: how many of the worker sessions started under each fingerprint had it. The answer is not active yet until a session has started under the later one, and too few sessions until enough were judged on each side. From then on it says whether the friction is gone, clearly rarer or neither, by the rule friction compare uses. The scheduled function look-back-at-adoptions records the comparison once, when both sides first have enough. A session that made no call, or whose calls cannot all be read, is started and not judged."
)]
pub struct List {
    #[arg(long, help = "List only the adoptions that are due for review")]
    due: bool,
}

impl List {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let mut listed = Adoptions::of_checkout(hand.root()?).all()?;
        if self.due {
            listed.retain(Adopted::is_due);
        }
        let looks = look_back::at_each(&listed, hand.state_dir())?;
        let human = if listed.is_empty() {
            String::from(if self.due {
                "no adoption in this checkout is due for review"
            } else {
                "no adoptions in this checkout: experiment adopt records one"
            })
        } else {
            listed
                .iter()
                .zip(&looks)
                .flat_map(|(adopted, looks)| {
                    std::iter::once(lines(adopted)).chain(looks.iter().flat_map(Looks::lines))
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let json = listed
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
    let due = adopted.due.iter().map(|due| format!("  due: {due}"));
    let reopen_when = adopted
        .is_due()
        .then(|| format!("  reopen when: {}", adopted.adoption.reopen_when));
    std::iter::once(headline(adopted))
        .chain(scope)
        .chain(evidence)
        .chain(issue)
        .chain(rewords)
        .chain(due)
        .chain(reopen_when)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn headline(adopted: &Adopted) -> String {
    let title = adopted.adoption.titled();
    match &adopted.retired_by {
        Some(by) => format!("{title}  retired by {}", by.titled()),
        None if adopted.is_due() => format!("{title}  due for review"),
        None => title,
    }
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
    with_review(&mut shown, adopted);
    Ok(shown)
}

pub fn named(adopted: &Adopted) -> Value {
    let adoption = &adopted.adoption;
    let mut named = json!({ "id": adoption.id(), "title": adoption.titled() });
    with_review(&mut named, adopted);
    named
}

fn with_review(shown: &mut Value, adopted: &Adopted) {
    if let Some(by) = &adopted.retired_by {
        shown["retired_by"] = json!({ "id": by.id(), "title": by.titled() });
    }
    if adopted.is_due() {
        shown["due"] = adopted.due.iter().map(due_as_json).collect();
    }
}

fn due_as_json(due: &Due) -> Value {
    let mut shown = json!({
        "reason": due.to_string(),
        "evidence": super::named(due.evidence()),
    });
    if let Some(by) = due.by() {
        shown["by"] = super::named(by);
    }
    shown
}
