use std::fmt::{self, Display};

use jiff::Timestamp;
use machines::Machine;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::acting::{Stood, log_owner_action};
use crate::runs::open_run;
use crate::{Acting, Effort, Error, OwnerAction, RunId, Runs, Unit, UnitId, load};

pub const DEFAULT_WORKER: &str = "default";

const SETTING: &str = "setting";
const PAUSE_SETTING: &str = "pause_setting";
const WORKER_SETTING: &str = "worker_setting";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "place", content = "of", rename_all = "snake_case")]
pub enum SettingPlace {
    Run(RunId),
    Kind(String),
    Unit(UnitId),
}

impl SettingPlace {
    fn covers(&self, unit: &Unit) -> bool {
        match self {
            SettingPlace::Run(_) => true,
            SettingPlace::Kind(kind) => *kind == unit.kind,
            SettingPlace::Unit(id) => *id == unit.id,
        }
    }
}

impl Display for SettingPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingPlace::Run(run) => write!(f, "run {run}"),
            SettingPlace::Kind(kind) => write!(f, "kind {kind}"),
            SettingPlace::Unit(unit) => write!(f, "unit {unit}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetFor<'a> {
    OpenRun,
    Kind(&'a str),
    Unit(UnitId),
}

impl SetFor<'_> {
    fn place(self, conn: &Connection) -> Result<SettingPlace, Error> {
        Ok(match self {
            SetFor::OpenRun => SettingPlace::Run(open_run(conn)?.ok_or(Error::NoOpenRun)?.id),
            SetFor::Kind(kind) => SettingPlace::Kind(kind.to_owned()),
            SetFor::Unit(unit) => SettingPlace::Unit(load(conn, unit)?.id),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "setting", content = "value", rename_all = "snake_case")]
pub enum SettingValue {
    Model(String),
    Effort(Effort),
    PauseBelow {
        percent: u32,
        provider: Option<String>,
    },
    UseWorker(String),
}

impl SettingValue {
    pub fn name(&self) -> &'static str {
        match self {
            SettingValue::Model(_) => "model",
            SettingValue::Effort(_) => "effort",
            SettingValue::PauseBelow { .. } => "pause_below",
            SettingValue::UseWorker(_) => "use_worker",
        }
    }

    pub fn shown(&self) -> String {
        match self {
            SettingValue::Model(name) | SettingValue::UseWorker(name) => name.clone(),
            SettingValue::Effort(effort) => effort.name().to_owned(),
            SettingValue::PauseBelow { percent, .. } => format!("{percent}%"),
        }
    }

    pub fn provider(&self) -> Option<&str> {
        match self {
            SettingValue::PauseBelow { provider, .. } => provider.as_deref(),
            SettingValue::Model(_) | SettingValue::Effort(_) | SettingValue::UseWorker(_) => None,
        }
    }

    pub fn is_for_a_session(&self) -> bool {
        matches!(self, SettingValue::Model(_) | SettingValue::Effort(_))
    }

    fn kept_under(&self) -> &'static str {
        match self {
            SettingValue::Model(_) | SettingValue::Effort(_) => SETTING,
            SettingValue::PauseBelow { .. } => PAUSE_SETTING,
            SettingValue::UseWorker(_) => WORKER_SETTING,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSetting {
    pub worker: Option<String>,
    pub value: SettingValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    #[serde(flatten)]
    pub place: SettingPlace,
    pub worker: Option<String>,
    #[serde(flatten)]
    pub value: SettingValue,
    pub by: String,
    pub why: String,
    pub at: Timestamp,
}

impl Setting {
    pub fn is_replaced_by(&self, new: &NewSetting) -> bool {
        self.worker == new.worker
            && self.value.name() == new.value.name()
            && self.value.provider() == new.value.provider()
    }

    pub(crate) fn gives_way_to(&self, new: &NewSetting) -> bool {
        self.is_replaced_by(new)
            || (new.worker.is_none()
                && new.value.is_for_a_session()
                && self.value.name() == new.value.name())
    }

    fn key(&self) -> String {
        let whose = self.value.provider().or(self.worker.as_deref());
        let of = json!([self.place, self.value.name(), whose]);
        format!("{}/{of}", self.value.kept_under())
    }

    fn in_words(&self) -> String {
        let whose = match (self.value.provider(), &self.worker) {
            (Some(provider), _) => format!(" of {provider}"),
            (None, Some(worker)) => format!(" of worker {worker}"),
            (None, None) => String::new(),
        };
        format!("{}{whose} {}", self.value.name(), self.value.shown())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClearedSettings<'a> {
    pub worker: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub model: bool,
    pub effort: bool,
    pub pause_below: bool,
    pub use_worker: bool,
}

impl ClearedSettings<'_> {
    fn covers(self, setting: &Setting) -> bool {
        let named = match setting.value {
            SettingValue::Model(_) => self.model,
            SettingValue::Effort(_) => self.effort,
            SettingValue::PauseBelow { .. } => self.pause_below,
            SettingValue::UseWorker(_) => self.use_worker,
        };
        (named || !(self.model || self.effort || self.pause_below || self.use_worker))
            && self
                .provider
                .is_none_or(|provider| setting.value.provider() == Some(provider))
            && self
                .worker
                .is_none_or(|worker| setting.worker.as_deref() == Some(worker))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionSettings(Vec<Setting>);

impl SessionSettings {
    pub fn model_setting(&self) -> Option<&Setting> {
        self.0
            .iter()
            .find(|setting| matches!(setting.value, SettingValue::Model(_)))
    }

    pub fn effort_setting(&self) -> Option<&Setting> {
        self.0
            .iter()
            .find(|setting| matches!(setting.value, SettingValue::Effort(_)))
    }

    pub fn model(&self) -> Option<&str> {
        self.0.iter().find_map(|setting| match &setting.value {
            SettingValue::Model(model) => Some(model.as_str()),
            _ => None,
        })
    }

    pub fn effort(&self) -> Option<Effort> {
        self.0.iter().find_map(|setting| match setting.value {
            SettingValue::Effort(effort) => Some(effort),
            _ => None,
        })
    }

    pub fn use_worker(&self) -> Option<&Setting> {
        self.0
            .iter()
            .find(|setting| matches!(setting.value, SettingValue::UseWorker(_)))
    }

    pub fn with_worker(mut self, use_worker: Option<Setting>) -> SessionSettings {
        self.0.extend(use_worker);
        self
    }

    pub fn without_model(mut self) -> SessionSettings {
        self.0
            .retain(|setting| !matches!(setting.value, SettingValue::Model(_)));
        self
    }

    pub fn each(&self) -> &[Setting] {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsChanged {
    pub place: SettingPlace,
    pub before: Vec<Setting>,
    pub after: Vec<Setting>,
}

pub(crate) fn in_words(settings: &[Setting]) -> Option<String> {
    (!settings.is_empty()).then(|| {
        settings
            .iter()
            .map(Setting::in_words)
            .collect::<Vec<_>>()
            .join(", ")
    })
}

fn is_in_force(conn: &Connection, place: &SettingPlace) -> Result<bool, Error> {
    Ok(match place {
        SettingPlace::Run(run) => open_run(conn)?.is_some_and(|open| open.id == *run),
        SettingPlace::Kind(_) => true,
        SettingPlace::Unit(unit) => !load(conn, *unit)?.state.is_final(),
    })
}

fn every_setting_kept(conn: &Connection) -> Result<Vec<Setting>, Error> {
    let rows: Vec<(String, String)> = conn
        .prepare_cached("SELECT key, value FROM meta WHERE key GLOB ?1 OR key GLOB ?2 OR key GLOB ?3 ORDER BY key")?
        .query_map(
            [SETTING, PAUSE_SETTING, WORKER_SETTING].map(|kept_under| format!("{kept_under}/*")),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(key, value)| {
            serde_json::from_str(&value).map_err(|why| Error::CorruptSetting { key, value, why })
        })
        .collect()
}

pub(crate) fn kept_settings_at(
    conn: &Connection,
    place: &SettingPlace,
) -> Result<Vec<Setting>, Error> {
    let mut settings = every_setting_kept(conn)?;
    settings.retain(|setting| setting.place == *place);
    Ok(settings)
}

pub fn settings_in_force(conn: &Connection) -> Result<Vec<Setting>, Error> {
    let mut settings = Vec::new();
    for setting in every_setting_kept(conn)? {
        if is_in_force(conn, &setting.place)? {
            settings.push(setting);
        }
    }
    settings.sort_by(|a, b| b.place.cmp(&a.place));
    Ok(settings)
}

pub(crate) fn settings_at(conn: &Connection, place: &SettingPlace) -> Result<Vec<Setting>, Error> {
    let mut settings = settings_in_force(conn)?;
    settings.retain(|setting| setting.place == *place);
    Ok(settings)
}

pub fn session_settings(
    conn: &Connection,
    unit: &Unit,
    worker: &str,
) -> Result<SessionSettings, Error> {
    let mut covering = settings_in_force(conn)?;
    covering.retain(|setting| {
        setting.place.covers(unit)
            && setting
                .worker
                .as_deref()
                .is_none_or(|named| named == worker)
    });
    let narrowest = |name: &str| {
        covering
            .iter()
            .filter(|setting| setting.value.name() == name)
            .max_by_key(|setting| (&setting.place, setting.worker.is_some()))
            .cloned()
    };
    Ok(SessionSettings(
        ["model", "effort"]
            .into_iter()
            .filter_map(narrowest)
            .collect(),
    ))
}

pub fn worker_setting(conn: &Connection, unit: &Unit) -> Result<Option<Setting>, Error> {
    Ok(settings_in_force(conn)?
        .into_iter()
        .filter(|setting| {
            matches!(setting.value, SettingValue::UseWorker(_)) && setting.place.covers(unit)
        })
        .max_by(|a, b| a.place.cmp(&b.place)))
}

pub fn pause_settings(conn: &Connection, provider: &str) -> Result<Vec<Setting>, Error> {
    let mut settings = settings_in_force(conn)?;
    settings.retain(|setting| {
        matches!(setting.value, SettingValue::PauseBelow { .. })
            && setting.value.provider().is_none_or(|of| of == provider)
    });
    settings.sort_by(|a, b| {
        let rank = |setting: &Setting| setting.value.provider().is_some();
        (&b.place, rank(b)).cmp(&(&a.place, rank(a)))
    });
    settings.dedup_by(|wider, narrower| wider.place == narrower.place);
    Ok(settings)
}

pub fn pause_setting(
    conn: &Connection,
    provider: &str,
    unit: Option<&Unit>,
) -> Result<Option<Setting>, Error> {
    Ok(pause_settings(conn, provider)?
        .into_iter()
        .find(|setting| match unit {
            Some(unit) => setting.place.covers(unit),
            None => matches!(setting.place, SettingPlace::Run(_)),
        }))
}

fn started_with_key(effect: i64) -> String {
    format!("session_settings/{effect}")
}

pub fn started_with(conn: &Connection, effect: i64) -> Result<SessionSettings, Error> {
    let key = started_with_key(effect);
    let kept: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [&key], |row| {
            row.get(0)
        })
        .optional()?;
    kept.map_or_else(
        || Ok(SessionSettings::default()),
        |value| {
            serde_json::from_str(&value).map_err(|why| Error::CorruptSetting { key, value, why })
        },
    )
}

pub fn keep_started_with(
    conn: &Connection,
    effect: i64,
    settings: &SessionSettings,
) -> Result<(), Error> {
    let key = started_with_key(effect);
    if settings.0.is_empty() {
        conn.execute("DELETE FROM meta WHERE key = ?1", [key])?;
    } else {
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![key, serde_json::to_string(settings)?],
        )?;
    }
    Ok(())
}

fn refuse_no_model_name(value: &SettingValue) -> Result<(), Error> {
    match value {
        SettingValue::Model(model)
            if model.is_empty()
                || model.starts_with('-')
                || model.contains(|c: char| c.is_whitespace() || c.is_control()) =>
        {
            Err(Error::BadModelName(model.clone()))
        }
        _ => Ok(()),
    }
}

fn what_is_cleared(
    conn: &Connection,
    place: &SettingPlace,
    cleared: ClearedSettings<'_>,
) -> Result<Vec<Setting>, Error> {
    let mut settings = settings_at(conn, place)?;
    let set = in_words(&settings);
    settings.retain(|setting| cleared.covers(setting));
    if settings.is_empty() {
        return Err(Error::NothingSet {
            place: place.clone(),
            set: set.unwrap_or_else(|| String::from("nothing")),
        });
    }
    Ok(settings)
}

fn refuse_no_reason(acting: &Acting) -> Result<(), Error> {
    if acting.reason().trim().is_empty() {
        return Err(Error::SettingWithoutReason);
    }
    Ok(())
}

pub fn refuse_bad_settings(new: &[NewSetting], acting: &Acting) -> Result<(), Error> {
    for setting in new {
        refuse_no_model_name(&setting.value)?;
    }
    if new.is_empty() {
        return Ok(());
    }
    refuse_no_reason(acting)
}

pub(crate) fn keep_setting(conn: &Connection, setting: &Setting) -> Result<(), Error> {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![setting.key(), serde_json::to_string(setting)?],
    )?;
    Ok(())
}

pub(crate) fn write_settings(
    conn: &Connection,
    acting: &Acting,
    place: &SettingPlace,
    new: &[NewSetting],
    now: Timestamp,
) -> Result<SettingsChanged, Error> {
    refuse_bad_settings(new, acting)?;
    let before = settings_at(conn, place)?;
    for NewSetting { worker, value } in new {
        let setting = Setting {
            place: place.clone(),
            worker: worker.clone(),
            value: value.clone(),
            by: acting.name().to_owned(),
            why: acting.reason().to_owned(),
            at: now,
        };
        keep_setting(conn, &setting)?;
    }
    Ok(SettingsChanged {
        place: place.clone(),
        before,
        after: settings_at(conn, place)?,
    })
}

pub(crate) fn log_settings_changed(
    acting: &Acting,
    action: OwnerAction,
    changed: &SettingsChanged,
) {
    log_owner_action(
        acting.name(),
        action,
        acting.reason(),
        &[],
        &Stood::Settings(changed),
    );
}

impl Runs<'_> {
    pub fn check_clear(
        &self,
        set_for: SetFor<'_>,
        cleared: ClearedSettings<'_>,
    ) -> Result<(), Error> {
        let conn = self.store.sql()?;
        what_is_cleared(conn, &set_for.place(conn)?, cleared).map(drop)
    }

    pub fn settings(&self) -> Result<Vec<Setting>, Error> {
        settings_in_force(self.store.sql()?)
    }

    pub fn settings_of(&self, run: RunId) -> Result<Vec<Setting>, Error> {
        settings_at(self.store.sql()?, &SettingPlace::Run(run))
    }

    pub fn set(
        &mut self,
        set_for: SetFor<'_>,
        new: &[NewSetting],
        now: Timestamp,
    ) -> Result<SettingsChanged, Error> {
        refuse_bad_settings(new, &self.acting)?;
        self.change_settings(set_for, OwnerAction::SetSettings, |conn, acting, place| {
            if let SettingPlace::Unit(id) = place {
                let unit = load(conn, *id)?;
                if unit.state.is_final() {
                    return Err(Error::SettingForEndedUnit {
                        id: *id,
                        state: unit.state,
                    });
                }
            }
            write_settings(conn, acting, place, new, now)
        })
    }

    pub fn clear(
        &mut self,
        set_for: SetFor<'_>,
        cleared: ClearedSettings<'_>,
    ) -> Result<SettingsChanged, Error> {
        self.change_settings(set_for, OwnerAction::ClearSettings, |conn, _, place| {
            let before = settings_at(conn, place)?;
            for setting in what_is_cleared(conn, place, cleared)? {
                conn.execute("DELETE FROM meta WHERE key = ?1", [setting.key()])?;
            }
            Ok(SettingsChanged {
                place: place.clone(),
                before,
                after: settings_at(conn, place)?,
            })
        })
    }

    fn change_settings(
        &mut self,
        set_for: SetFor<'_>,
        action: OwnerAction,
        change_them: impl FnOnce(&Connection, &Acting, &SettingPlace) -> Result<SettingsChanged, Error>,
    ) -> Result<SettingsChanged, Error> {
        refuse_no_reason(&self.acting)?;
        let change = self.store.change()?;
        let place = set_for.place(change.sql())?;
        let changed = change_them(change.sql(), &self.acting, &place)?;
        change.commit()?;
        log_settings_changed(&self.acting, action, &changed);
        Ok(changed)
    }
}
