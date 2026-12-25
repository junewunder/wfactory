use jiff::Timestamp;
use machines::Machine;
use machines::unit::State;
use rusqlite::{Connection, OptionalExtension, params};

use crate::branches::{NamedBy, name_by_key, record_branch};
use crate::made_like::{log_made_like, record_made_like};
use crate::needs::insert_need;
use crate::parked_issues::give_what_its_issue_kept;
use crate::{
    Ensured, Error, NewUnit, Tracker, Unit, UnitId, is_commit_id, is_label_name, load, set_labels,
};

impl Tracker<'_> {
    pub fn add_unit(&mut self, new: &NewUnit<'_>, now: Timestamp) -> Result<UnitId, Error> {
        refuse_unfit(new, None)?;
        let change = self.begin()?;
        let id = insert_unit(change.sql(), new, None, NamedBy::Store, now)?;
        change.commit()?;
        log_added(id, new, None);
        Ok(id)
    }

    pub fn add_like(
        &mut self,
        earlier: UnitId,
        key: Option<&str>,
        new: &NewUnit<'_>,
        now: Timestamp,
    ) -> Result<Ensured, Error> {
        self.ensure_named(key, new, now, NamedBy::Store, Some(earlier))
    }

    pub fn ensure(
        &mut self,
        key: &str,
        new: &NewUnit<'_>,
        now: Timestamp,
    ) -> Result<Ensured, Error> {
        self.ensure_named(Some(key), new, now, NamedBy::Store, None)
    }

    pub fn ensure_outside(
        &mut self,
        key: &str,
        new: &NewUnit<'_>,
        now: Timestamp,
    ) -> Result<Ensured, Error> {
        self.ensure_named(Some(key), new, now, NamedBy::OutsideKey(key), None)
    }

    pub fn open_under_prefix(&self, prefix: &str) -> Result<Option<Unit>, Error> {
        let conn = self.store.sql()?;
        open_under_prefix(conn, prefix)?
            .map(|id| load(conn, id))
            .transpose()
    }

    pub fn ensure_only_one(
        &mut self,
        prefix: &str,
        rest: &str,
        new: &NewUnit<'_>,
        now: Timestamp,
    ) -> Result<Ensured, Error> {
        let key = format!("{prefix}{rest}");
        refuse_unfit(new, Some(&key))?;
        let change = self.begin()?;
        if let Some(id) = open_under_prefix(change.sql(), prefix)? {
            let unit = load(change.sql(), id)?;
            change.commit()?;
            log_ensured(&unit, &key);
            return Ok(Ensured::Exists(Box::new(unit)));
        }
        let id = insert_unit(change.sql(), new, Some(&key), NamedBy::Store, now)?;
        change.commit()?;
        log_added(id, new, Some(&key));
        Ok(Ensured::Added(id))
    }

    pub fn name_by_key(&mut self, id: UnitId) -> Result<bool, Error> {
        let change = self.begin()?;
        let named = name_by_key(change.sql(), id)?;
        change.commit()?;
        Ok(named)
    }

    fn ensure_named(
        &mut self,
        key: Option<&str>,
        new: &NewUnit<'_>,
        now: Timestamp,
        named_by: NamedBy<'_>,
        like: Option<UnitId>,
    ) -> Result<Ensured, Error> {
        refuse_unfit(new, key)?;
        let mut change = self.begin()?;
        if let Some(key) = key
            && let Some(id) = open_under_key(change.sql(), key)?
        {
            if let NamedBy::OutsideKey(_) = named_by {
                name_by_key(change.sql(), id)?;
            }
            let unit = load(change.sql(), id)?;
            change.commit()?;
            log_ensured(&unit, key);
            return Ok(Ensured::Exists(Box::new(unit)));
        }
        let id = insert_unit(change.sql(), new, key, named_by, now)?;
        if let Some(key) = key {
            give_what_its_issue_kept(&mut change, key, id, now)?;
        }
        if let Some(earlier) = like {
            record_made_like(change.sql(), id, earlier)?;
        }
        change.commit()?;
        log_added(id, new, key);
        if let Some(earlier) = like {
            log_made_like(id, earlier);
        }
        Ok(Ensured::Added(id))
    }
}

pub(crate) fn open_under_key(conn: &Connection, key: &str) -> Result<Option<UnitId>, Error> {
    Ok(conn
        .query_row(
            "SELECT id FROM unit WHERE key = ?1 AND state NOT IN ('done', 'dropped') ORDER BY id DESC LIMIT 1",
            params![key],
            |row| row.get(0).map(UnitId),
        )
        .optional()?)
}

fn open_under_prefix(conn: &Connection, prefix: &str) -> Result<Option<UnitId>, Error> {
    Ok(conn
        .query_row(
            "SELECT id FROM unit WHERE substr(key, 1, length(?1)) = ?1 AND state NOT IN ('done', 'dropped') ORDER BY id DESC LIMIT 1",
            params![prefix],
            |row| row.get(0).map(UnitId),
        )
        .optional()?)
}

pub(crate) fn refuse_unfit(new: &NewUnit<'_>, key: Option<&str>) -> Result<(), Error> {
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

pub(crate) fn insert_unit(
    conn: &Connection,
    new: &NewUnit<'_>,
    key: Option<&str>,
    named_by: NamedBy<'_>,
    now: Timestamp,
) -> Result<UnitId, Error> {
    let payload = new
        .payload
        .map_or_else(|| String::from("null"), ToString::to_string);
    conn.execute(
        "INSERT INTO unit (title, body, kind, state, created_at, starts_from, payload, key, priority)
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
    let id = UnitId(conn.last_insert_rowid());
    record_branch(conn, id, named_by)?;
    for on in new.needs {
        insert_need(conn, id, on)?;
    }
    set_labels(conn, id, new.labels, &[])?;
    Ok(id)
}

pub(crate) fn log_ensured(unit: &Unit, key: &str) {
    tracing::info!(
        name: "unit.ensured",
        machine = State::NAME,
        id = unit.id.0,
        key,
        state = %unit.state,
        "unit.ensured"
    );
}

pub(crate) fn log_added(id: UnitId, new: &NewUnit<'_>, key: Option<&str>) {
    tracing::info!(
        name: "unit.added",
        machine = State::NAME,
        id = id.0,
        title = new.title,
        kind = new.kind,
        starts_from = new.starts_from,
        key,
        labels = new.labels.join(" "),
        priority = new.priority,
        "unit.added"
    );
    for on in new.needs {
        tracing::info!(name: "need.added", unit = id.0, on = %on, "need.added");
    }
}
