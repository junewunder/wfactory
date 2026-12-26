use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rusqlite::types::Value;
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params_from_iter,
};
use uuid::Uuid;

use crate::schema::{self, OpenRun};
use crate::{Change, Error, Store, open_read_only, version_of};

const TABLES_THAT_MUST_CARRY: [&str; 7] = [
    "unit",
    "branch",
    "fence",
    "candidate",
    "question",
    "run",
    "job",
];

const LEFT: &str = "now.db";

const UNITS_THAT_CHANGED: &str = "
SELECT id FROM (SELECT id, state, attempt, holder, candidate, refusals, priority FROM now.unit
                EXCEPT SELECT id, state, attempt, holder, candidate, refusals, priority FROM kept.unit)
UNION SELECT subject FROM now.transition
  WHERE machine = 'unit' AND event != 'renew' AND id NOT IN (SELECT id FROM kept.transition)
UNION SELECT unit FROM (SELECT id, unit, result FROM now.effect EXCEPT SELECT id, unit, result FROM kept.effect)
UNION SELECT unit FROM (SELECT * FROM now.candidate EXCEPT SELECT * FROM kept.candidate)
UNION SELECT unit FROM (SELECT * FROM now.fence EXCEPT SELECT * FROM kept.fence)
ORDER BY 1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub schema: i64,
    pub shut: bool,
    pub run: Option<FoundRun>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundRun {
    pub id: i64,
    pub build: Option<os::Build>,
    pub moves: bool,
}

pub fn find(live: &Path) -> Result<Found, Error> {
    let conn = open_read_only(live)?;
    let version = version_of(&conn)?;
    Ok(Found {
        schema: version.abs(),
        shut: version < 0,
        run: schema::standing_run(&conn)?.map(|run| FoundRun {
            id: run.id,
            build: run.build.as_deref().and_then(os::Build::parse),
            moves: run.moves,
        }),
    })
}

pub(crate) fn open_to_write(path: &Path) -> Result<Connection, Error> {
    let mut conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_handler(Some(os::retry_while_busy))?;
    Ok(conn)
}

fn turn_version(path: &Path, turned: impl FnOnce(i64) -> i64) -> Result<Connection, Error> {
    let mut conn = open_to_write(path)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = version_of(&tx)?;
    tx.pragma_update(None, "user_version", turned(version))?;
    tx.commit()?;
    Ok(conn)
}

pub fn shut(live: &Path) -> Result<(), Error> {
    turn_version(live, |version| -version.abs())?;
    tracing::info!(name: "store.shut", path = %live.display(), "store.shut");
    Ok(())
}

pub fn open_again(live: &Path) -> Result<(), Error> {
    turn_version(live, i64::abs)?;
    tracing::info!(name: "store.opened_again", path = %live.display(), "store.opened_again");
    Ok(())
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Io { what, path, source }
}

fn sync(path: &Path) -> Result<(), Error> {
    std::fs::File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(io("sync", path))
}

fn replace(from: &Path, to: &Path) -> Result<(), Error> {
    sync(from)?;
    std::fs::rename(from, to).map_err(io("replace", to))?;
    sync(&crate::state_dir_of(to))
}

fn remove_if_there(path: &Path) -> Result<(), Error> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(io("remove", path)(error))
        }
        _ => Ok(()),
    }
}

pub fn set_aside(live: &Path, aside: &Path) -> Result<(), Error> {
    let partial = beside(aside, ".partial");
    remove_if_there(&partial)?;
    crate::copy_to(live, &partial)?;
    drop(turn_version(&partial, i64::abs)?);
    replace(&partial, aside)
}

pub fn swap_in(prepared: &Path, live: &Path) -> Result<(), Error> {
    let conn = open_to_write(live)?;
    if version_of(&conn)? >= 0 {
        return Err(Error::SwapOfAnOpenStore);
    }
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy != 0 {
        return Err(Error::StillRead);
    }
    drop(conn);
    for written_in_place in ["-wal", "-shm"] {
        remove_if_there(&beside(live, written_in_place))?;
    }
    replace(prepared, live)
}

#[derive(Debug)]
pub struct Carry {
    conn: Connection,
    path: PathBuf,
}

impl Carry {
    pub fn onto_a_copy(kept: &Path, live: &Path, dir: &Path) -> Result<Carry, Error> {
        let path = dir.join("back.db");
        let (then, now) = (dir.join("kept.db"), dir.join(LEFT));
        for made in [&path, &then, &now] {
            remove_if_there(made)?;
        }
        crate::copy_to(kept, &path)?;
        crate::copy_to(kept, &then)?;
        crate::copy_to(live, &now)?;
        drop(turn_version(&now, i64::abs)?);
        for copy in [&then, &now] {
            schema::open(copy, Uuid::nil(), OpenRun::IsMoved)?;
        }
        let conn = open_to_write(&path)?;
        conn.pragma_update(None, "foreign_keys", false)?;
        conn.execute("ATTACH ?1 AS kept", [then.to_string_lossy()])?;
        conn.execute("ATTACH ?1 AS now", [now.to_string_lossy()])?;
        Ok(Carry { conn, path })
    }

    pub fn sql(&self) -> &Connection {
        &self.conn
    }

    pub fn the_store_it_leaves(&self) -> Result<Connection, Error> {
        open_read_only(&self.path.with_file_name(LEFT))
    }

    pub fn change_what_it_leaves<T>(
        &mut self,
        change: impl FnOnce(&mut Store) -> T,
    ) -> Result<T, Error> {
        let mut left = Store::open(&self.path.with_file_name(LEFT), Uuid::nil())?;
        let changed = change(&mut left);
        drop(left);
        self.carry()?;
        Ok(changed)
    }

    pub fn units_changed(&self) -> Result<Vec<i64>, Error> {
        Ok(self
            .conn
            .prepare(UNITS_THAT_CHANGED)?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    pub fn carry(&mut self) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        without_triggers(&tx, || {
            for table in texts(
                &tx,
                "SELECT older.name FROM main.sqlite_schema AS older
                 JOIN now.sqlite_schema AS newer ON newer.type = 'table' AND newer.name = older.name
                 WHERE older.type = 'table' AND older.name NOT LIKE 'sqlite_%'",
            )? {
                carry_table(&tx, &table)?;
            }
            Ok(())
        })?;
        let dangling: Option<(String, String)> = tx
            .query_row(
                "SELECT \"table\", parent FROM main.pragma_foreign_key_check LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((table, parent)) = dangling {
            return Err(Error::CannotCarry {
                table,
                why: format!("a row names one in {parent} that could not be carried"),
            });
        }
        tx.commit()?;
        Ok(())
    }

    pub fn forget_moves_of(&mut self, unit: i64) -> Result<(), Error> {
        self.conn.execute(
            "DELETE FROM main.transition WHERE machine = 'unit' AND subject = ?1
             AND event NOT IN ('note', 'edit') AND id NOT IN (SELECT id FROM kept.transition)",
            [unit],
        )?;
        self.conn.execute(
            "UPDATE main.unit SET holder = NULL, lease_until = NULL, candidate = NULL,
               state = coalesce((SELECT to_state FROM main.transition
                 WHERE machine = 'unit' AND subject = ?1 AND id IN (SELECT id FROM kept.transition)
                 ORDER BY id DESC LIMIT 1), 'queued')
             WHERE id = ?1",
            [unit],
        )?;
        self.conn.execute(
            "UPDATE main.transition SET from_state = unit.state, to_state = unit.state
             FROM main.unit WHERE unit.id = ?1 AND machine = 'unit' AND subject = ?1
             AND transition.id NOT IN (SELECT id FROM kept.transition)",
            [unit],
        )?;
        Ok(())
    }

    pub fn change(&mut self) -> Result<Change<'_>, Error> {
        Ok(Change {
            tx: self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?,
            recorded: Vec::new(),
        })
    }

    pub fn onto_build(&self, build: &os::Build, now: Timestamp) -> Result<(), Error> {
        self.conn.execute(
            "UPDATE main.run SET build = ?1, build_at = max(?2, started_at) WHERE ended_at IS NULL",
            rusqlite::params![build.hex(), now.as_millisecond()],
        )?;
        if columns_of(&self.conn, "main", "run")?.contains(&String::from("build_schema")) {
            self.conn.execute(
                "UPDATE main.run SET build_schema = ?1 WHERE ended_at IS NULL",
                [version_of(&self.conn)?],
            )?;
        }
        Ok(())
    }

    pub fn finish(self) -> Result<PathBuf, Error> {
        self.conn
            .execute_batch("DETACH kept; DETACH now; PRAGMA main.journal_mode = DELETE;")?;
        drop(self.conn);
        sync(&self.path)?;
        Ok(self.path)
    }
}

pub(crate) fn without_triggers<T>(
    tx: &Transaction<'_>,
    work: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    let triggers = texts(
        tx,
        "SELECT sql FROM main.sqlite_schema WHERE type = 'trigger'",
    )?;
    for drop in texts(
        tx,
        "SELECT 'DROP TRIGGER main.' || name FROM main.sqlite_schema WHERE type = 'trigger'",
    )? {
        tx.execute_batch(&drop)?;
    }
    let done = work()?;
    for trigger in triggers {
        tx.execute_batch(&trigger)?;
    }
    Ok(done)
}

pub(crate) fn texts(conn: &Connection, sql: &str) -> Result<Vec<String>, Error> {
    Ok(conn
        .prepare(sql)?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn columns_of(conn: &Connection, schema: &str, table: &str) -> Result<Vec<String>, Error> {
    Ok(conn
        .prepare("SELECT name FROM pragma_table_info(?1, ?2)")?
        .query_map([table, schema], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn carry_table(tx: &Transaction<'_>, table: &str) -> Result<(), Error> {
    let newer = columns_of(tx, "now", table)?;
    let columns: Vec<String> = columns_of(tx, "main", table)?
        .into_iter()
        .filter(|column| newer.contains(column))
        .collect();
    let identity = tx
        .prepare("SELECT name FROM pragma_table_info(?1, 'main') WHERE pk > 0 ORDER BY pk")?
        .query_map([table], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    let unless_ours = if table == "meta" {
        format!(
            "WHERE key NOT IN ('{}', '{}')",
            schema::SCHEMA_REV_KEY,
            crate::mover::MOVER_KEY
        )
    } else {
        String::new()
    };
    tx.execute(
        &format!(
            "DELETE FROM main.{table} WHERE ({identity}) IN
               (SELECT {identity} FROM kept.{table} EXCEPT SELECT {identity} FROM now.{table})"
        ),
        [],
    )?;
    let listed = columns.join(", ");
    let holes = vec!["?"; columns.len()].join(", ");
    let rows: Vec<Vec<Value>> = tx
        .prepare(&format!(
            "SELECT {listed} FROM (SELECT * FROM now.{table} EXCEPT SELECT * FROM kept.{table}) {unless_ours}"
        ))?
        .query_map([], |row| {
            (0..columns.len()).map(|at| row.get(at)).collect()
        })?
        .collect::<Result<_, _>>()?;
    let mut put = tx.prepare(&format!(
        "INSERT OR REPLACE INTO main.{table} ({listed}) VALUES ({holes})"
    ))?;
    let mut left_out = 0u32;
    let mut why = String::new();
    for row in rows {
        match put.execute(params_from_iter(row)) {
            Ok(_) => {}
            Err(error) if error.sqlite_error_code() == Some(ErrorCode::ConstraintViolation) => {
                left_out += 1;
                why = error.to_string();
            }
            Err(error) => return Err(error.into()),
        }
    }
    if left_out == 0 {
        return Ok(());
    }
    if TABLES_THAT_MUST_CARRY.contains(&table) {
        return Err(Error::CannotCarry {
            table: table.to_owned(),
            why,
        });
    }
    tracing::warn!(name: "store.rows_not_carried", table, left_out, why, "store.rows_not_carried");
    Ok(())
}

#[cfg(test)]
mod tests;
