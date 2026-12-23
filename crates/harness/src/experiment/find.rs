use experiments::{Found, Matched};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

#[derive(Args)]
#[command(
    about = "Find experiments by words in any name they have had, in their question or in a finding, best match first",
    long_about = "Find experiments by words in any name they have had, in their question or in a finding, ignoring case. One word is enough to match, also inside a longer word if it has three letters or more. A search that is a whole name comes first, then the experiment with the most of the words; a name counts before a former name, then the question, then a finding, and last a finding from before a reopen."
)]
pub struct Find {
    #[arg(required = true, help = "The words to look for")]
    words: Vec<String>,
}

impl Find {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let words = self.words.join(" ");
        let found = super::records(hand)?.find(&words)?;
        let lines: Vec<String> = found.iter().map(line).collect();
        let human = if lines.is_empty() {
            format!(
                "no experiment matches {words:?} by a name it has had, its question or a finding: experiment list shows them all"
            )
        } else {
            lines.join("\n")
        };
        let json = found.iter().map(as_json).collect::<Result<Vec<Value>>>()?;
        hand.show(&human, &Value::Array(json))
    }
}

fn line(found: &Found) -> String {
    let record = &found.record;
    let (label, _) = labels(&found.matched);
    let text: Vec<&str> = found.matched.text().split_whitespace().collect();
    format!(
        "{}  {}  {label}: {}",
        record.title(),
        record.standing(),
        text.join(" ")
    )
}

fn as_json(found: &Found) -> Result<Value> {
    let mut shown = super::as_json(&found.record)?;
    let (_, key) = labels(&found.matched);
    shown["matched"] = json!({ "in": key, "text": found.matched.text() });
    Ok(shown)
}

fn labels(matched: &Matched) -> (&'static str, &'static str) {
    match matched {
        Matched::Name(_) => ("name", "name"),
        Matched::FormerName(_) => ("formerly", "former_names"),
        Matched::Question(_) => ("question", "question"),
        Matched::Finding(_) => ("learned", "learned"),
        Matched::EarlierFinding(_) => ("learned before a reopen", "earlier_closings"),
    }
}
