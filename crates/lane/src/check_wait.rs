use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use jiff::Timestamp;
use jobs::{Job, JobId, load_job};
use machines::Machine;
use machines::check_wait::{Event, State};
use machines::job;
use os::Process;
use rusqlite::{Connection, params};
use serde_json::json;
use store::{Change, Store};

use crate::Error;
use crate::check::{RunCheck, limit_ms, memory_cap};
use crate::files_copy::FilesCopy;
use crate::owner::{OwnerJobTag, OwnerScope};
use crate::tools::{CheckRunner, SESSION_ACTOR};
use crate::tree_asked::tree_mark;

const STARTS_LOCK: &str = "check-starts.lock";
const NOBODY_ELSE_WAITS: &str = "no session waits for the run any more";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedRun {
    pub started_by: String,
    pub since: Timestamp,
    pub elsewhere: Option<PathBuf>,
    pub files_changed_there: bool,
}

impl SharedRun {
    pub fn whose(&self) -> String {
        let place = self
            .elsewhere
            .as_ref()
            .map_or_else(String::new, |dir| format!(" in {}", dir.display()));
        format!("the session {}{place}", self.started_by)
    }

    pub(crate) fn note(&self) -> String {
        let changed = match self.files_changed_there {
            true => {
                " The files there changed while it ran: call run_check again for a verdict on the files here."
            }
            false => "",
        };
        format!(
            "This is the run {} started at {} on the same files, which this session waited for too.{changed}",
            self.whose(),
            self.since
        )
    }
}

#[derive(Debug)]
pub(crate) struct StartsHeld {
    file: File,
}

impl Drop for StartsHeld {
    fn drop(&mut self) {
        if let Err(error) = self.file.unlock() {
            tracing::warn!(name: "check.starts_not_let_go", why = %error, "check.starts_not_let_go");
        }
    }
}

pub(crate) fn hold_starts(state_dir: &Path) -> Result<StartsHeld, Error> {
    let path = state_dir.join(STARTS_LOCK);
    let failed = |what| {
        let path = path.clone();
        move |source| Error::Io { what, path, source }
    };
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(failed("open"))?;
    file.lock().map_err(failed("lock"))?;
    Ok(StartsHeld { file })
}

#[derive(Debug, Clone)]
struct Wait {
    id: i64,
    job: JobId,
    server: String,
    holder: Option<String>,
    checkout: PathBuf,
    process: Option<Process>,
    state: State,
}

const COLUMNS: &str = "id, job, server, holder, checkout, pid, process_started, state";

impl Wait {
    fn listed(
        sql: &Connection,
        filter: &str,
        values: impl rusqlite::Params,
    ) -> Result<Vec<Wait>, Error> {
        Ok(sql
            .prepare(&format!(
                "SELECT {COLUMNS} FROM check_wait WHERE {filter} ORDER BY id"
            ))?
            .query_map(values, |row| {
                let pid: Option<u32> = row.get(5)?;
                let started: Option<i64> = row.get(6)?;
                let state: String = row.get(7)?;
                Ok(Wait {
                    id: row.get(0)?,
                    job: JobId(row.get(1)?),
                    server: row.get(2)?,
                    holder: row.get(3)?,
                    checkout: PathBuf::from(row.get::<_, String>(4)?),
                    process: pid
                        .zip(started)
                        .map(|(pid, started)| Process { pid, started }),
                    state: State::from_str(&state).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            7,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    fn for_job(sql: &Connection, job: JobId) -> Result<Vec<Wait>, Error> {
        Wait::listed(sql, "job = ?1 AND state = 'waiting'", params![job.0])
    }

    fn ends(
        &self,
        change: &mut Change<'_>,
        event: Event,
        note: &str,
        now: Timestamp,
    ) -> Result<(), Error> {
        let detail = json!({ "job": self.job.0, "owner_session": self.server });
        let to = change.transition(self.id, self.state, event, SESSION_ACTOR, note, detail, now)?;
        change.sql().execute(
            "UPDATE check_wait SET state = ?2, ended_at = ?3 WHERE id = ?1",
            params![self.id, to.to_string(), now.as_millisecond()],
        )?;
        Ok(())
    }

    fn may_still_hear(&self) -> bool {
        self.process.is_none_or(|process| process.still_runs())
    }
}

pub(crate) struct Placed {
    pub(crate) tag: OwnerJobTag,
    pub(crate) checkout: PathBuf,
}

pub(crate) struct OwnWaits(BTreeMap<JobId, Vec<Wait>>);

impl OwnWaits {
    pub(crate) fn jobs(&self) -> impl Iterator<Item = JobId> {
        self.0.keys().copied()
    }

    pub(crate) fn hold(&self, job: JobId) -> bool {
        self.0.contains_key(&job)
    }

    pub(crate) fn began_by(&self, scope: &OwnerScope, job: JobId) -> bool {
        self.0
            .get(&job)
            .is_some_and(|waits| waits.iter().any(|wait| scope.is_ours(&wait.server)))
    }

    pub(crate) fn places(&self, tag: &OwnerJobTag, job: &Job) -> Vec<Placed> {
        let Some(waits) = self.0.get(&job.id) else {
            return vec![Placed {
                tag: tag.clone(),
                checkout: job.spec.dir.clone(),
            }];
        };
        let was_stopped = matches!(job.state, job::State::Stopping | job::State::Stopped);
        let mut latest: BTreeMap<String, &Wait> = BTreeMap::new();
        for wait in waits {
            latest.insert(tree_mark(&wait.checkout), wait);
        }
        latest
            .into_iter()
            .filter(|(_, wait)| was_stopped || wait.state != State::Left)
            .map(|(mark, wait)| Placed {
                tag: OwnerJobTag {
                    tree: Some(mark),
                    ..tag.clone()
                },
                checkout: wait.checkout.clone(),
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Leaves {
    ThisCheckout,
    EveryCheckout,
}

impl OwnerScope {
    fn waits_as(&self, wait: &Wait) -> bool {
        self.is_ours(&wait.server) || (self.holder.is_some() && wait.holder == self.holder)
    }

    fn is_here(&self, wait: &Wait) -> bool {
        tree_mark(&wait.checkout) == tree_mark(&self.checkout)
    }

    pub(crate) fn own_waits(&self, sql: &Connection) -> Result<OwnWaits, Error> {
        let servers: Vec<&String> = self.took_over_from.iter().chain([&self.server]).collect();
        let mut waits: BTreeMap<JobId, Vec<Wait>> = BTreeMap::new();
        for wait in Wait::listed(
            sql,
            "server IN (SELECT value FROM json_each(?1)) OR holder = ?2",
            params![serde_json::to_string(&servers)?, self.holder],
        )? {
            waits.entry(wait.job).or_default().push(wait);
        }
        Ok(OwnWaits(waits))
    }

    fn begin_to_wait(
        &self,
        change: &Change<'_>,
        job: JobId,
        checkout: &Path,
        now: Timestamp,
    ) -> Result<(), Error> {
        let process = Process::running(std::process::id());
        change.sql().execute(
            "INSERT INTO check_wait (job, server, holder, checkout, pid, process_started, began_at, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT DO NOTHING",
            params![
                job.0,
                self.server,
                self.holder,
                checkout.to_string_lossy(),
                process.map(|process| process.pid),
                process.map(|process| process.started),
                now.as_millisecond(),
                State::INITIAL.to_string()
            ],
        )?;
        Ok(())
    }

    pub(crate) fn wait_for_run(
        &self,
        store: &mut Store,
        job: JobId,
        now: Timestamp,
    ) -> Result<(), Error> {
        let waits = Wait::for_job(store.sql()?, job)?;
        if waits
            .iter()
            .any(|wait| wait.server == self.server && self.is_here(wait))
        {
            return Ok(());
        }
        let change = store.change()?;
        if !load_job(change.sql(), job)?.state.is_final() {
            self.begin_to_wait(&change, job, &self.checkout, now)?;
        }
        Ok(change.commit()?)
    }

    pub fn goes_on_waiting(&self, runner: &mut CheckRunner<'_>) -> Result<(), Error> {
        let now = runner.clock.now();
        let own = self.own_waits(runner.store.sql()?)?;
        for waits in own.0.into_values() {
            let left_open: Vec<Wait> = waits
                .into_iter()
                .filter(|wait| wait.state == State::Waiting && wait.server != self.server)
                .collect();
            let Some(job) = left_open.first().map(|wait| wait.job) else {
                continue;
            };
            let change = runner.store.change()?;
            if !load_job(change.sql(), job)?.state.is_final() {
                for wait in left_open {
                    self.begin_to_wait(&change, job, &wait.checkout, now)?;
                }
            }
            change.commit()?;
        }
        Ok(())
    }

    pub(crate) fn told_the_end(
        &self,
        store: &mut Store,
        job: JobId,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut change = store.change()?;
        for wait in Wait::for_job(change.sql(), job)? {
            if self.waits_as(&wait) && self.is_here(&wait) {
                wait.ends(&mut change, Event::TellTheEnd, "", now)?;
            }
        }
        Ok(change.commit()?)
    }

    pub(crate) fn leaves_it_to_others(
        &self,
        store: &mut Store,
        job: JobId,
        (leaves, why): (Leaves, &str),
        now: Timestamp,
    ) -> Result<bool, Error> {
        let mut change = store.change()?;
        let mut others = Vec::new();
        for wait in Wait::for_job(change.sql(), job)? {
            let is_left = self.waits_as(&wait)
                && match leaves {
                    Leaves::ThisCheckout => self.is_here(&wait),
                    Leaves::EveryCheckout => true,
                };
            if is_left {
                wait.ends(&mut change, Event::Leave, why, now)?;
            } else {
                others.push(wait);
            }
        }
        let still_waited_for = others.iter().any(Wait::may_still_hear);
        if !still_waited_for {
            for gone in others {
                gone.ends(
                    &mut change,
                    Event::FindItsServerGone,
                    NOBODY_ELSE_WAITS,
                    now,
                )?;
            }
        }
        change.commit()?;
        if still_waited_for {
            tracing::info!(
                name: "check.run_left_to_others",
                owner_session = self.server,
                job = job.0,
                why,
                "check.run_left_to_others"
            );
        }
        Ok(still_waited_for)
    }

    pub(crate) fn join_a_run(
        &self,
        runner: &mut CheckRunner<'_>,
        check: &RunCheck,
        files: &str,
        (given_up, waited_for_room): (&BTreeSet<JobId>, bool),
    ) -> Result<Option<Job>, Error> {
        let in_flight: Vec<JobId> = runner
            .store
            .sql()?
            .prepare(
                "SELECT run.job FROM owner_check_run AS run JOIN job ON job.id = run.job
                 WHERE run.check_name = ?1 AND run.command = ?2 AND run.started_on = ?3
                   AND run.verdict IS NULL AND job.ended_at IS NULL
                   AND run.time_limit_ms >= ?4
                   AND (run.memory_max IS NULL OR run.memory_max >= ?5)
                   AND EXISTS (SELECT 1 FROM check_wait WHERE job = run.job AND state = 'waiting')
                 ORDER BY run.job DESC",
            )?
            .query_map(
                params![
                    check.name,
                    serde_json::to_string(&check.command)?,
                    files,
                    limit_ms(check.time_limit),
                    memory_cap(check.memory_max)
                ],
                |row| row.get(0).map(JobId),
            )?
            .collect::<Result<_, _>>()?;
        for id in in_flight {
            if given_up.contains(&id) {
                continue;
            }
            let now = runner.clock.now();
            let job = runner.jobs().observe(id, now)?;
            if !OwnerScope::live(&job) || runner.jobs().under_another_runner(&job).is_some() {
                continue;
            }
            if self.runs_elsewhere(&job) && self.tree_of(&job.spec.dir).as_deref() != Some(files) {
                continue;
            }
            if waited_for_room && self.tree_of(&self.checkout).as_deref() != Some(files) {
                return Ok(None);
            }
            let change = runner.store.change()?;
            let is_waited_for = !Wait::for_job(change.sql(), id)?.is_empty();
            if !is_waited_for || !OwnerScope::live(&load_job(change.sql(), id)?) {
                continue;
            }
            self.begin_to_wait(&change, id, &self.checkout, now)?;
            change.commit()?;
            tracing::info!(
                name: "check.run_joined",
                owner_session = self.server,
                check = check.name,
                job = id.0,
                "check.run_joined"
            );
            return Ok(Some(job));
        }
        Ok(None)
    }

    pub(crate) fn runs_elsewhere(&self, job: &Job) -> bool {
        tree_mark(&job.spec.dir) != tree_mark(&self.checkout)
    }

    pub(crate) fn shared_run(&self, job: &Job) -> Option<SharedRun> {
        let tag = job.tag.as_deref().and_then(OwnerJobTag::parse)?;
        let by_this_session = self.started_with(&tag);
        let elsewhere = (self.runs_elsewhere(job) && FilesCopy::of_the_check_run_as(job).is_none())
            .then(|| job.spec.dir.clone());
        (!by_this_session || elsewhere.is_some()).then(|| SharedRun {
            started_by: tag.holder.unwrap_or(tag.server),
            since: job.launched_at,
            elsewhere,
            files_changed_there: false,
        })
    }
}
