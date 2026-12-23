use experiments::{Found, Record, Records, State, replacement};
use serde::Deserialize;
use wf::{Checkout, SessionTool, ToolFn, Value, json};

const TOOL: &str = "experiments_tried";
const MOST_SHOWN: usize = 5;
const ANSWER_MAX_BYTES: usize = 12_000;
const BETWEEN: &str = "\n\n";
const NO_MATCH: &str = "No experiment in this checkout matches: none has any of these words in a name it has had, its question or a finding. Other words for the subject may still find one.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    about: String,
}

pub fn tool() -> SessionTool {
    SessionTool {
        name: TOOL.into(),
        description: format!(
            "Ask what experiments have already tried about a subject and why each stopped, before you try an idea of your own. Answers from the experiment records in this checkout with at most {MOST_SHOWN}, best match first: each one's question and status, and for a closed one its outcome, findings, uncertainty and next question."
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "about": {
                    "type": "string",
                    "description": "Words for the subject. One word is enough to match a name an experiment has had, its question or a finding, and more matching words rank it higher"
                }
            },
            "required": ["about"],
            "additionalProperties": false
        }),
        call: ToolFn::Anywhere(tried),
    }
}

fn tried(checkout: &Checkout<'_>, arguments: &Value) -> Result<String, String> {
    let asked: Asked =
        serde_path_to_error::deserialize(arguments).map_err(|error| error.to_string())?;
    let records = Records::of_checkout(checkout.root);
    let found = records
        .find(&asked.about)
        .map_err(|error| error.to_string())?;
    let all = records.all().map_err(|error| error.to_string())?;
    Ok(answer(&found, &all))
}

fn answer(found: &[Found], all: &[Record]) -> String {
    if found.is_empty() {
        return NO_MATCH.to_owned();
    }
    let shown = &found[..found.len().min(MOST_SHOWN)];
    let ending = ending(found.len() - shown.len());
    let mut room = ANSWER_MAX_BYTES - ending.len();
    let mut answer = String::new();
    for (Found { record, .. }, still_to_show) in shown.iter().zip((1..=shown.len()).rev()) {
        let share = room / still_to_show - BETWEEN.len();
        let entry = within(share, entry(record, replacement(all, record.id())), record);
        room -= entry.len() + BETWEEN.len();
        answer.push_str(&entry);
        answer.push_str(BETWEEN);
    }
    answer + &ending
}

fn ending(more: usize) -> String {
    let more = match more {
        0 => String::from("No more"),
        more => format!("{more} more"),
    };
    format!(
        "{more} matched. `experiment show` with an id prints one in full, and `experiment find` lists every match."
    )
}

fn entry(record: &Record, replacement: Option<&Record>) -> String {
    let mut lines = vec![record.title(), format!("Question: {}", record.question)];
    if record.status() == State::Closed {
        lines.push(format!("Status: {}", record.status()));
        lines.extend(record.outcome.map(|outcome| format!("Outcome: {outcome}")));
        lines.extend(record.learned.iter().map(|text| format!("Finding: {text}")));
        for (label, text) in [
            ("Uncertain", &record.uncertain),
            ("Next question", &record.next),
        ] {
            lines.extend(text.iter().map(|text| format!("{label}: {text}")));
        }
    } else {
        lines.push(format!("Status: {}, unfinished", record.status()));
        if !record.earlier_closings.is_empty() {
            lines.push(String::from(
                "It was closed before and reopened, which put what it had found in doubt.",
            ));
        }
    }
    lines.extend(replacement.map(|by| format!("Replaced by: {}", by.title())));
    lines
        .iter()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn within(max_bytes: usize, entry: String, record: &Record) -> String {
    if entry.len() <= max_bytes {
        return entry;
    }
    let cut = format!(
        "…\nCut here: `experiment show {}` prints the rest.",
        record.id()
    );
    let kept = entry.floor_char_boundary(max_bytes - cut.len());
    entry[..kept].to_owned() + &cut
}
