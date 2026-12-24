use std::collections::BTreeMap;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::trial::ASSIGNMENT;

const HEADING: &str = "## What the tests of this work look for";

#[derive(Debug, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct AlsoTold(String);

impl AlsoTold {
    pub(crate) fn add_to(&self, files: &mut BTreeMap<String, String>) -> anyhow::Result<()> {
        let told = self.0.trim();
        ensure!(
            !told.is_empty(),
            "its also_told is empty: say what the sealed check asks for that the assignment leaves open, or remove it"
        );
        let text = files.get_mut(ASSIGNMENT).with_context(|| {
            format!("it has also_told, and its attempt gathered no {ASSIGNMENT} to add that to")
        })?;
        let mut issue: Map<String, Value> = serde_json::from_str(text)
            .with_context(|| format!("the gathered {ASSIGNMENT} does not describe an issue"))?;
        let body = issue
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim_end();
        let whole = format!("{body}\n\n{HEADING}\n\n{told}\n");
        issue.insert(String::from("body"), Value::String(whole));
        *text = serde_json::to_string_pretty(&issue)
            .with_context(|| format!("cannot write {ASSIGNMENT} as JSON"))?;
        Ok(())
    }
}
