use machines::Machine;
use machines::task::State;
use rusqlite::{Connection, params};

use crate::{Error, LabelChange, Task, TaskId, Tracker, is_label_name, load};

impl Tracker<'_> {
    pub fn label(&mut self, id: TaskId, changes: &[LabelChange]) -> Result<Task, Error> {
        let mut add = Vec::new();
        let mut remove = Vec::new();
        for change in changes {
            match change {
                LabelChange::Add(name) => add.push(name.clone()),
                LabelChange::Remove(name) => remove.push(name.clone()),
            }
        }
        if let Some(name) = add.iter().chain(&remove).find(|name| !is_label_name(name)) {
            return Err(Error::BadLabelName(name.clone()));
        }
        let change = self.begin()?;
        load(change.sql(), id)?;
        set_labels(change.sql(), id, &add, &remove)?;
        let task = load(change.sql(), id)?;
        change.commit()?;
        tracing::info!(
            name: "task.labelled",
            machine = State::NAME,
            id = id.0,
            added = add.join(" "),
            removed = remove.join(" "),
            labels = task.labels.join(" "),
            "task.labelled"
        );
        Ok(task)
    }

    pub fn prioritize(&mut self, id: TaskId, priority: i64) -> Result<Task, Error> {
        let change = self.begin()?;
        let before = load(change.sql(), id)?;
        change.sql().execute(
            "UPDATE task SET priority = ?1 WHERE id = ?2",
            params![priority, id.0],
        )?;
        change.commit()?;
        tracing::info!(
            name: "task.prioritized",
            machine = State::NAME,
            id = id.0,
            from = before.priority,
            to = priority,
            "task.prioritized"
        );
        Ok(Task { priority, ..before })
    }
}

pub(crate) fn set_labels(
    conn: &Connection,
    id: TaskId,
    add: &[String],
    remove: &[String],
) -> Result<(), Error> {
    for name in add {
        conn.execute(
            "INSERT OR IGNORE INTO label (task, name) VALUES (?1, ?2)",
            params![id.0, name],
        )?;
    }
    for name in remove {
        conn.execute(
            "DELETE FROM label WHERE task = ?1 AND name = ?2",
            params![id.0, name],
        )?;
    }
    Ok(())
}
