use jiff::Timestamp;
use machines::Machine;
use machines::task::State;
use rusqlite::{Connection, OptionalExtension, params};

use crate::needs::insert_need;
use crate::{
    Ensured, Error, NewTask, TaskId, Tracker, is_commit_id, is_label_name, load, set_labels,
};

impl Tracker<'_> {
    pub fn add_task(&mut self, new: &NewTask<'_>, now: Timestamp) -> Result<TaskId, Error> {
        refuse_unfit(new, None)?;
        let change = self.begin()?;
        let id = insert_task(change.sql(), new, None, now)?;
        change.commit()?;
        log_added(id, new, None);
        Ok(id)
    }

    pub fn ensure(
        &mut self,
        key: &str,
        new: &NewTask<'_>,
        now: Timestamp,
    ) -> Result<Ensured, Error> {
        refuse_unfit(new, Some(key))?;
        let change = self.begin()?;
        let open: Option<i64> = change
            .sql()
            .query_row(
                "SELECT id FROM task WHERE key = ?1 AND state NOT IN ('done', 'dropped') ORDER BY id DESC LIMIT 1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = open {
            let task = load(change.sql(), TaskId(id))?;
            change.commit()?;
            tracing::info!(
                name: "task.ensured",
                machine = State::NAME,
                id,
                key,
                state = %task.state,
                "task.ensured"
            );
            return Ok(Ensured::Exists(Box::new(task)));
        }
        let id = insert_task(change.sql(), new, Some(key), now)?;
        change.commit()?;
        log_added(id, new, Some(key));
        Ok(Ensured::Added(id))
    }
}

fn refuse_unfit(new: &NewTask<'_>, key: Option<&str>) -> Result<(), Error> {
    if new.title.is_empty() {
        return Err(Error::EmptyTitle);
    }
    if new.kind.is_empty() {
        return Err(Error::EmptyKind);
    }
    if key.is_some_and(str::is_empty) {
        return Err(Error::EmptyKey);
    }
    if let Some(commit) = new.starts_from.filter(|commit| !is_commit_id(commit)) {
        return Err(Error::NotACommitId(commit.to_owned()));
    }
    if let Some(name) = new.labels.iter().find(|name| !is_label_name(name)) {
        return Err(Error::BadLabelName(name.clone()));
    }
    Ok(())
}

fn insert_task(
    conn: &Connection,
    new: &NewTask<'_>,
    key: Option<&str>,
    now: Timestamp,
) -> Result<TaskId, Error> {
    let payload = new
        .payload
        .map_or_else(|| String::from("null"), ToString::to_string);
    conn.execute(
        "INSERT INTO task (title, body, kind, state, created_at, starts_from, payload, key, priority)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            new.title,
            new.body,
            new.kind,
            State::INITIAL.to_string(),
            now.as_millisecond(),
            new.starts_from,
            payload,
            key,
            new.priority
        ],
    )?;
    let id = TaskId(conn.last_insert_rowid());
    for on in new.needs {
        insert_need(conn, id, on)?;
    }
    set_labels(conn, id, new.labels, &[])?;
    Ok(id)
}

fn log_added(id: TaskId, new: &NewTask<'_>, key: Option<&str>) {
    tracing::info!(
        name: "task.added",
        machine = State::NAME,
        id = id.0,
        title = new.title,
        kind = new.kind,
        starts_from = new.starts_from,
        key,
        labels = new.labels.join(" "),
        priority = new.priority,
        "task.added"
    );
    for on in new.needs {
        tracing::info!(name: "need.added", task = id.0, on = %on, "need.added");
    }
}
