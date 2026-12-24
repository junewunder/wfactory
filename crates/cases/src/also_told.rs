use std::collections::BTreeMap;

use anyhow::{Context, bail, ensure};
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
        let whole = self.ending(body_of(&issue));
        issue.insert(String::from("body"), Value::String(whole));
        *text = serde_json::to_string_pretty(&issue)
            .with_context(|| format!("cannot write {ASSIGNMENT} as JSON"))?;
        Ok(())
    }

    pub(crate) fn ending(&self, body: &str) -> String {
        format!("{}{}", body.trim_end(), self.end())
    }

    fn end(&self) -> String {
        format!("\n\n{HEADING}\n\n{}\n", self.0.trim())
    }
}

pub(crate) fn refuse_told_otherwise(
    also_told: Option<&AlsoTold>,
    files: &BTreeMap<String, String>,
) -> anyhow::Result<()> {
    let issue: Option<Map<String, Value>> = files
        .get(ASSIGNMENT)
        .and_then(|text| serde_json::from_str(text).ok());
    let body = issue.as_ref().map(body_of).unwrap_or_default();
    match also_told {
        Some(told) if !body.ends_with(&told.end()) => bail!(
            "its file has also_told, and its {ASSIGNMENT} does not end with that text: record its fingerprint and pack it again where the journal holds it"
        ),
        None if body.contains(&format!("\n\n{HEADING}\n\n")) => bail!(
            "its {ASSIGNMENT} ends with an also_told its file no longer has: record its fingerprint and pack it again where the journal holds it"
        ),
        _ => Ok(()),
    }
}

fn body_of(issue: &Map<String, Value>) -> &str {
    issue
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
}
