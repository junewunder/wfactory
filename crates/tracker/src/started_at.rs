use std::fmt::{self, Display};

use machines::Machine;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{
    DEFAULT_WORKER, Error, RunId, Setting, SettingPlace, UnitId, load, session_settings,
    worker_setting,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", content = "of", rename_all = "snake_case")]
pub enum StatedBy {
    Unit(UnitId),
    Kind(String),
    Run(RunId),
    Program,
    Worker,
    Provider,
}

impl From<&SettingPlace> for StatedBy {
    fn from(place: &SettingPlace) -> StatedBy {
        match place {
            SettingPlace::Unit(unit) => StatedBy::Unit(*unit),
            SettingPlace::Kind(kind) => StatedBy::Kind(kind.clone()),
            SettingPlace::Run(run) => StatedBy::Run(*run),
        }
    }
}

impl Display for StatedBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StatedBy::Unit(unit) => write!(f, "unit {unit}"),
            StatedBy::Kind(kind) => write!(f, "kind {kind}"),
            StatedBy::Run(run) => write!(f, "run {run}"),
            StatedBy::Program => f.write_str("the program"),
            StatedBy::Worker => f.write_str("the worker's default"),
            StatedBy::Provider => f.write_str("the provider's default"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stated {
    pub value: Option<String>,
    #[serde(flatten)]
    pub by: StatedBy,
}

impl Stated {
    pub fn of(asked: Option<&str>, set: Option<&Setting>, program: Option<&str>) -> Stated {
        let by = match (asked, set) {
            (None, _) => StatedBy::Provider,
            (Some(asked), Some(set)) if set.value.shown() == asked => StatedBy::from(&set.place),
            (Some(_), _) if program == asked => StatedBy::Program,
            (Some(_), _) => StatedBy::Worker,
        };
        Stated {
            value: asked.map(str::to_owned),
            by,
        }
    }

    fn set(setting: &Setting) -> Stated {
        Stated {
            value: Some(setting.value.shown()),
            by: StatedBy::from(&setting.place),
        }
    }

    pub fn in_words(&self, name: &str) -> String {
        match &self.value {
            Some(value) => format!("{name} {value}"),
            None => format!("{} {name}", self.by),
        }
    }

    pub fn with_its_source(&self, name: &str) -> String {
        let words = self.in_words(name);
        match self.value {
            Some(_) => format!("{words} from {}", self.by),
            None => words,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelAndEffort {
    pub model: Stated,
    pub effort: Stated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowsSettings {
    pub to_workers: Vec<String>,
    pub model: bool,
    pub effort: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedAt {
    pub worker: String,
    pub provider: String,
    #[serde(flatten)]
    pub at: ModelAndEffort,
    pub without_settings: ModelAndEffort,
    pub follows_settings: FollowsSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NextDiffers {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker: Option<Stated>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Stated>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<Stated>,
}

impl NextDiffers {
    pub fn each(&self) -> impl Iterator<Item = (&'static str, &Stated)> {
        [
            ("worker", &self.worker),
            ("model", &self.model),
            ("effort", &self.effort),
        ]
        .into_iter()
        .filter_map(|(name, stated)| Some((name, stated.as_ref()?)))
    }
}

impl StartedAt {
    pub fn next_differs(
        &self,
        conn: &Connection,
        unit: UnitId,
    ) -> Result<Option<NextDiffers>, Error> {
        let unit = &load(conn, unit)?;
        if unit.state.is_final() {
            return Ok(None);
        }
        let to_workers = &self.follows_settings.to_workers;
        if !to_workers.is_empty() {
            let set = worker_setting(conn, unit)?
                .filter(|setting| to_workers.contains(&setting.value.shown()));
            let next = set.as_ref().map_or_else(
                || Stated {
                    value: Some(String::from(DEFAULT_WORKER)),
                    by: StatedBy::Program,
                },
                Stated::set,
            );
            if next.value.as_ref() != Some(&self.worker) {
                return Ok(Some(NextDiffers {
                    worker: Some(next),
                    ..NextDiffers::default()
                }));
            }
        }
        let settings = session_settings(conn, unit, &self.worker)?;
        let next = |follows: bool, set: Option<&Setting>, started: &Stated, without: &Stated| {
            let next = set
                .filter(|_| follows)
                .map_or_else(|| without.clone(), Stated::set);
            (next.value != started.value).then_some(next)
        };
        let differs = NextDiffers {
            worker: None,
            model: next(
                self.follows_settings.model,
                settings.model_setting(),
                &self.at.model,
                &self.without_settings.model,
            ),
            effort: next(
                self.follows_settings.effort,
                settings.effort_setting(),
                &self.at.effort,
                &self.without_settings.effort,
            ),
        };
        Ok((differs != NextDiffers::default()).then_some(differs))
    }
}

fn started_at_key(effect: i64) -> String {
    format!("session_started_at/{effect}")
}

pub fn started_at(conn: &Connection, effect: i64) -> Result<Option<StartedAt>, Error> {
    let key = started_at_key(effect);
    let kept: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [&key], |row| {
            row.get(0)
        })
        .optional()?;
    kept.map(|value| {
        serde_json::from_str(&value).map_err(|why| Error::CorruptSetting { key, value, why })
    })
    .transpose()
}

pub fn keep_started_at(conn: &Connection, effect: i64, at: &StartedAt) -> Result<(), Error> {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![started_at_key(effect), serde_json::to_string(at)?],
    )?;
    Ok(())
}
