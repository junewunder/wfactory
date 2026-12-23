use experiments::{Adoptions, ArmCounts, Id, Lineage, Record, State, Trials, UsageCount};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

use super::adoptions::{headline, named};

const EARLIER: &str = "earlier_closings";
const SHOWN_OTHERWISE: [&str; 13] = [
    "title",
    "id",
    "name",
    "status",
    "goal",
    "trial_counts",
    "sessions_used",
    "usage",
    EARLIER,
    "parent",
    "replaced_by",
    "chain",
    "children",
];

#[derive(Args)]
#[command(
    about = "Show everything the record of one experiment holds, the chain it follows from, what follows from it and the adoptions that rest on it",
    long_about = "Show everything the record of one experiment holds, then what it was closed with before each reopen, oldest first, then the chain it follows from, first ancestor first, then the experiments that follow directly from it, then the adoptions that rest on it, marked when retired or due for review. One that another replaces says so in its first line. Each distinct session id counts once toward the budget. Token totals include what trials reported, with the number of trials that reported no usage. Closed experiments show the counts saved at close. Other experiments use trials in this state directory."
)]
pub struct Show {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
}

impl Show {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let lineage = super::records(hand)?.lineage(self.id)?;
        let trials = Trials::of_state_dir(hand.state_dir());
        let sessions = trials.session_count(&lineage.record)?;
        let usage = if lineage.record.status() == State::Closed {
            lineage.record.usage
        } else {
            Some(UsageCount::of(&trials.of_experiment(self.id)?))
        };
        let json = as_json(&lineage)?;
        let mut lines = vec![super::line_with(&lineage.record, lineage.replacement())];
        for (key, value) in json.as_object().into_iter().flatten() {
            if key == "session_budget" {
                lines.push(format!("session budget: {sessions}"));
            } else if !SHOWN_OTHERWISE.contains(&key.as_str()) {
                lines.extend(described(&key.replace('_', " "), value));
            }
        }
        if lineage.record.status() == State::Closed {
            lines.push(trial_counts(&lineage.record.trial_counts));
        }
        for (nth, earlier) in (1..).zip(json[EARLIER].as_array().into_iter().flatten()) {
            lines.extend(described(&format!("earlier closing {nth}"), earlier));
        }
        let mut json = super::with_sessions(json, sessions);
        if let Some(usage) = usage.filter(|count| count.trials > 0) {
            lines.extend(used(&usage));
            json["usage"] = json!(usage);
        }
        lines.extend(chain(&lineage));
        lines.extend(children(&lineage));
        let adoptions = Adoptions::of_checkout(hand.root()?).resting_on(self.id)?;
        if !adoptions.is_empty() {
            json["adoptions"] = adoptions.iter().map(named).collect();
        }
        lines.extend(
            adoptions
                .iter()
                .map(|adopted| format!("adoption: {}", headline(adopted))),
        );
        hand.show(&lines.join("\n"), &json)
    }
}

fn trial_counts(counts: &[ArmCounts]) -> String {
    if counts.is_empty() {
        return String::from("no trials recorded");
    }
    let mut rows =
        vec![["ARM", "TRIALS", "PASSES", "FAILS", "NO VERDICT", "SESSIONS"].map(String::from)];
    rows.extend(counts.iter().map(|row| {
        [
            row.arm.replace(['\r', '\n'], " "),
            row.trials.to_string(),
            row.passes.to_string(),
            row.fails.to_string(),
            row.no_verdict.to_string(),
            row.sessions.to_string(),
        ]
    }));
    wf::table(&rows)
}

fn used(usage: &UsageCount) -> [String; 2] {
    let known =
        |tokens: Option<u64>| tokens.map_or_else(|| "unknown".to_owned(), |sum| sum.to_string());
    [
        format!(
            "tokens reported: {} in, {} cached, {} out",
            known(usage.reported.input_tokens),
            known(usage.reported.cached_input_tokens),
            known(usage.reported.output_tokens)
        ),
        format!(
            "{} of {} trials reported no usage",
            usage.trials_without_usage, usage.trials
        ),
    ]
}

pub fn chain(lineage: &Lineage) -> Vec<String> {
    let mut above: Option<&Record> = None;
    links(lineage)
        .into_iter()
        .map(|record| {
            let said = linked(record, above);
            above = Some(record);
            format!("chain: {said}")
        })
        .collect()
}

fn children(lineage: &Lineage) -> impl Iterator<Item = String> {
    lineage
        .children
        .iter()
        .map(|child| format!("followed by: {}", linked(child, Some(&lineage.record))))
}

fn links(lineage: &Lineage) -> Vec<&Record> {
    if lineage.ancestors.is_empty() {
        return Vec::new();
    }
    lineage
        .ancestors
        .iter()
        .chain(std::iter::once(&lineage.record))
        .collect()
}

fn linked(record: &Record, above: Option<&Record>) -> String {
    match (&record.parent, above) {
        (Some(parent), Some(above)) => {
            format!("{} {} {}", record.title(), parent.relation, above.title())
        }
        _ => record.title(),
    }
}

pub fn as_json(lineage: &Lineage) -> Result<Value> {
    let mut shown = super::as_json_with(&lineage.record, lineage.replacement())?;
    for (key, records) in [
        ("chain", links(lineage)),
        ("children", lineage.children.iter().collect()),
    ] {
        if !records.is_empty() {
            shown[key] = records.into_iter().map(link_as_json).collect();
        }
    }
    Ok(shown)
}

fn link_as_json(record: &Record) -> Value {
    let mut link = super::named(record);
    if let Some(parent) = &record.parent {
        link["parent"] = json!(parent);
    }
    link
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
