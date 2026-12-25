use std::fmt::Display;

use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracker::UnitId;

use crate::missing_program::{NamedWorker, pause_of_worker};
use crate::plan_try::{pause_unless_it_tries, tries_as};
use crate::usage::Pause;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop, WorkerChoice};

pub const OBSERVE_STEP: &str = "observe";

#[derive(Serialize)]
struct ObserveInput<'a> {
    name: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "observed", rename_all = "snake_case")]
enum ObserveRecord {
    Value { value: Value },
    Failed { why: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ObservedUnread {
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the journal holds a reading of a shape this program does not read")]
    Shape(#[from] serde_json::Error),
    #[error("the reading failed: {0}")]
    Failed(String),
}

pub fn last_observed<T: DeserializeOwned>(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
    name: &str,
) -> Result<Option<T>, ObservedUnread> {
    let result: Option<String> = conn
        .query_row(
            "SELECT result FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND kind = ?3
               AND json_extract(input, '$.name') = ?4 AND result IS NOT NULL
             ORDER BY seq DESC LIMIT 1",
            params![unit.0, attempt, OBSERVE_STEP, name],
            |row| row.get(0),
        )
        .optional()?;
    let Some(result) = result else {
        return Ok(None);
    };
    match serde_json::from_str(&result)? {
        ObserveRecord::Value { value } => Ok(Some(serde_json::from_value(value)?)),
        ObserveRecord::Failed { why } => Err(ObservedUnread::Failed(why)),
    }
}

impl Cx<'_> {
    pub fn observe<T, E: Display>(
        &mut self,
        workspace: &Workspace,
        name: &str,
        observe: impl FnOnce(&Workspace) -> Result<T, E>,
    ) -> Result<T, Stop>
    where
        T: Serialize + DeserializeOwned,
    {
        let record: ObserveRecord = self.step(OBSERVE_STEP, &ObserveInput { name }, |cx, _| {
            let record = match observe(workspace) {
                Ok(value) => ObserveRecord::Value {
                    value: serde_json::to_value(value).map_err(Error::from)?,
                },
                Err(why) => ObserveRecord::Failed {
                    why: why.to_string(),
                },
            };
            cx.log_observed(name, &record);
            Ok(record)
        })?;
        match record {
            ObserveRecord::Value { value } => {
                serde_json::from_value(value).map_err(|error| Stop::ObserveFailed {
                    name: name.to_owned(),
                    why: format!("the journal holds a reading this program cannot read: {error}"),
                })
            }
            ObserveRecord::Failed { why } => Err(Stop::ObserveFailed {
                name: name.to_owned(),
                why,
            }),
        }
    }

    pub fn observe_unless_begun_without<T, E: Display>(
        &mut self,
        workspace: &Workspace,
        name: &str,
        without: T,
        observe: impl FnOnce(&Workspace) -> Result<T, E>,
    ) -> Result<T, Stop>
    where
        T: Serialize + DeserializeOwned,
    {
        if self.went_on_without_observing(name)? {
            return Ok(without);
        }
        self.observe(workspace, name, observe)
    }

    pub fn went_on_without_observing(&self, name: &str) -> Result<bool, Stop> {
        self.unless_stopped()?;
        let observes = self.next_step_is(OBSERVE_STEP, &ObserveInput { name })?;
        Ok(observes == Some(false))
    }

    pub fn plan_pause(
        &mut self,
        workspace: &Workspace,
        choice: &WorkerChoice,
    ) -> Result<Option<Pause>, Stop> {
        let given = self.choice_as_given(choice)?;
        let worker = NamedWorker::of(given.name.as_deref(), self.resolve(&given)?);
        let missing = pause_of_worker(self.state_dir, worker, self.clock.now());
        let (settings, now) = (self.settings, self.clock.now());
        let by = tries_as(self.store, settings);
        let plan = self.with_level(worker.plan)?;
        let name = format!("plan_pause:{}", choice.name.as_deref().unwrap_or("default"));
        self.observe(workspace, &name, |_| {
            Ok::<_, Error>(pause_unless_it_tries(
                plan.as_ref(),
                missing,
                settings,
                &by,
                now,
            ))
        })
    }

    fn log_observed(&self, name: &str, record: &ObserveRecord) {
        match record {
            ObserveRecord::Value { .. } => tracing::info!(
                name: "observe.ended",
                unit = self.unit.id.0,
                attempt = self.attempt,
                observed = name,
                "observe.ended"
            ),
            ObserveRecord::Failed { why } => tracing::warn!(
                name: "observe.failed",
                unit = self.unit.id.0,
                attempt = self.attempt,
                observed = name,
                why,
                "observe.failed"
            ),
        }
    }
}
