use machines::Machine;
use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use store::Unlogged;

use crate::{Error, UnitId, json_of};

pub const LARGEST_END_VALUE_BYTES: usize = 64 * 1024;

pub const DEEPEST_END_VALUE_LEVELS: usize = 100;

pub(crate) const VALUE: &str = Unlogged::EndValue.field();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndValue(Value);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValueRefused {
    #[error("the value this unit finishes with cannot be written as JSON: {why}")]
    NotJson { why: String },
    #[error(
        "the value this unit finishes with takes {bytes} bytes as JSON, more than the {LARGEST_END_VALUE_BYTES} a value may have: land a file that holds it instead, which the parent reads at the commit the unit landed"
    )]
    TooLarge { bytes: usize },
    #[error(
        "the value this unit finishes with nests {levels} levels of lists and objects as JSON, more than the {DEEPEST_END_VALUE_LEVELS} a value may have: land a file that holds it instead, which the parent reads at the commit the unit landed"
    )]
    TooDeep { levels: usize },
}

impl EndValue {
    pub fn of<T: Serialize + ?Sized>(value: &T) -> Result<EndValue, ValueRefused> {
        let value = serde_json::to_value(value).map_err(|error| ValueRefused::NotJson {
            why: error.to_string(),
        })?;
        let levels = levels_of(&value);
        if levels > DEEPEST_END_VALUE_LEVELS {
            return Err(ValueRefused::TooDeep { levels });
        }
        let bytes = value.to_string().len();
        if bytes > LARGEST_END_VALUE_BYTES {
            return Err(ValueRefused::TooLarge { bytes });
        }
        Ok(EndValue(value))
    }

    pub(crate) fn into_json(self) -> Value {
        self.0
    }
}

fn levels_of(value: &Value) -> usize {
    let deepest_inside = match value {
        Value::Array(items) => items.iter().map(levels_of).max(),
        Value::Object(fields) => fields.values().map(levels_of).max(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => return 0,
    };
    1 + deepest_inside.unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedValue {
    pub unit: UnitId,
    pub title: String,
    pub json: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "unit {unit} {title:?}: the value it finished with does not fit {expected}: at {field}: {why}; read it as the type the unit finished with"
)]
pub struct ValueMisfit {
    pub unit: UnitId,
    pub title: String,
    pub expected: &'static str,
    pub field: String,
    pub why: String,
}

impl HandedValue {
    pub fn read<T: DeserializeOwned>(&self) -> Result<T, ValueMisfit> {
        serde_path_to_error::deserialize(&self.json).map_err(|error| ValueMisfit {
            unit: self.unit,
            title: self.title.clone(),
            expected: std::any::type_name::<T>(),
            field: error.path().to_string(),
            why: error.into_inner().to_string(),
        })
    }
}

pub(crate) fn handed_value(
    conn: &Connection,
    unit: UnitId,
    title: &str,
) -> Result<Option<HandedValue>, Error> {
    let settled_with: Option<Option<String>> = conn
        .prepare_cached(&format!(
            "SELECT detail -> '$.{VALUE}' FROM transition
             WHERE machine = ?1 AND subject = ?2 AND to_state = ?3 ORDER BY id DESC LIMIT 1"
        ))?
        .query_row(
            params![State::NAME, unit.0, State::Done.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    settled_with
        .flatten()
        .map(|text| {
            Ok(HandedValue {
                unit,
                title: title.to_owned(),
                json: json_of(unit, "transition.detail", &text)?,
            })
        })
        .transpose()
}
