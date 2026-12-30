use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::{JobId, UnderAnotherRunner};
use rusqlite::OptionalExtension;
use store::Store;
use tracker::{Unit, UnitId};

use crate::owner_calls::{CODEX_CALLS_ARE_NOT_READ, UnitsSpans};
use crate::session::{Ask, Conversation, SaidRecord, SessionRecord, Submission};
use crate::submit::Submitted;
use crate::tools::{JOB_TOOL, READ_INPUTS_TOOL, RUN_CHECK_TOOL, START_JOB_TOOL};
use crate::tries::{START_OVER_STEP, StartedOver};
use crate::workspace::{REBASE_STEP, Rebase, Workspace, is_whole_work_tree};
use crate::{Cx, Error, Stop, work_tree};

pub const DEFAULT_OWNER_LEASE: SignedDuration = SignedDuration::from_hours(24 * 7);
pub const TAKE_TOOL: &str = "take";
pub const T3_THREAD_VAR: &str = "T3CODE_THREAD_ID";
pub const CLAUDE_SESSION_VAR: &str = "CLAUDE_CODE_SESSION_ID";
pub const CODEX_THREAD_VAR: &str = "CODEX_THREAD_ID";
pub const LAUNCHED_BY_VAR: &str = "CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS";
pub const VARS_THAT_NAME_A_CONVERSATION: [&str; 4] = [
    T3_THREAD_VAR,
    CLAUDE_SESSION_VAR,
    CODEX_THREAD_VAR,
    LAUNCHED_BY_VAR,
];
pub const T3_HOLDER_PREFIX: &str = "t3-thread-";
pub const CLAUDE_HOLDER_PREFIX: &str = "claude-session-";
pub const CODEX_HOLDER_PREFIX: &str = "codex-thread-";
pub const CODEX_APP: &str = "codex";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIds {
    pub session: Option<String>,
    pub thread: Option<String>,
    pub codex_thread: Option<String>,
    pub parent: Option<String>,
    pub t3_home: Option<PathBuf>,
    pub claude_projects: Option<PathBuf>,
}

impl SessionIds {
    pub fn of(vars: impl Fn(&str) -> Option<String>) -> SessionIds {
        let set = |name: &str| vars(name).filter(|value| !value.trim().is_empty());
        SessionIds {
            session: set(CLAUDE_SESSION_VAR),
            thread: set(T3_THREAD_VAR),
            codex_thread: None,
            parent: None,
            t3_home: crate::t3::t3_home(&vars),
            claude_projects: crate::claude::projects_dir(|name| set(name).map(PathBuf::from)),
        }
    }

    pub fn of_a_command(vars: impl Fn(&str) -> Option<String>) -> SessionIds {
        SessionIds {
            codex_thread: vars(CODEX_THREAD_VAR).filter(|id| !id.trim().is_empty()),
            ..SessionIds::of(vars)
        }
    }

    pub fn on_record(
        state: &rusqlite::Connection,
        app: &str,
        session: &str,
    ) -> Result<SessionIds, tracker::Error> {
        let recorded = tracker::opened_session(state, app, session)?;
        Ok(SessionIds {
            parent: recorded.and_then(|recorded| recorded.parent),
            ..SessionIds::of(|name| std::env::var(name).ok()).of_a_session_in(app, session)
        })
    }

    pub fn of_a_session_in(self, app: &str, session: &str) -> SessionIds {
        let id = Some(session.to_owned());
        let (session, codex_thread) = match app {
            CODEX_APP => (None, id),
            _ => (id, None),
        };
        SessionIds {
            session,
            codex_thread,
            ..self
        }
    }

    pub fn are_in_the_environment(&self) -> bool {
        self.session.is_some() || self.thread.is_some()
    }

    pub fn wait_for_a_call_to_name_them(&self) -> bool {
        !self.are_in_the_environment() && self.codex_thread.is_none()
    }

    pub fn thread_it_speaks_for(&self) -> Option<&str> {
        match self.parent {
            Some(_) => None,
            None => self.thread.as_deref(),
        }
    }

    pub fn name_both_its_commands_and_its_tools_give(&self) -> Option<String> {
        let named = |prefix: &str, id: &Option<String>| {
            let id = id.as_deref()?;
            Some(format!("{prefix}{id}"))
        };
        named(CODEX_HOLDER_PREFIX, &self.codex_thread)
            .or_else(|| named(CLAUDE_HOLDER_PREFIX, &self.session))
            .or_else(|| named(T3_HOLDER_PREFIX, &self.thread))
    }

    pub fn holder(&self) -> Option<String> {
        match (
            self.thread_it_speaks_for(),
            &self.session,
            &self.codex_thread,
        ) {
            (Some(thread), _, _) => Some(format!("{T3_HOLDER_PREFIX}{thread}")),
            (None, Some(session), _) => Some(format!("{CLAUDE_HOLDER_PREFIX}{session}")),
            (None, None, Some(thread)) => Some(format!("{CODEX_HOLDER_PREFIX}{thread}")),
            (None, None, None) => None,
        }
    }
}

pub fn launched_by(vars: impl Fn(&str) -> Option<String>) -> Vec<String> {
    vars(LAUNCHED_BY_VAR)
        .unwrap_or_default()
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn held_by_a_session(holder: &str) -> bool {
    [T3_HOLDER_PREFIX, CLAUDE_HOLDER_PREFIX, CODEX_HOLDER_PREFIX]
        .iter()
        .any(|prefix| holder.starts_with(prefix))
}

#[derive(Debug, Clone)]
pub struct TakenBy {
    pub holder: String,
    pub checkout: PathBuf,
    pub ids: SessionIds,
    pub handover: Arc<Handover>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompted {
    pub unit: Unit,
    pub attempt: u32,
    pub effect: i64,
    pub session: String,
    pub prompt: String,
    pub ask: Ask,
    pub workspace: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutOfReach {
    pub job: JobId,
    pub under: UnderAnotherRunner,
}

impl OutOfReach {
    pub fn is_still_out_of_reach_of(&self, os: &dyn os::Os) -> bool {
        os::runner_in_a_word(os) != self.under.started_under
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Handing {
    #[default]
    Nothing,
    Running {
        unit: UnitId,
        attempt: u32,
        out_of_reach: Option<Box<OutOfReach>>,
    },
    Prompt(Box<Prompted>),
    Ended {
        unit: UnitId,
        attempt: u32,
        how: String,
        heard: bool,
    },
}

impl Handing {
    pub fn running(unit: UnitId, attempt: u32) -> Handing {
        Handing::Running {
            unit,
            attempt,
            out_of_reach: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Handover {
    now: Mutex<Handing>,
    changed: Condvar,
    pub units_spans: UnitsSpans,
}

impl Handover {
    pub fn new() -> Handover {
        Handover::default()
    }

    pub fn set(&self, handing: Handing) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = handing;
        self.changed.notify_all();
    }

    pub fn waits_on_a_job_out_of_reach(&self, target: (UnitId, u32), job: Option<Box<OutOfReach>>) {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        if let Handing::Running {
            unit,
            attempt,
            out_of_reach,
        } = &mut *now
            && (*unit, *attempt) == target
            && *out_of_reach != job
        {
            *out_of_reach = job;
            self.changed.notify_all();
        }
    }

    pub fn now(&self) -> Handing {
        self.now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn can_change_servers(&self) -> bool {
        matches!(
            self.now(),
            Handing::Nothing | Handing::Ended { heard: true, .. }
        )
    }

    pub fn wait_while(&self, still: impl Fn(&Handing) -> bool, at_most: Duration) -> Handing {
        let now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let (now, _) = self
            .changed
            .wait_timeout_while(now, at_most, |handing| still(handing))
            .unwrap_or_else(PoisonError::into_inner);
        now.clone()
    }

    pub fn hear_ending(&self, unit: UnitId, attempt: u32) -> Option<String> {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        Self::heard(&mut now, (unit, attempt))
    }

    pub fn unheard_ending(&self, at_most: Duration) -> Option<String> {
        let now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let target = match &*now {
            Handing::Running { unit, attempt, .. }
            | Handing::Ended {
                unit,
                attempt,
                heard: false,
                ..
            } => (*unit, *attempt),
            Handing::Ended { heard: true, .. } | Handing::Prompt(_) | Handing::Nothing => {
                return None;
            }
        };
        let (mut now, _) = self
            .changed
            .wait_timeout_while(now, at_most, |handing| {
                matches!(handing, Handing::Running { unit, attempt, .. } if (*unit, *attempt) == target)
            })
            .unwrap_or_else(PoisonError::into_inner);
        Self::heard(&mut now, target)
    }

    fn heard(now: &mut Handing, target: (UnitId, u32)) -> Option<String> {
        match now {
            Handing::Ended {
                unit,
                attempt,
                how,
                heard,
            } if (*unit, *attempt) == target && !*heard => {
                *heard = true;
                Some(how.clone())
            }
            _ => None,
        }
    }
}

pub const OWNERS_FOOTER: &str = "

---
{where}When the work is done, commit it, then call the `submit` tool once with `outcome` `done` and a `report` of what you did. The commit judged is the head of the tree, and `submit` refuses a tree with changes not committed. Do not change the tree again until `submit` answers: it waits while the harness checks the work, then answers with what the unit's program says next, which may be another prompt like this one, or how the unit ended. If it answers that the program is still running, call `take` with no unit to keep waiting.
Other outcomes: `cant` if it cannot be done, with `report` saying why: the unit goes to the operator as stuck. `hands_back` gives the unit back to the lanes, with `report` saying why; it does not count as an attempt.
{checks}{jobs}{inputs}";

pub fn prompt_for_owners_session(asked: &str, ask: &Ask, tree: &Path, checkout: &Path) -> String {
    let place = if os::is_same_folder(tree, checkout) {
        String::new()
    } else {
        format!(
            "Work in {}: this attempt's work tree, which the harness made before this session took the unit. Commit there.\n",
            tree.display()
        )
    };
    let checks = match ask.may_run.as_slice() {
        [] => String::new(),
        checks => format!(
            "Before you submit, run the checks with the `{RUN_CHECK_TOOL}` tool: it runs the exact command the harness checks the work with, as a job of its own. When it answers that a check is still running, call it again with the same check. Checks: {}.\n",
            checks
                .iter()
                .map(|check| format!("`{}`", check.name))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let jobs = match ask.may_start.as_slice() {
        [] => String::new(),
        runs => format!(
            "A long job is started with the `{START_JOB_TOOL}` tool and followed with the `{JOB_TOOL}` tool, never by polling with sleep. When nothing is left to do until one ends, `submit` `waits` with its id as `job`, and in `report` what you will do with its result: the job runs on, the unit waits for it, and this session holds no unit. Once the job has ended, call `{TAKE_TOOL}` with the unit again to go on in the same work tree with how it ended, unless a lane took it first. Jobs: {}.\n",
            runs.iter()
                .map(|run| format!("`{}` (limit {:#})", run.name, run.time_limit))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let inputs = match ask.read_first.as_slice() {
        [] => String::new(),
        _ => format!("The `{READ_INPUTS_TOOL}` tool returns every gathered input in one call.\n"),
    };
    let footer = OWNERS_FOOTER
        .replace("{where}", &place)
        .replace("{checks}", &checks)
        .replace("{jobs}", &jobs)
        .replace("{inputs}", &inputs);
    format!("{asked}{}", footer.trim_end())
}

impl Cx<'_> {
    pub(crate) fn hand_session(
        &mut self,
        taken: &TakenBy,
        workspace: &Workspace,
        ask: &Ask,
        in_flight: crate::journal::InFlight,
    ) -> Result<SessionRecord, Stop> {
        let asked = format!("{}{}", ask.asked(), self.told_of_brought_commits()?);
        let prompt = prompt_for_owners_session(&asked, ask, &workspace.path, &taken.checkout);
        let spans = &taken.handover.units_spans;
        spans.prompted(self.step_started_at(in_flight.effect)?);
        taken.handover.set(Handing::Prompt(Box::new(Prompted {
            unit: self.unit.clone(),
            attempt: self.attempt,
            effect: in_flight.effect,
            session: taken.ids.session.clone().unwrap_or_default(),
            prompt,
            ask: ask.clone(),
            workspace: workspace.path.clone(),
        })));
        tracing::info!(
            name: "session.handed",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = in_flight.effect,
            holder = taken.holder,
            resuming = in_flight.resuming,
            "session.handed"
        );
        let submission = self.owners_submission(in_flight.effect).inspect_err(|_| {
            if !matches!(self.store.moved(), Ok(Some(_))) {
                spans.never_copied();
            }
        })?;
        taken
            .handover
            .set(Handing::running(self.unit.id, self.attempt));
        let now = self.clock.now();
        let tool_calls = self.copy_owners_calls(taken, in_flight.effect)?;
        self.stop_runs_of_session(in_flight.effect, crate::tools::SESSION_SUBMITTED, now)?;
        let report = submission.report;
        let said = match submission.outcome {
            Submitted::Done => {
                let trees = self.hold_tree_while_claimed()?;
                self.number_what_a_session_left(
                    &self.git(),
                    &trees,
                    &workspace.path,
                    in_flight.seq,
                )?;
                let commit = self.git().head(&workspace.path).map_err(Error::from)?;
                drop(trees);
                SaidRecord::Done { commit, report }
            }
            Submitted::Cant => SaidRecord::Cant { why: report },
            Submitted::HandsBack => SaidRecord::HandsBack { why: report },
            Submitted::Waits => match submission.job {
                Some(job) => SaidRecord::Waits {
                    started: self.started_by_session(in_flight.effect, job, &ask.may_start)?,
                    report,
                },
                None => SaidRecord::Lost {
                    how: format!(
                        "a session someone opened submitted waits naming no job: {report}"
                    ),
                },
            },
            other => SaidRecord::Lost {
                how: format!(
                    "a session someone opened submitted {}, which it is not offered: {report}",
                    other.stored()
                ),
            },
        };
        tracing::info!(
            name: "session.ended",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = in_flight.effect,
            said = said.name(),
            session = taken.ids.session,
            thread = taken.ids.thread,
            holder = taken.holder,
            workspace = %workspace.path.display(),
            tool_calls,
            "session.ended"
        );
        Ok(SessionRecord {
            owner: Some(Box::new(Conversation::of_an_owners_session(
                &workspace.path,
            ))),
            said,
            job: None,
            kept: None,
            session: taken.ids.session.clone(),
            thread: taken.ids.thread.clone(),
            lost_tools: false,
        })
    }

    fn owners_submission(&self, effect: i64) -> Result<Submission, Stop> {
        loop {
            self.fenced(self.store.sql()?)?;
            self.unless_the_owner_stops_it()?;
            if let Some(submission) = self.take_submission(effect)? {
                return Ok(submission);
            }
            self.clock.sleep(self.settings.poll);
        }
    }

    fn step_started_at(&self, effect: i64) -> Result<Timestamp, Error> {
        let started: i64 = self.store.sql()?.query_row(
            "SELECT started_at FROM effect WHERE id = ?1",
            [effect],
            |row| row.get(0),
        )?;
        Timestamp::from_millisecond(started).map_err(|_| Error::Corrupt {
            effect,
            column: "effect.started_at",
            value: started.to_string(),
        })
    }

    fn copy_owners_calls(&self, taken: &TakenBy, effect: i64) -> Result<Option<usize>, Error> {
        let ids = &taken.ids;
        let thread = ids.thread.as_deref();
        let session = match thread {
            Some(_) => None,
            None => ids.session.as_deref(),
        };
        if let Some(why) = ids.forgotten_on_request(self.state_dir) {
            taken.handover.units_spans.never_copied();
            self.log_calls_not_copied((thread, session), None, &why);
            return Ok(None);
        }
        let from = self.step_started_at(effect)?;
        let to = self
            .submitted_at(effect)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        let copied = match (thread, session) {
            (Some(thread), _) => crate::t3::thread_calls(ids.t3_home.as_deref(), thread, from, to)
                .map_err(|not_copied| not_copied.to_string()),
            (None, Some(session)) => crate::claude_calls::session_calls(
                self.clock,
                ids.claude_projects.as_deref(),
                session,
                from,
                to,
            )
            .map_err(|not_copied| not_copied.to_string()),
            (None, None) => {
                if ids.codex_thread.is_some() {
                    taken.handover.units_spans.never_copied();
                    self.log_calls_not_copied((None, None), None, CODEX_CALLS_ARE_NOT_READ);
                }
                return Ok(None);
            }
        };
        match copied {
            Ok(copied) => {
                for not_copied in &copied.subagents_not_copied {
                    self.log_calls_not_copied(
                        (thread, session),
                        not_copied.subagent.as_deref(),
                        &not_copied.why,
                    );
                }
                if !copied.not_understood.is_empty() {
                    tracing::warn!(
                        name: "session.calls_not_understood",
                        unit = self.unit.id.0,
                        attempt = self.attempt,
                        thread,
                        session,
                        items = copied.not_understood.join(", "),
                        "session.calls_not_understood"
                    );
                }
                let secrets = crate::secrets_near([
                    taken.checkout.as_path(),
                    &work_tree(self.state_dir, self.unit.id, self.attempt),
                ]);
                for (subagent, n, tool) in copied.each_with_its_subagent() {
                    tracing::debug!(
                        name: "session.tool",
                        unit = self.unit.id.0,
                        attempt = self.attempt,
                        thread,
                        session,
                        subagent = subagent.map(|subagent| subagent.id.as_str()),
                        subagent_type = subagent.and_then(|subagent| subagent.agent_type.as_deref()),
                        n,
                        tool = tool.name,
                        input = tool.input_to_keep(&secrets),
                        refused = crate::CallRefused::to_log(&tool.refusals),
                        "session.tool"
                    );
                }
                taken.handover.units_spans.copied_until(to);
                Ok(Some(copied.calls.len()))
            }
            Err(not_copied) => {
                taken.handover.units_spans.never_copied();
                self.log_calls_not_copied((thread, session), None, &not_copied);
                Ok(None)
            }
        }
    }

    fn log_calls_not_copied(
        &self,
        (thread, session): (Option<&str>, Option<&str>),
        subagent: Option<&str>,
        why: &str,
    ) {
        tracing::warn!(
            name: "session.calls_not_copied",
            unit = self.unit.id.0,
            attempt = self.attempt,
            thread,
            session,
            subagent,
            why,
            "session.calls_not_copied"
        );
    }

    pub(crate) fn own_tree(&mut self, recorded: Workspace) -> Result<Workspace, Stop> {
        let Some(holder) = recorded.held_by.clone() else {
            return Ok(recorded);
        };
        if self.previewing {
            return Ok(recorded);
        }
        let path = work_tree(self.state_dir, self.unit.id, self.attempt);
        let git = self.git();
        let made = if is_whole_work_tree(&git, &self.repo.root, &path)? {
            Workspace {
                head: git.head(&path).map_err(Error::from)?,
                path,
                branch: recorded.branch.clone(),
                base: recorded.base.clone(),
                held_by: None,
            }
        } else {
            let commit = self.last_work_commit()?.unwrap_or(recorded.head.clone());
            let made = self.make_detached_workspace(path, &commit)?;
            self.prepare(&made)?;
            Workspace {
                branch: recorded.branch.clone(),
                base: recorded.base.clone(),
                ..made
            }
        };
        tracing::info!(
            name: "workspace.taken_over",
            unit = self.unit.id.0,
            attempt = self.attempt,
            from = %recorded.path.display(),
            held_by = holder,
            path = %made.path.display(),
            head = made.head,
            "workspace.taken_over"
        );
        Ok(made)
    }

    fn last_work_commit(&self) -> Result<Option<String>, Error> {
        let mut query = self.store.sql()?.prepare(
            "SELECT kind, result FROM effect WHERE unit = ?1 AND attempt = ?2
             AND kind IN ('session', ?3, ?4) AND result IS NOT NULL ORDER BY seq DESC",
        )?;
        let mut results = query.query(rusqlite::params![
            self.unit.id.0,
            self.attempt,
            REBASE_STEP,
            START_OVER_STEP
        ])?;
        while let Some(row) = results.next()? {
            let result: String = row.get(1)?;
            let kind: String = row.get(0)?;
            if kind == START_OVER_STEP {
                if let Ok(StartedOver { head }) = serde_json::from_str(&result) {
                    return Ok(Some(head));
                }
            } else if kind == REBASE_STEP {
                if let Ok(Rebase::Onto { head, .. }) = serde_json::from_str(&result) {
                    return Ok(Some(head));
                }
            } else if let Ok(SessionRecord {
                said: SaidRecord::Done { commit, .. },
                ..
            }) = serde_json::from_str(&result)
            {
                return Ok(Some(commit));
            }
        }
        Ok(None)
    }
}

pub fn unit_with_key(store: &Store, key: &str) -> Result<Option<UnitId>, Error> {
    Ok(store
        .sql()?
        .query_row(
            "SELECT id FROM unit WHERE key = ?1 AND state != 'dropped' ORDER BY id DESC LIMIT 1",
            [key],
            |row| row.get(0).map(UnitId),
        )
        .optional()?)
}

pub fn units_of_issue_number(store: &Store, number: u64) -> Result<Vec<UnitId>, Error> {
    let mut newest_of_each_issue = store.sql()?.prepare_cached(
        "SELECT id, key FROM unit WHERE key GLOB ?1 || '*#' || ?2
         ORDER BY state = 'dropped', id DESC",
    )?;
    let rows = newest_of_each_issue.query_map(
        rusqlite::params![crate::GITHUB_KEY_PREFIX, number.to_string()],
        |row| Ok((UnitId(row.get(0)?), row.get::<_, String>(1)?)),
    )?;
    let mut found: Vec<(UnitId, String)> = Vec::new();
    for row in rows {
        let (id, key) = row?;
        if !found.iter().any(|(_, known)| *known == key) {
            found.push((id, key));
        }
    }
    Ok(found.into_iter().map(|(id, _)| id).collect())
}

pub fn step_in_flight(store: &Store, unit: UnitId, attempt: u32) -> Result<Option<String>, Error> {
    Ok(store
        .sql()?
        .query_row(
            "SELECT kind FROM effect WHERE unit = ?1 AND attempt = ?2 AND result IS NULL ORDER BY seq DESC LIMIT 1",
            rusqlite::params![unit.0, attempt],
            |row| row.get(0),
        )
        .optional()?)
}
