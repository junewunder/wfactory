use jiff::Timestamp;
use machines::Machine;
use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::added::{insert_unit, log_added, refuse_unfit};
use crate::error::KeyMisfit;
use crate::waits::{named_path, path_between};
use crate::{Error, NewUnit, On, Tracker, Unit, UnitId, load};

pub const ADD_UNIT_STEP: &str = "add_unit";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddUnitInput {
    pub key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    pub kind: String,
    pub payload: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<On>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_from: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub priority: i64,
}

fn is_zero(priority: &i64) -> bool {
    *priority == 0
}

impl AddUnitInput {
    pub fn of(key: &str, new: &NewUnit<'_>) -> AddUnitInput {
        AddUnitInput {
            key: key.to_owned(),
            title: new.title.to_owned(),
            body: new.body.to_owned(),
            kind: new.kind.to_owned(),
            payload: new.payload.cloned().unwrap_or(Value::Null),
            needs: new.needs.to_vec(),
            starts_from: new.starts_from.map(str::to_owned),
            labels: new.labels.to_vec(),
            priority: new.priority,
        }
    }

    fn as_new(&self) -> NewUnit<'_> {
        NewUnit {
            title: &self.title,
            body: &self.body,
            kind: &self.kind,
            needs: &self.needs,
            starts_from: self.starts_from.as_deref(),
            payload: (!self.payload.is_null()).then_some(&self.payload),
            labels: &self.labels,
            priority: self.priority,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filed {
    pub unit: UnitId,
    pub filed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Child {
    pub key: String,
    pub unit: Unit,
}

impl Child {
    pub fn is_open(&self) -> bool {
        !matches!(self.unit.state, State::Done | State::Dropped)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Parent {
    pub key: String,
    pub unit: Unit,
}

pub fn file_child(
    conn: &Connection,
    parent: UnitId,
    input: &AddUnitInput,
    now: Timestamp,
) -> Result<Filed, Error> {
    if input.key.is_empty() {
        return Err(Error::EmptyKey);
    }
    let found: Option<i64> = conn
        .query_row(
            "SELECT unit FROM child WHERE parent = ?1 AND key = ?2 ORDER BY effect LIMIT 1",
            params![parent.0, input.key],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = found {
        let child = load(conn, UnitId(id))?;
        if child.kind != input.kind || child.payload != input.payload {
            return Err(Error::ChildUnderKeyDiffers(Box::new(KeyMisfit {
                parent,
                key: input.key.clone(),
                child: child.id,
                title: child.title,
                kind: child.kind,
                payload: child.payload.to_string(),
                asked_kind: input.kind.clone(),
                asked_payload: input.payload.to_string(),
            })));
        }
        tracing::info!(
            name: "unit.found_again",
            machine = State::NAME,
            id,
            parent = parent.0,
            key = input.key,
            state = %child.state,
            "unit.found_again"
        );
        return Ok(Filed {
            unit: child.id,
            filed: false,
        });
    }
    let new = input.as_new();
    refuse_unfit(&new, None)?;
    for on in &input.needs {
        let On::Unit(needed) = on else {
            continue;
        };
        let reaches = if *needed == parent {
            Some(vec![parent])
        } else {
            path_between(conn, *needed, parent)?
        };
        if let Some(path) = reaches {
            return Err(Error::ChildNeedsItsParent {
                parent,
                key: input.key.clone(),
                on: *needed,
                circle: named_path(conn, &path)?,
            });
        }
    }
    let id = insert_unit(conn, &new, None, crate::branches::NamedBy::Store, now)?;
    log_added(id, &new, None);
    tracing::info!(
        name: "unit.filed",
        machine = State::NAME,
        id = id.0,
        parent = parent.0,
        key = input.key,
        "unit.filed"
    );
    Ok(Filed {
        unit: id,
        filed: true,
    })
}

pub fn children(conn: &Connection, parent: UnitId) -> Result<Vec<Child>, Error> {
    let rows: Vec<(i64, String)> = conn
        .prepare_cached("SELECT unit, key FROM child WHERE parent = ?1 ORDER BY effect")?
        .query_map(params![parent.0], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(id, key)| {
            Ok(Child {
                key,
                unit: load(conn, UnitId(id))?,
            })
        })
        .collect()
}

pub fn parent_of(conn: &Connection, child: UnitId) -> Result<Option<Parent>, Error> {
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT parent, key FROM child WHERE unit = ?1 ORDER BY effect LIMIT 1",
            params![child.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(id, key)| {
        Ok(Parent {
            key,
            unit: load(conn, UnitId(id))?,
        })
    })
    .transpose()
}

impl Tracker<'_> {
    pub fn children(&self, parent: UnitId) -> Result<Vec<Child>, Error> {
        load(self.store.sql()?, parent)?;
        children(self.store.sql()?, parent)
    }

    pub fn parent_of(&self, child: UnitId) -> Result<Option<Parent>, Error> {
        load(self.store.sql()?, child)?;
        parent_of(self.store.sql()?, child)
    }
}
