#![deny(clippy::print_stdout, clippy::print_stderr)]

mod carry;
mod error;
mod mover;
mod restored;
mod revision;
mod schema;
mod untouched;
mod version_in_source;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use jiff::Timestamp;
use machines::{Machine, step};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use strum::{EnumIter, IntoEnumIterator};
use uuid::Uuid;

use crate::carry::{texts, without_triggers};
use crate::schema::{OpenRun, Understands, open_to_write};

pub use crate::carry::{Carry, Found, FoundRun, find, open_again, set_aside, shut, swap_in};
pub use crate::error::{Error, install_wf, is_a_refused_write};
pub use crate::mover::{Mover, Packed, mover_of};
pub use crate::restored::{MovedFolder, NewIds, restore_copy};
pub use crate::revision::{Revision, wfactory_rev};
pub use crate::schema::{
    BRANCH_TAG_BYTES, BRANCH_TAG_KEY, STORE_ID_KEY, VERSION as SCHEMA_VERSION, schema_with,
};
#[cfg(feature = "older-stores")]
pub use crate::schema::{
    copy_a_new_store_to, create_as_of, newest_migration_but_one, rewrite_as_of,
};
pub use crate::untouched::{Untouched, opened_by_untouched};
pub use crate::version_in_source::schema_version_in;

const ROWS_ARE_LOGGED_AFTER_KEY: &str = "rows_are_logged_after";

pub const OPEN_RETRIED_FOR: Duration = Duration::from_secs(5);

pub struct Store {
    conn: Connection,
    state_dir: PathBuf,
    id: Uuid,
    sessions_from: Uuid,
    migrated: bool,
    schema: i64,
    when_moved: WhenMoved,
    when_refused: WhenRefused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WhenRefused {
    Fail,
    GoOn { first_why: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhenMoved {
    EndTheProcess,
    ReportAnError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    pub found: i64,
    pub understood: i64,
}

impl std::fmt::Display for Moved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.found < 0 {
            return write!(
                f,
                "up --back shut the state database under this process, to move the run back to the wf build and store it had before"
            );
        }
        if self.is_older() {
            return write!(
                f,
                "the state database is at schema version {} and has not been upgraded yet to version {}, which this wf build understands: a command of this build that writes to the database upgrades it, or says why that must wait",
                self.found, self.understood
            );
        }
        write!(
            f,
            "the state database moved to schema version {} under this process, whose wf build understands {}: a newer wf build is in use and picks up what this process held",
            self.found, self.understood
        )
    }
}

const READ_ONCE_ASKED_FOR: &str = "the running build, read once asked for";
pub const MOVED_EXIT: u8 = os::LOOK_AGAIN_EXIT;

static BEFORE_ENDING: OnceLock<fn()> = OnceLock::new();

pub fn before_a_moved_store_ends(hook: fn()) {
    let _ = BEFORE_ENDING.set(hook);
}

impl Moved {
    fn is_older(self) -> bool {
        (0..self.understood).contains(&self.found)
    }

    pub fn log_the_end(self) {
        let next = if self.found < 0 {
            String::from(
                "The wf build the run goes back to picks up its work. If up --back stopped before it was done, run it again",
            )
        } else if self.is_older() {
            String::from("Start it again once the database is upgraded")
        } else {
            String::from(
                "A run on this wf build stays down until up from the newer wf build moves it there: this build cannot open the database again, and status shows the run first under what waits on the operator",
            )
        };
        let why = format!("{self}; this process ends with status {MOVED_EXIT}. {next}");
        tracing::error!(
            name: "store.moved",
            found = self.found,
            understood = self.understood,
            why,
            "store.moved"
        );
        if !tracing::dispatcher::has_been_set() {
            let _ = writeln!(std::io::stderr(), "store.moved: {why}");
        }
    }
}

fn end_the_process(moved: Moved) -> ! {
    moved.log_the_end();
    if let Some(hook) = BEFORE_ENDING.get() {
        hook();
    }
    std::process::exit(i32::from(MOVED_EXIT))
}

const STATEMENTS_KEPT_PREPARED: usize = 256;

fn keep_statements_prepared(conn: &Connection) -> rusqlite::Result<()> {
    conn.set_prepared_statement_cache_capacity(STATEMENTS_KEPT_PREPARED);
    let plans_hold_for_any_value = DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG;
    conn.set_db_config(plans_hold_for_any_value, true)?;
    Ok(())
}

fn open_read_only(path: &Path) -> Result<Connection, Error> {
    let mut conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_handler(Some(os::retry_while_busy))?;
    keep_statements_prepared(&conn)?;
    Ok(conn)
}

fn id_if_a_run_is_open(conn: &Connection) -> Result<Option<Uuid>, Error> {
    let runs_are_kept: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'run')",
        [],
        |row| row.get(0),
    )?;
    if !runs_are_kept {
        return Ok(None);
    }
    let open: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM run WHERE ended_at IS NULL)",
        [],
        |row| row.get(0),
    )?;
    open.then(|| schema::stored_id(conn)).transpose()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub id: Uuid,
    pub schema: i64,
}

pub fn identify(path: &Path) -> Result<Identity, Error> {
    let conn = open_read_only(path)?;
    Ok(Identity {
        id: schema::stored_id(&conn)?,
        schema: version_of(&conn)?,
    })
}

pub fn copy_to(live: &Path, copy: &Path) -> Result<(), Error> {
    open_read_only(live)?.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;
    Ok(())
}

pub fn write_back(live: &Path) -> Result<(), Error> {
    open_to_write(live)?.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}

pub type WhileNobodyWrites<'a> =
    &'a mut dyn FnMut(&Standing<'_>) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;

pub struct Standing<'a> {
    tx: &'a Transaction<'a>,
    path: &'a Path,
    schema: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRunsBuild {
    pub run: i64,
    pub build: os::Build,
    pub store_schema: i64,
    pub opens_the_store: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenedBy {
    ThisBuild,
    TheRunsBuild(OpenRunsBuild),
    Neither(NotOpened),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotOpened {
    pub found: i64,
    pub open_run: Option<i64>,
}

pub fn opened_by(live: &Path) -> Result<OpenedBy, Error> {
    opened_by_over(&open_read_only(live)?)
}

fn opened_by_over(conn: &Connection) -> Result<OpenedBy, Error> {
    let found = version_of(conn)?;
    if found < 0 {
        return Err(Error::MovingBack);
    }
    if found == schema::VERSION {
        return Ok(OpenedBy::ThisBuild);
    }
    let run = schema::standing_run(conn)?;
    let would_migrate = found < schema::VERSION;
    let is_this_builds = |hex: &str| os::Build::running().is_ok_and(|build| build.hex() == hex);
    let strands_no_run = run
        .as_ref()
        .is_none_or(|run| run.build.as_deref().is_some_and(is_this_builds));
    if would_migrate && strands_no_run {
        return Ok(OpenedBy::ThisBuild);
    }
    Ok(match runs_build_in(conn, found)? {
        Some(of) if of.opens_the_store => OpenedBy::TheRunsBuild(of),
        _ => OpenedBy::Neither(NotOpened {
            found,
            open_run: run.map(|run| run.id),
        }),
    })
}

pub fn open_runs_build(live: &Path) -> Result<Option<OpenRunsBuild>, Error> {
    let conn = open_read_only(live)?;
    let schema = version_of(&conn)?;
    runs_build_in(&conn, schema)
}

impl Standing<'_> {
    pub fn migrates(&self) -> bool {
        self.schema != schema::VERSION
    }

    pub fn sql(&self) -> &Connection {
        self.tx
    }

    pub fn copy_to(&self, copy: &Path) -> Result<(), Error> {
        copy_to(self.path, copy)
    }

    pub fn open_runs_build(&self) -> Result<Option<OpenRunsBuild>, Error> {
        runs_build_in(self.tx, self.schema)
    }
}

fn runs_build_in(conn: &Connection, store_schema: i64) -> Result<Option<OpenRunsBuild>, Error> {
    let Some(run) = schema::standing_run(conn)? else {
        return Ok(None);
    };
    let Some(hex) = run.build else {
        return Ok(None);
    };
    let build = os::Build::parse(&hex).ok_or(Error::Corrupt {
        table: "run",
        id: run.id,
        column: "build",
        value: hex,
    })?;
    Ok(Some(OpenRunsBuild {
        run: run.id,
        build,
        store_schema,
        opens_the_store: match run.understands {
            Understands::AtLeastTheStores => true,
            Understands::Schema(understood) => understood >= store_schema,
            Understands::OnlyAnOlderSchema => false,
        },
    }))
}

fn state_dir_of(path: &Path) -> PathBuf {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_owned()
}

fn version_of(conn: &Connection) -> Result<i64, Error> {
    Ok(conn
        .prepare_cached("PRAGMA user_version")?
        .query_row([], |row| row.get(0))?)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transition {
    pub id: i64,
    pub machine: String,
    pub subject: i64,
    pub at: Timestamp,
    pub from: String,
    pub event: String,
    pub to: String,
    pub actor: String,
    pub note: String,
    pub detail: Value,
}

struct Recorded {
    row: i64,
    saved_at: i64,
    machine: &'static str,
    subject: i64,
    from: String,
    event: String,
    to: String,
    actor: String,
    note: String,
    detail: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter)]
pub enum Unlogged {
    EarlierText,
    EndValue,
}

impl Unlogged {
    pub const fn field(self) -> &'static str {
        match self {
            Unlogged::EarlierText => "was",
            Unlogged::EndValue => "value",
        }
    }

    fn leave_out_of(self, detail: &mut Value) {
        if let Value::Object(fields) = detail {
            fields.remove(self.field());
        }
    }
}

pub fn detail_as_logged(mut detail: Value) -> Value {
    for unlogged in Unlogged::iter() {
        unlogged.leave_out_of(&mut detail);
    }
    detail
}

#[must_use = "a change that is not committed is rolled back and never logged"]
pub struct Change<'store> {
    tx: Transaction<'store>,
    recorded: Vec<Recorded>,
}

impl Store {
    pub fn open(path: &Path, id_if_new: Uuid) -> Result<Store, Error> {
        Store::open_with(path, id_if_new, OpenRun::KeepsItsSchema)
    }

    pub fn open_to_move_the_run(
        path: &Path,
        id_if_new: Uuid,
        while_nobody_writes: WhileNobodyWrites<'_>,
    ) -> Result<Store, Error> {
        let opened = schema::open_after(path, id_if_new, OpenRun::IsMoved, &mut |tx, schema| {
            while_nobody_writes(&Standing { tx, path, schema }).map_err(Error::BeforeTheMove)
        })?;
        Ok(Store::opened(path, opened))
    }

    fn open_with(path: &Path, id_if_new: Uuid, open_run: OpenRun) -> Result<Store, Error> {
        Ok(Store::opened(
            path,
            schema::open(path, id_if_new, open_run)?,
        ))
    }

    fn opened(path: &Path, (conn, id, migrated): (Connection, Uuid, bool)) -> Store {
        Store {
            sessions_from: restored::sessions_from(&conn).unwrap_or(id),
            conn,
            state_dir: state_dir_of(path),
            id,
            migrated,
            schema: schema::VERSION,
            when_moved: WhenMoved::EndTheProcess,
            when_refused: WhenRefused::Fail,
        }
    }

    pub fn open_to_show(path: &Path, id_if_new: Uuid) -> Result<Store, Error> {
        let going_on = |store: Store| Store {
            when_refused: WhenRefused::GoOn { first_why: None },
            ..store
        };
        match Store::open(path, id_if_new) {
            Err(Error::Sqlite(refused)) if is_a_refused_write(&refused) => {
                let opened = schema::open_with_no_shared_index(path)?;
                let mut store = going_on(Store::opened(path, opened));
                store.goes_on_after(&refused);
                Ok(store)
            }
            opened => opened.map(going_on),
        }
    }

    pub fn goes_on_after(&mut self, error: &rusqlite::Error) -> bool {
        let WhenRefused::GoOn { first_why } = &mut self.when_refused else {
            return false;
        };
        if !is_a_refused_write(error) {
            return false;
        }
        if first_why.is_none() {
            let why = error.to_string();
            tracing::warn!(name: "store.not_written", why, "store.not_written");
            *first_why = Some(why);
        }
        true
    }

    pub fn not_written(&self) -> Option<&str> {
        match &self.when_refused {
            WhenRefused::Fail => None,
            WhenRefused::GoOn { first_why } => first_why.as_deref(),
        }
    }

    pub fn open_reporting_moves(path: &Path, id_if_new: Uuid) -> Result<Store, Error> {
        Ok(Store {
            when_moved: WhenMoved::ReportAnError,
            ..Store::open(path, id_if_new)?
        })
    }

    pub fn open_as_it_stands(path: &Path, id_if_new: Uuid) -> Result<Store, Error> {
        match Store::open_reporting_moves(path, id_if_new) {
            Err(Error::RunOnAnotherBuild { .. }) => {}
            opened => return opened,
        }
        let conn = open_to_write(path)?;
        keep_statements_prepared(&conn)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.execute_batch(schema::RUNNING_BUILD)?;
        let found = version_of(&conn)?;
        if let Some(moved) = moved_in(&conn, found.clamp(1, schema::VERSION))? {
            return Err(Error::Moved(moved));
        }
        let id = schema::stored_id(&conn)?;
        Ok(Store {
            id,
            sessions_from: restored::sessions_from(&conn).unwrap_or(id),
            conn,
            state_dir: state_dir_of(path),
            migrated: false,
            schema: found,
            when_moved: WhenMoved::ReportAnError,
            when_refused: WhenRefused::Fail,
        })
    }

    pub fn read_a_copy(live: &Path, copy: &Path) -> Result<Store, Error> {
        copy_to(live, copy)?;
        let store = Store::open_with(copy, Uuid::nil(), OpenRun::IsMoved)?;
        store.conn.pragma_update(None, "query_only", true)?;
        Ok(store)
    }

    pub fn open_to_read(live: &Path) -> Result<Store, Error> {
        let conn = open_read_only(live)?;
        if let Some(moved) = moved_in(&conn, schema::VERSION)? {
            return Err(Error::Moved(moved));
        }
        conn.execute_batch(schema::RUNNING_BUILD)?;
        let id = schema::stored_id(&conn)?;
        Ok(Store {
            id,
            sessions_from: restored::sessions_from(&conn).unwrap_or(id),
            conn,
            state_dir: state_dir_of(live),
            migrated: false,
            schema: schema::VERSION,
            when_moved: WhenMoved::ReportAnError,
            when_refused: WhenRefused::Fail,
        })
    }

    pub fn id_while_a_run_is_open(live: &Path) -> Result<Option<Uuid>, Error> {
        id_if_a_run_is_open(&open_read_only(live)?)
    }

    pub fn open_run_keeps_stack_lander(live: &Path) -> Result<bool, Error> {
        let conn = open_read_only(live)?;
        if version_of(&conn)? < schema_with("run_stack_lander")? {
            return Ok(false);
        }
        Ok(conn
            .query_row(
                "SELECT stack_lander FROM run WHERE ended_at IS NULL",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    pub fn id_if_a_run_is_open(&self) -> Result<Option<Uuid>, Error> {
        id_if_a_run_is_open(self.sql()?)
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn migrated_on_open(&self) -> bool {
        self.migrated
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn sessions_from(&self) -> Uuid {
        self.sessions_from
    }

    pub fn tell_build(&self, build: &os::Build) -> Result<(), Error> {
        self.tells(build.hex())
    }

    pub fn tell_running_build_once_asked(&self) -> Result<(), Error> {
        self.tells(READ_ONCE_ASKED_FOR)
    }

    fn tells(&self, told: &str) -> Result<(), Error> {
        self.conn.execute("DELETE FROM temp.running_build", [])?;
        tell(&self.conn, told)
    }

    pub fn moved(&self) -> Result<Option<Moved>, Error> {
        moved_in(&self.conn, self.schema)
    }

    pub fn sql(&self) -> Result<&Connection, Error> {
        match self.moved()? {
            None => Ok(&self.conn),
            Some(moved) => Err(on_move(self.when_moved, moved)),
        }
    }

    pub fn last_row_before_rows_were_logged(&self) -> Result<Option<i64>, Error> {
        Ok(self
            .sql()?
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key = ?1",
                [ROWS_ARE_LOGGED_AFTER_KEY],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn read_only(&self) -> Result<Connection, Error> {
        let path = self
            .sql()?
            .path()
            .ok_or_else(|| rusqlite::Error::InvalidPath(self.state_dir.clone()))?;
        let conn = open_read_only(Path::new(path))?;
        conn.execute_batch(schema::RUNNING_BUILD)?;
        if let Some(told) = told(&self.conn)? {
            tell(&conn, &told)?;
        }
        Ok(conn)
    }

    pub fn change(&mut self) -> Result<Change<'_>, Error> {
        let (when_moved, schema) = (self.when_moved, self.schema);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(moved) = moved_in(&tx, schema)? {
            drop(tx);
            return Err(on_move(when_moved, moved));
        }
        Ok(Change {
            tx,
            recorded: Vec::new(),
        })
    }

    pub fn undo_an_unfinished_change(&self) -> Result<bool, Error> {
        let unfinished = !self.conn.is_autocommit();
        if unfinished {
            self.conn.execute_batch("ROLLBACK")?;
        }
        Ok(unfinished)
    }

    pub fn transitions(&self, machine: &str, subject: i64) -> Result<Vec<Transition>, Error> {
        transitions(self.sql()?, machine, subject)
    }
}

pub fn transitions(
    conn: &Connection,
    machine: &str,
    subject: i64,
) -> Result<Vec<Transition>, Error> {
    conn.prepare(
        "SELECT id, machine, subject, at, from_state, event, to_state, actor, note, detail
         FROM transition WHERE machine = ?1 AND subject = ?2 ORDER BY id",
    )?
    .query_map(params![machine, subject], TransitionRow::read)?
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .map(TransitionRow::into_transition)
    .collect()
}

pub fn told_build(conn: &Connection) -> Result<Option<String>, Error> {
    Ok(match told(conn)? {
        Some(told) if told == READ_ONCE_ASKED_FOR => os::Build::running()
            .ok()
            .map(|build| build.hex().to_owned()),
        hex_or_nothing => hex_or_nothing,
    })
}

fn told(conn: &Connection) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row("SELECT told FROM temp.running_build", [], |row| row.get(0))
        .optional()?)
}

fn tell(conn: &Connection, told: &str) -> Result<(), Error> {
    conn.execute("INSERT INTO temp.running_build (told) VALUES (?1)", [told])?;
    Ok(())
}

fn moved_in(conn: &Connection, understood: i64) -> Result<Option<Moved>, Error> {
    let found = version_of(conn)?;
    Ok((found != understood).then_some(Moved { found, understood }))
}

fn on_move(when_moved: WhenMoved, moved: Moved) -> Error {
    match when_moved {
        WhenMoved::EndTheProcess => end_the_process(moved),
        WhenMoved::ReportAnError => Error::Moved(moved),
    }
}

impl Change<'_> {
    pub fn sql(&self) -> &Connection {
        &self.tx
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one call carries every column of a transition row"
    )]
    pub fn transition<M: Machine>(
        &mut self,
        subject: i64,
        from: M,
        event: M::Event,
        actor: &str,
        note: &str,
        detail: Value,
        now: Timestamp,
    ) -> Result<M, Error> {
        let to = step(from, event)?;
        self.keep_the_last_row_before_rows_were_logged()?;
        self.tx.execute(
            "INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor, note, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                M::NAME,
                subject,
                now.as_millisecond(),
                from.to_string(),
                event.to_string(),
                to.to_string(),
                actor,
                note,
                detail.to_string()
            ],
        )?;
        self.recorded.push(Recorded {
            row: self.tx.last_insert_rowid(),
            saved_at: now.as_millisecond(),
            machine: M::NAME,
            subject,
            from: from.to_string(),
            event: event.to_string(),
            to: to.to_string(),
            actor: actor.to_owned(),
            note: note.to_owned(),
            detail,
        });
        Ok(to)
    }

    fn keep_the_last_row_before_rows_were_logged(&self) -> Result<(), Error> {
        self.tx
            .prepare_cached(
                "INSERT OR IGNORE INTO meta (key, value)
                 SELECT ?1, coalesce(max(id), 0) FROM transition",
            )?
            .execute([ROWS_ARE_LOGGED_AFTER_KEY])?;
        Ok(())
    }

    pub fn keep_out_of_the_log(&mut self, of_the_last_detail: Unlogged) {
        if let Some(recorded) = self.recorded.last_mut() {
            of_the_last_detail.leave_out_of(&mut recorded.detail);
        }
    }

    pub fn commit(self) -> Result<(), Error> {
        self.tx.commit()?;
        for recorded in self.recorded {
            tracing::info!(
                name: "transition",
                machine = recorded.machine,
                id = recorded.subject,
                from = recorded.from,
                event = recorded.event,
                to = recorded.to,
                actor = recorded.actor,
                note = recorded.note,
                detail = recorded.detail.to_string(),
                row = recorded.row,
                saved_at = recorded.saved_at,
                "transition"
            );
        }
        Ok(())
    }
}

struct TransitionRow {
    id: i64,
    machine: String,
    subject: i64,
    at: i64,
    from: String,
    event: String,
    to: String,
    actor: String,
    note: String,
    detail: String,
}

impl TransitionRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<TransitionRow> {
        Ok(TransitionRow {
            id: row.get(0)?,
            machine: row.get(1)?,
            subject: row.get(2)?,
            at: row.get(3)?,
            from: row.get(4)?,
            event: row.get(5)?,
            to: row.get(6)?,
            actor: row.get(7)?,
            note: row.get(8)?,
            detail: row.get(9)?,
        })
    }

    fn into_transition(self) -> Result<Transition, Error> {
        let corrupt = |column: &'static str, value: String| Error::Corrupt {
            table: "transition",
            id: self.id,
            column,
            value,
        };
        let at =
            Timestamp::from_millisecond(self.at).map_err(|_| corrupt("at", self.at.to_string()))?;
        let detail = serde_json::from_str(&self.detail)
            .map_err(|_| corrupt("detail", self.detail.clone()))?;
        Ok(Transition {
            id: self.id,
            machine: self.machine,
            subject: self.subject,
            at,
            from: self.from,
            event: self.event,
            to: self.to,
            actor: self.actor,
            note: self.note,
            detail,
        })
    }
}
