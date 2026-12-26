use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use serde_json::Value;

use super::open;
use super::whose::{Whose, text};

const UNITS: &str = "SELECT id, key, title FROM state.unit ORDER BY id";
const TAKEN: &str = "
SELECT json_extract(fields, '$.id'), json_extract(fields, '$.holder') FROM event
WHERE name IN ('unit.taken_by_hand', 'unit.claimed_outside')";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Worked {
    pub key: Option<String>,
    pub title: String,
}

pub(crate) fn units_of_sessions(state_dir: &Path) -> anyhow::Result<HashMap<String, Vec<Worked>>> {
    let mut worked: HashMap<String, Vec<Worked>> = HashMap::new();
    let Some(opened) = open(state_dir)? else {
        return Ok(worked);
    };
    if !opened.store_has("unit")? {
        return Ok(worked);
    }
    let whose = Whose::read(&opened)?;
    for row in opened.reader.query(UNITS)?.rows {
        let [Value::Number(unit), key, Value::String(title)] = row.as_slice() else {
            continue;
        };
        for session in unit
            .as_i64()
            .map_or_else(Vec::new, |unit| whose.of_unit(unit))
        {
            worked.entry(session).or_default().push(Worked {
                key: text(key),
                title: title.clone(),
            });
        }
    }
    Ok(worked)
}

pub fn units_sessions_took(state_dir: &Path) -> anyhow::Result<HashMap<String, BTreeSet<i64>>> {
    let mut took: HashMap<String, BTreeSet<i64>> = HashMap::new();
    let Some(opened) = open(state_dir)? else {
        return Ok(took);
    };
    let whose = Whose::read(&opened)?;
    for row in opened.reader.query(TAKEN)?.rows {
        if let [Value::Number(unit), Value::String(holder)] = row.as_slice()
            && let Some(unit) = unit.as_i64()
        {
            for session in whose.of_holder(holder) {
                took.entry(session).or_default().insert(unit);
            }
        }
    }
    for (unit, session) in whose.units_and_sessions() {
        took.entry(session.to_owned()).or_default().insert(unit);
    }
    Ok(took)
}
