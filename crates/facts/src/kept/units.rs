use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use super::open;
use super::whose::{Whose, text};

const UNITS: &str = "SELECT id, key, title FROM state.unit ORDER BY id";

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
