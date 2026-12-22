use machines::Machine;
use machines::unit::State;
use rusqlite::{Connection, params};

use crate::acting::{Stood, UnitStood, log_owner_action};
use crate::{Error, LabelChange, OwnerAction, Tracker, Unit, UnitId, is_label_name, load};

impl Tracker<'_> {
    pub fn label(&mut self, id: UnitId, changes: &[LabelChange]) -> Result<Unit, Error> {
        let mut add = Vec::new();
        let mut remove = Vec::new();
        for change in changes {
            match change {
                LabelChange::Add(name) => add.push(name.clone()),
                LabelChange::Remove(name) => remove.push(name.clone()),
            }
        }
        if let Some(name) = add.iter().find(|name| !is_label_name(name)).or_else(|| {
            remove
                .iter()
                .find(|name| !crate::types::is_plain_name(name))
        }) {
            return Err(Error::BadLabelName(name.clone()));
        }
        let change = self.begin()?;
        load(change.sql(), id)?;
        set_labels(change.sql(), id, &add, &remove)?;
        let unit = load(change.sql(), id)?;
        change.commit()?;
        tracing::info!(
            name: "unit.labelled",
            machine = State::NAME,
            id = id.0,
            added = add.join(" "),
            removed = remove.join(" "),
            labels = unit.labels.join(" "),
            "unit.labelled"
        );
        Ok(unit)
    }

    pub fn prioritize(&mut self, id: UnitId, priority: i64) -> Result<Unit, Error> {
        let acting = self.acting.clone();
        let change = self.begin()?;
        let before = load(change.sql(), id)?;
        let stood = UnitStood::read(change.sql(), id)?;
        change.sql().execute(
            "UPDATE unit SET priority = ?1 WHERE id = ?2",
            params![priority, id.0],
        )?;
        change.commit()?;
        tracing::info!(
            name: "unit.prioritized",
            machine = State::NAME,
            id = id.0,
            from = before.priority,
            to = priority,
            "unit.prioritized"
        );
        log_owner_action(
            acting.name(),
            OwnerAction::Prioritize,
            acting.reason(),
            &[],
            &Stood::Unit(&stood),
        );
        Ok(Unit { priority, ..before })
    }
}

pub(crate) fn set_labels(
    conn: &Connection,
    id: UnitId,
    add: &[String],
    remove: &[String],
) -> Result<(), Error> {
    for name in add {
        conn.execute(
            "INSERT OR IGNORE INTO label (unit, name) VALUES (?1, ?2)",
            params![id.0, name],
        )?;
    }
    for name in remove {
        conn.execute(
            "DELETE FROM label WHERE unit = ?1 AND name = ?2",
            params![id.0, name],
        )?;
    }
    Ok(())
}
