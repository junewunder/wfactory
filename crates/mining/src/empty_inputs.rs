use std::collections::{BTreeMap, HashMap};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::calls::StateLog;
use crate::cost::OnceInUnit;
use crate::friction::{Kind, MAX_EXAMPLES, name_of};
use crate::given::MICROS_IN_A_MILLI;
use crate::judged::session_in_words;

#[derive(Deserialize)]
#[serde(tag = "gathered", rename_all = "snake_case")]
enum Gather {
    Content { content: String },
    Failed,
}

#[derive(Default)]
struct Gathers {
    examined: usize,
    units: Vec<GatherUnit>,
    by_unit: HashMap<i64, usize>,
    empty: Vec<OnceInUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GatherUnit {
    pub unit: i64,
    pub unit_title: Option<String>,
    pub empty: usize,
    pub failed: usize,
    pub empty_by_bytes: BTreeMap<usize, usize>,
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
    #[serde(skip)]
    pub(crate) times: Vec<OnceInUnit>,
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
            "SELECT unit, json_extract(input, '$.name'), result, ended_at
             FROM state.effect
             WHERE kind = 'gather' AND ended_at * 1000 >= {since} AND json_valid(input)
             ORDER BY id"
        ))?;
        let mut inputs: BTreeMap<&str, Gathers> = BTreeMap::new();
        for row in &gathers.rows {
            let [unit, name, result, ended_at] = row.as_slice() else {
                anyhow::bail!(
                    "the journal gave a gather with {} columns, not 4",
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
            let input = inputs.entry(name).or_default();
            match gather {
                Gather::Content { content } => {
                    input.examined += 1;
                    if is_empty(&content) {
                        let ended_at_ms = ended_at
                            .as_i64()
                            .context("the time a gather ended is not an integer")?;
                        input.empty.push(OnceInUnit {
                            unit,
                            at_micros: ended_at_ms.saturating_mul(MICROS_IN_A_MILLI),
                            waited_ms: None,
                        });
                        let affected = input.affected_unit(unit, unit_titles);
                        affected.empty += 1;
                        *affected.empty_by_bytes.entry(content.len()).or_default() += 1;
                    }
                }
                Gather::Failed => input.affected_unit(unit, unit_titles).failed += 1,
            }
        }
        Ok(inputs
            .into_iter()
            .map(|(name, gathers)| EmptyInput::of(name, gathers))
            .collect())
    }
}

impl Gathers {
    fn affected_unit(&mut self, unit: i64, unit_titles: &HashMap<i64, String>) -> &mut GatherUnit {
        let index = self.by_unit.entry(unit).or_insert_with(|| {
            let index = self.units.len();
            self.units.push(GatherUnit {
                unit,
                unit_title: unit_titles.get(&unit).cloned(),
                empty: 0,
                failed: 0,
                empty_by_bytes: BTreeMap::new(),
            });
            index
        });
        &mut self.units[*index]
    }
}

impl EmptyInput {
    fn of(title: &str, gathers: Gathers) -> Self {
        Self {
            kind: Kind::EmptyInput,
            name: name_of(Kind::EmptyInput, title),
            title: title.to_owned(),
            gathers_examined: gathers.examined,
            empty: gathers.units.iter().map(|unit| unit.empty).sum(),
            failed: gathers.units.iter().map(|unit| unit.failed).sum(),
            units: gathers.units,
            times: gathers.empty,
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
        lines.extend(self.units.iter().take(shown).map(GatherUnit::human));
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

impl GatherUnit {
    fn human(&self) -> String {
        let unit = session_in_words(
            None,
            self.unit_title.as_deref(),
            Some(self.unit),
            None,
            None,
        );
        if self.empty + self.failed == 1 {
            return match self.empty_by_bytes.first_key_value() {
                Some((bytes, _)) => format!("  {unit}, {bytes} bytes"),
                None => format!("  {unit}, failed"),
            };
        }
        let mut parts = vec![format!("  {unit}")];
        if self.empty > 0 {
            let sizes = self
                .empty_by_bytes
                .iter()
                .map(|(bytes, count)| {
                    if *count == self.empty {
                        format!("{bytes} bytes")
                    } else {
                        format!("{count} at {bytes} bytes")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("{} empty ({sizes})", self.empty));
        }
        if self.failed > 0 {
            parts.push(format!("{} failed", self.failed));
        }
        parts.join(", ")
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
