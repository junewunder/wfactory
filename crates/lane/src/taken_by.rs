use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use jiff::SignedDuration;
use rusqlite::OptionalExtension;
use store::Store;
use tracker::{Unit, UnitId};

use crate::gather::read_first_section;
use crate::session::{Ask, SaidRecord, SessionRecord};
use crate::submit::Submitted;
use crate::tools::{JOB_TOOL, READ_INPUTS_TOOL, RUN_CHECK_TOOL, START_JOB_TOOL};
use crate::workspace::{DETACHED, REBASE_STEP, Rebase, Workspace};
use crate::{Cx, Error, Stop, work_tree};

pub const DEFAULT_OWNER_LEASE: SignedDuration = SignedDuration::from_hours(24 * 7);
pub const TAKE_TOOL: &str = "take";
pub const T3_THREAD_VAR: &str = "T3CODE_THREAD_ID";
pub const CLAUDE_SESSION_VAR: &str = "CLAUDE_CODE_SESSION_ID";
pub const T3_HOLDER_PREFIX: &str = "t3-thread-";
pub const CLAUDE_HOLDER_PREFIX: &str = "claude-session-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIds {
    pub session: Option<String>,
    pub thread: Option<String>,
    pub t3_home: Option<PathBuf>,
}

impl SessionIds {
    pub fn of(vars: impl Fn(&str) -> Option<String>) -> SessionIds {
        let set = |name: &str| vars(name).filter(|value| !value.trim().is_empty());
        SessionIds {
            session: set(CLAUDE_SESSION_VAR),
            thread: set(T3_THREAD_VAR),
            t3_home: crate::t3::t3_home(&vars),
        }
    }

    pub fn holder(&self) -> Option<String> {
        match (&self.thread, &self.session) {
            (Some(thread), _) => Some(format!("{T3_HOLDER_PREFIX}{thread}")),
            (None, Some(session)) => Some(format!("{CLAUDE_HOLDER_PREFIX}{session}")),
            (None, None) => None,
        }
    }
}

pub fn held_by_a_session(holder: &str) -> bool {
    holder.starts_with(T3_HOLDER_PREFIX) || holder.starts_with(CLAUDE_HOLDER_PREFIX)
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
    pub prompt: String,
    pub ask: Ask,
    pub workspace: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Handing {
    #[default]
    Nothing,
    Running {
        unit: UnitId,
        attempt: u32,
    },
    Prompt(Box<Prompted>),
    Ended {
        unit: UnitId,
        attempt: u32,
        how: String,
        heard: bool,
    },
}

#[derive(Debug, Default)]
pub struct Handover {
    now: Mutex<Handing>,
    changed: Condvar,
}

impl Handover {
    pub fn new() -> Handover {
        Handover::default()
    }

    pub fn set(&self, handing: Handing) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = handing;
        self.changed.notify_all();
    }

    pub fn now(&self) -> Handing {
        self.now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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
            Handing::Running { unit, attempt }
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
                matches!(handing, Handing::Running { unit, attempt } if (*unit, *attempt) == target)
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
Other outcomes: `cant` if it cannot be done, with `report` saying why: the unit goes to the owner as stuck. `hands_back` gives the unit back to the lanes, with `report` saying why; it does not count as an attempt.
{checks}{jobs}{inputs}";

pub fn prompt_for_owners_session(asked: &str, ask: &Ask, tree: &Path, checkout: &Path) -> String {
    let place = if same_dir(tree, checkout) {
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
            "A long job is started with the `{START_JOB_TOOL}` tool and followed with the `{JOB_TOOL}` tool, never by polling with sleep. Jobs: {}.\n",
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

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

impl Cx<'_> {
    pub(crate) fn hand_session(
        &mut self,
        taken: &TakenBy,
        workspace: &Workspace,
        ask: &Ask,
        in_flight: crate::journal::InFlight,
    ) -> Result<SessionRecord, Stop> {
        let asked = format!("{}{}", ask.prompt, read_first_section(&ask.read_first));
        let prompt = prompt_for_owners_session(&asked, ask, &workspace.path, &taken.checkout);
        taken.handover.set(Handing::Prompt(Box::new(Prompted {
            unit: self.unit.clone(),
            attempt: self.attempt,
            effect: in_flight.effect,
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
        let submission = loop {
            self.fenced(self.store.sql()?)?;
            if let Some(submission) = self.take_submission(in_flight.effect)? {
                break submission;
            }
            self.clock.sleep(self.settings.poll);
        };
        taken.handover.set(Handing::Running {
            unit: self.unit.id,
            attempt: self.attempt,
        });
        let now = self.clock.now();
        let tool_calls = self.copy_threads_calls(taken, in_flight.effect)?;
        self.stop_runs_of_session(in_flight.effect, crate::tools::SESSION_SUBMITTED, now)?;
        let report = submission.report;
        let said = match submission.outcome {
            Submitted::Done => SaidRecord::Done {
                commit: self.git().head(&workspace.path).map_err(Error::from)?,
                report,
            },
            Submitted::Cant => SaidRecord::Cant { why: report },
            Submitted::HandsBack => SaidRecord::HandsBack { why: report },
            other => SaidRecord::Lost {
                how: format!(
                    "the owner's session submitted {}, which it is not offered: {report}",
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
            owner: None,
            said,
            job: None,
            kept: None,
            session: taken.ids.session.clone(),
            thread: taken.ids.thread.clone(),
        })
    }

    fn copy_threads_calls(&self, taken: &TakenBy, effect: i64) -> Result<Option<usize>, Error> {
        let Some(thread) = &taken.ids.thread else {
            return Ok(None);
        };
        let (started, submitted): (i64, i64) = self.store.sql()?.query_row(
            "SELECT effect.started_at, submission.at FROM effect JOIN submission ON submission.effect = effect.id WHERE effect.id = ?1",
            [effect],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let at = |millis: i64, column: &'static str| {
            jiff::Timestamp::from_millisecond(millis).map_err(|_| Error::Corrupt {
                effect,
                column,
                value: millis.to_string(),
            })
        };
        let from = at(started, "effect.started_at")?;
        let to = at(submitted, "submission.at")?;
        match crate::t3::thread_calls(taken.ids.t3_home.as_deref(), thread, from, to) {
            Ok(copied) => {
                if !copied.not_understood.is_empty() {
                    tracing::warn!(
                        name: "session.calls_not_understood",
                        unit = self.unit.id.0,
                        attempt = self.attempt,
                        thread,
                        items = copied.not_understood.join(", "),
                        "session.calls_not_understood"
                    );
                }
                let calls = copied.calls;
                for (n, tool) in calls.iter().enumerate() {
                    tracing::debug!(
                        name: "session.tool",
                        unit = self.unit.id.0,
                        attempt = self.attempt,
                        thread,
                        n,
                        tool = tool.name,
                        input = tool.input,
                        "session.tool"
                    );
                }
                Ok(Some(calls.len()))
            }
            Err(not_copied) => {
                tracing::warn!(
                    name: "session.calls_not_copied",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    thread,
                    why = %not_copied,
                    "session.calls_not_copied"
                );
                Ok(None)
            }
        }
    }

    pub(crate) fn sessions_workspace(&self, taken: &TakenBy) -> Result<Workspace, Error> {
        let git = self.git();
        let root = &self.repo.root;
        let objects = |dir: &Path| -> Result<String, Error> {
            let common = git.run(
                dir,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )?;
            Ok(std::fs::canonicalize(&common)
                .map_or(common, |path| path.to_string_lossy().into_owned()))
        };
        let (checkout_objects, factory_objects) = (objects(&taken.checkout)?, objects(root)?);
        if checkout_objects != factory_objects {
            return Err(Error::NotTheFactorysObjects {
                checkout: taken.checkout.clone(),
                checkout_objects,
                factory: root.clone(),
                factory_objects,
            });
        }
        git.run(root, &["fetch", "-q", &self.repo.remote])?;
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        let branch = git.run(&taken.checkout, &["rev-parse", "--abbrev-ref", "HEAD"])?;
        let base = git.run(root, &["rev-parse", &upstream])?;
        if branch == self.repo.branch {
            let ahead = git.run(
                &taken.checkout,
                &["rev-list", "--count", &format!("{base}..HEAD")],
            )?;
            if ahead != "0" {
                return Err(Error::SessionAheadOfFactory {
                    unit: self.unit.id,
                    branch,
                    upstream,
                    ahead,
                    checkout: taken.checkout.clone(),
                });
            }
        }
        let branch = if branch == DETACHED || branch == self.repo.branch {
            String::from(DETACHED)
        } else {
            branch
        };
        if branch != DETACHED
            && let Some(other) = open_unit_on_branch(self.store, self.unit.id, &branch)?
        {
            return Err(Error::SessionBranchInUse {
                unit: self.unit.id,
                other,
                branch,
                checkout: taken.checkout.clone(),
            });
        }
        Ok(Workspace {
            base,
            head: git.head(&taken.checkout)?,
            path: taken.checkout.clone(),
            branch,
            held_by: Some(taken.holder.clone()),
        })
    }

    pub(crate) fn own_tree(&mut self, recorded: Workspace) -> Result<Workspace, Stop> {
        let Some(holder) = recorded.held_by.clone() else {
            return Ok(recorded);
        };
        if let Some(taken) = self.taken_by
            && taken.holder == holder
        {
            if !same_dir(&recorded.path, &taken.checkout) {
                return Err(Stop::Broken(Error::SessionMovedCheckout {
                    unit: self.unit.id,
                    attempt: self.attempt,
                    holder,
                    recorded: recorded.path,
                    checkout: taken.checkout.clone(),
                }));
            }
            return Ok(recorded);
        }
        if self.previewing {
            return Ok(recorded);
        }
        let path = work_tree(self.state_dir, self.unit.id, self.attempt);
        let git = self.git();
        let made = if crate::workspace::is_work_tree_root(&git, &path) {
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
             AND kind IN ('session', ?3) AND result IS NOT NULL ORDER BY seq DESC",
        )?;
        let mut results =
            query.query(rusqlite::params![self.unit.id.0, self.attempt, REBASE_STEP])?;
        while let Some(row) = results.next()? {
            let result: String = row.get(1)?;
            if row.get::<_, String>(0)? == REBASE_STEP {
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

fn open_unit_on_branch(store: &Store, unit: UnitId, branch: &str) -> Result<Option<UnitId>, Error> {
    Ok(store
        .sql()?
        .query_row(
            "SELECT effect.unit FROM effect JOIN unit ON unit.id = effect.unit
             WHERE effect.kind = 'workspace' AND effect.unit != ?1
               AND effect.attempt = unit.attempt
               AND json_extract(effect.result, '$.branch') = ?2
               AND unit.state NOT IN ('done', 'dropped')
             ORDER BY effect.unit LIMIT 1",
            rusqlite::params![unit.0, branch],
            |row| row.get(0).map(UnitId),
        )
        .optional()?)
}
