use std::collections::{BTreeMap, HashMap};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::calls::StateLog;
use crate::friction::{Kind, MAX_EXAMPLES, name_of};
use crate::judged::session_in_words;

#[derive(Deserialize)]
#[serde(tag = "gathered", rename_all = "snake_case")]
enum Gather {
    Content { content: String },
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum GatherProblem {
    Empty { bytes: usize },
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GatherUnit {
    pub unit: i64,
    pub unit_title: Option<String>,
    #[serde(flatten)]
    pub result: GatherProblem,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmptyInput {
    pub kind: Kind,
    pub name: String,
    pub title: String,
    pub gathers_examined: usize,
    pub empty: usize,
    pub failed: usize,
    pub units: Vec<GatherUnit>,
}

fn is_empty(content: &str) -> bool {
    let text = content.trim();
    text.is_empty()
        || match serde_json::from_str(text) {
            Ok(Value::Null) => true,
            Ok(Value::String(string)) => string.is_empty(),
            Ok(Value::Object(object)) => object.is_empty(),
            Ok(Value::Array(array)) => array.is_empty(),
            _ => false,
        }
}

impl StateLog {
    pub(crate) fn empty_inputs(
        &self,
        since_micros: Option<i64>,
        unit_titles: &HashMap<i64, String>,
    ) -> anyhow::Result<Vec<EmptyInput>> {
        let since = since_micros.unwrap_or(i64::MIN);
        let gathers = self.reader.query(&format!(
            "SELECT unit, json_extract(input, '$.name'), result
             FROM state.effect
             WHERE kind = 'gather' AND ended_at * 1000 >= {since} AND json_valid(input)
             ORDER BY id"
        ))?;
        let mut inputs = BTreeMap::new();
        for row in gathers.rows {
            let [unit, name, result] = row.as_slice() else {
                anyhow::bail!(
                    "the journal gave a gather with {} columns, not 3",
                    row.len()
                );
            };
            let unit = unit.as_i64().context("a gather's unit is not an integer")?;
            let (Some(name), Some(result)) = (name.as_str(), result.as_str()) else {
                continue;
            };
            let Ok(gather) = serde_json::from_str(result) else {
                continue;
            };
            let input = inputs
                .entry(name.to_owned())
                .or_insert_with(|| EmptyInput::new(name));
            let result = match gather {
                Gather::Content { content } => {
                    input.gathers_examined += 1;
                    if !is_empty(&content) {
                        continue;
                    }
                    input.empty += 1;
                    GatherProblem::Empty {
                        bytes: content.len(),
                    }
                }
                Gather::Failed => {
                    input.failed += 1;
                    GatherProblem::Failed
                }
            };
            input.units.push(GatherUnit {
                unit,
                unit_title: unit_titles.get(&unit).cloned(),
                result,
            });
        }
        Ok(inputs.into_values().collect())
    }
}

impl EmptyInput {
    fn new(title: &str) -> Self {
        Self {
            kind: Kind::EmptyInput,
            name: name_of(Kind::EmptyInput, title),
            title: title.to_owned(),
            gathers_examined: 0,
            empty: 0,
            failed: 0,
            units: Vec::new(),
        }
    }

    pub fn human(&self) -> String {
        self.with_at_most(usize::MAX)
    }

    pub(crate) fn in_the_list(&self) -> String {
        self.with_at_most(MAX_EXAMPLES)
    }

    fn with_at_most(&self, shown: usize) -> String {
        let mut lines = vec![format!(
            "{}, {} of {} empty, {} failed",
            self.name, self.empty, self.gathers_examined, self.failed
        )];
        for gather in self.units.iter().take(shown) {
            let unit =
                session_in_words(gather.unit_title.as_deref(), Some(gather.unit), None, None);
            lines.push(match gather.result {
                GatherProblem::Empty { bytes } => format!("  {unit}, {bytes} bytes"),
                GatherProblem::Failed => format!("  {unit}, failed"),
            });
        }
        let left = self.units.len().saturating_sub(shown);
        if left > 0 {
            lines.push(format!(
                "  and {left} more, which friction show {} lists",
                self.name
            ));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::is_empty;

    #[test]
    fn only_whitespace_and_empty_json_values_are_empty() {
        for text in ["", "  \t\n\u{2003}", "null\n", "\"\"", " { \n }", "[\t]"] {
            assert!(is_empty(text), "count {text:?} as empty");
        }
        for text in ["a", "0", "false", "{", r#""a""#, "[null]", r#"{"key":1}"#] {
            assert!(!is_empty(text), "keep content in {text:?} even when short");
        }
    }
}
