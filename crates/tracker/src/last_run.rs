use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::runs::{last_ended_run, load, open_run};
use crate::session_settings::kept_settings_at;
use crate::{Error, NewSetting, Run, RunId, Runs, Setting, SettingPlace};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassedVariables {
    pub kept: BTreeMap<String, String>,
    pub only_named: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StartedWith {
    variables: PassedVariables,
    grace_ms: i64,
    in_store: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastRun {
    pub ended_at: Option<Timestamp>,
    pub starts_from: Run,
    pub variables: Option<PassedVariables>,
    pub leaves_a_stack_lander: bool,
    pub settings: Vec<Setting>,
}

#[derive(Debug, Clone)]
pub(crate) struct ThisStore {
    id: String,
    since_restored: String,
}

impl ThisStore {
    pub(crate) fn of(store: &store::Store) -> ThisStore {
        ThisStore {
            id: store.id().to_string(),
            since_restored: store.sessions_from().to_string(),
        }
    }
}

impl LastRun {
    pub fn settings_beside<'a>(
        &'a self,
        new: &'a [NewSetting],
    ) -> impl Iterator<Item = &'a Setting> {
        self.settings
            .iter()
            .filter(move |kept| !new.iter().any(|new| kept.gives_way_to(new)))
    }
}

impl Runs<'_> {
    pub fn passing(mut self, variables: PassedVariables) -> Self {
        self.passing = Some(variables);
        self
    }

    pub fn last_run(&self) -> Result<LastRun, Error> {
        last_run(self.store.sql()?, &ThisStore::of(self.store))
    }

    pub fn as_a_last_run(&self, run: RunId) -> Result<LastRun, Error> {
        as_a_last_run(self.store.sql()?, run, &ThisStore::of(self.store))
    }
}

fn key(run: RunId) -> String {
    format!("run_started_with/{run}")
}

pub(crate) fn keep_started_with(
    conn: &Connection,
    run: RunId,
    variables: &PassedVariables,
    grace: SignedDuration,
    store: &ThisStore,
) -> Result<(), Error> {
    let started_with = StartedWith {
        variables: variables.clone(),
        grace_ms: crate::runs::grace_millis(grace),
        in_store: store.since_restored.clone(),
    };
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![key(run), serde_json::to_string(&started_with)?],
    )?;
    Ok(())
}

pub(crate) fn last_run(conn: &Connection, store: &ThisStore) -> Result<LastRun, Error> {
    if let Some(open) = open_run(conn)? {
        return Err(Error::LikeLastBesideAnOpenRun(open.id));
    }
    let id = last_ended_run(conn)?.ok_or(Error::NoRunToStartLike)?;
    as_a_last_run(conn, id, store)
}

fn as_a_last_run(conn: &Connection, id: RunId, store: &ThisStore) -> Result<LastRun, Error> {
    let ran = load(conn, id)?.ok_or(Error::NoSuchRun(id))?;
    let kept: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key(id)], |row| {
            row.get(0)
        })
        .optional()?;
    let started_with: Option<StartedWith> =
        kept.as_deref().map(serde_json::from_str).transpose()?;
    let ran_in = started_with
        .as_ref()
        .map_or(&store.id, |with| &with.in_store);
    let ran_here = *ran_in == store.since_restored;
    Ok(LastRun {
        ended_at: ran.ended_at,
        leaves_a_stack_lander: ran.stack_lander && !ran_here,
        starts_from: Run {
            until: None,
            out_of_work_at: None,
            finish: None,
            grace: started_with
                .as_ref()
                .map_or(ran.grace, |with| SignedDuration::from_millis(with.grace_ms)),
            stack_lander: ran.stack_lander && ran_here,
            restarts: Default::default(),
            goal_lanes: Vec::new(),
            ..ran
        },
        variables: started_with.map(|with| with.variables),
        settings: kept_settings_at(conn, &SettingPlace::Run(id))?,
    })
}
