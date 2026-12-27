use std::collections::BTreeSet;

use jiff::Timestamp;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use strum::{Display, EnumIter, EnumString};

use crate::runs::load;
use crate::{Acting, Error, Run, RunId, RunSettings, Runs};

const GRANT_KEY_PREFIX: &str = "grant/";

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Display,
    EnumIter,
    EnumString,
    Serialize,
    Deserialize,
)]
#[strum(serialize_all = "kebab-case")]
#[serde(rename_all = "kebab-case")]
pub enum Grantable {
    Drop,
    LaterStop,
    WiderRun,
}

impl Grantable {
    pub fn allows(self) -> &'static str {
        match self {
            Grantable::Drop => "drop a unit",
            Grantable::LaterStop => {
                "move the stop time later or clear it, or keep the run up once it is out of work"
            }
            Grantable::WiderRun => {
                "change the run's --only, --mine or --kind, change or drop its --hours, or add lanes past the ones its --kind named"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub run: RunId,
    pub action: Grantable,
    pub note: String,
    pub at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotGranted {
    pub actor: String,
    pub run: RunId,
    pub missing: Vec<Grantable>,
}

impl std::error::Error for NotGranted {}

impl std::fmt::Display for NotGranted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let NotGranted {
            actor,
            run,
            missing,
        } = self;
        let each = |say: &dyn Fn(Grantable) -> String, between: &str| {
            missing
                .iter()
                .map(|action| say(*action))
                .collect::<Vec<_>>()
                .join(between)
        };
        write!(
            f,
            "{actor} may not {} in run {run} without the operator's grant. Nothing was changed. The operator allows it for this run with {}",
            each(&|action| action.allows().to_owned(), " or "),
            each(
                &|action| format!("`grant {run} {action} --note WHY`"),
                " and "
            ),
        )
    }
}

pub fn grants_used(
    acting: &Acting,
    run: RunId,
    needed: &[Grantable],
    held: &[Grant],
) -> Result<Vec<Grantable>, NotGranted> {
    if acting.is_operator() {
        return Ok(Vec::new());
    }
    let missing: Vec<Grantable> = needed
        .iter()
        .copied()
        .filter(|action| {
            !held
                .iter()
                .any(|grant| grant.run == run && grant.action == *action)
        })
        .collect();
    if missing.is_empty() {
        Ok(needed.to_vec())
    } else {
        Err(NotGranted {
            actor: acting.name().to_owned(),
            run,
            missing,
        })
    }
}

pub(crate) fn drop_grants_used(
    conn: &Connection,
    acting: &Acting,
) -> Result<Vec<Grantable>, Error> {
    if acting.is_operator() {
        return Ok(Vec::new());
    }
    let run = crate::runs::open_run(conn)?
        .ok_or_else(|| Error::DropWithNoRunOpen(acting.name().to_owned()))?;
    Ok(grants_used(
        acting,
        run.id,
        &[Grantable::Drop],
        &grants(conn)?,
    )?)
}

pub(crate) fn needed_to_change(run: &Run, settings: &RunSettings) -> Vec<Grantable> {
    let stops_later = run.until.is_some_and(|now| {
        settings
            .until
            .is_none_or(|new| new.as_millisecond() > now.as_millisecond())
    }) || (run.until_empty && !settings.until_empty)
        || run.finish.is_some();
    let labels = |only: &[String]| only.iter().cloned().collect::<BTreeSet<_>>();
    let adds_a_lane_of_no_named_kind = !run.kinds.is_empty()
        && settings.lanes > run.lanes
        && run.kind_of(settings.lanes).is_none();
    let claims_at_other_hours = run.hours.is_some() && run.hours != settings.hours;
    let takes_other_work = labels(&run.only) != labels(&settings.only)
        || run.mine != settings.mine
        || run.kinds != settings.kinds
        || adds_a_lane_of_no_named_kind
        || claims_at_other_hours;
    [
        stops_later.then_some(Grantable::LaterStop),
        takes_other_work.then_some(Grantable::WiderRun),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub(crate) fn grants(conn: &Connection) -> Result<Vec<Grant>, Error> {
    let rows: Vec<(String, String)> = conn
        .prepare_cached("SELECT key, value FROM meta WHERE substr(key, 1, length(?1)) = ?1")?
        .query_map([GRANT_KEY_PREFIX], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut grants = rows
        .into_iter()
        .map(|(key, value)| {
            serde_json::from_str(&value).map_err(|why| Error::CorruptGrant { key, value, why })
        })
        .collect::<Result<Vec<Grant>, Error>>()?;
    grants.sort_by_key(|grant| (grant.run, grant.action));
    Ok(grants)
}

impl Runs<'_> {
    pub fn grants(&self) -> Result<Vec<Grant>, Error> {
        grants(self.store.sql()?)
    }

    pub fn grant(
        &mut self,
        run: RunId,
        action: Grantable,
        note: &str,
        now: Timestamp,
    ) -> Result<Grant, Error> {
        if !self.acting.is_operator() {
            return Err(Error::OnlyTheOwnerGrants(self.acting.name().to_owned()));
        }
        if note.trim().is_empty() {
            return Err(Error::GrantWithoutReason);
        }
        let grant = Grant {
            run,
            action,
            note: note.to_owned(),
            at: now,
        };
        let change = self.store.change()?;
        if load(change.sql(), run)?
            .ok_or(Error::NoSuchRun(run))?
            .ended_at
            .is_some()
        {
            return Err(Error::GrantInEndedRun(run));
        }
        change.sql().execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![
                format!("{GRANT_KEY_PREFIX}{run}/{action}"),
                serde_json::json!(grant).to_string()
            ],
        )?;
        change.commit()?;
        tracing::info!(
            name: "run.granted",
            run = run.0,
            action = %action,
            reason = note,
            "run.granted"
        );
        Ok(grant)
    }
}
