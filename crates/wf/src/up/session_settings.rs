use serde::Serialize;
use tracker::{NewSetting, Setting, SettingPlace};

use super::sign_ins::local_time;
use crate::commands::table;
use crate::output::Render;

#[derive(Debug, Serialize)]
pub struct SettingShown {
    #[serde(flatten)]
    pub setting: Setting,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_longer_applies: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SettingsListed {
    pub settings: Vec<SettingShown>,
}

#[derive(Debug, Serialize)]
pub struct SettingsNow {
    #[serde(flatten)]
    pub place: SettingPlace,
    pub settings: Vec<SettingShown>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionSettingChange {
    pub setting: &'static str,
    pub worker: Option<String>,
    pub was: Option<String>,
    pub now: String,
}

impl SessionSettingChange {
    pub fn between(set: &[Setting], new: &NewSetting) -> SessionSettingChange {
        SessionSettingChange {
            setting: new.value.name(),
            worker: new.worker.clone(),
            was: set
                .iter()
                .find(|setting| setting.is_replaced_by(new))
                .map(|setting| setting.value.shown()),
            now: new.value.shown(),
        }
    }
}

pub(super) fn for_worker(worker: Option<&str>) -> String {
    worker.map_or_else(
        || String::from("every worker"),
        |worker| format!("worker {worker}"),
    )
}

pub(super) fn session_setting_change_lines(changes: &[SessionSettingChange]) -> String {
    if changes.is_empty() {
        return String::new();
    }
    let lines = changes.iter().map(|change| {
        format!(
            "\n  {} for {}: {} in the run, {} with this up",
            change.setting,
            for_worker(change.worker.as_deref()),
            change.was.as_deref().unwrap_or("not set"),
            change.now
        )
    });
    std::iter::once(String::from(
        "\nwhat the run's sessions start with changes:",
    ))
    .chain(lines)
    .collect()
}

pub(super) fn session_settings_to_open_with(changes: &[SessionSettingChange]) -> String {
    let set = changes
        .iter()
        .map(|change| (change.setting, change.now.clone(), change.worker.as_deref()));
    set_for_sessions(set).unwrap_or_default()
}

fn set_for_sessions<'a>(
    set: impl Iterator<Item = (&'static str, String, Option<&'a str>)>,
) -> Option<String> {
    let set: Vec<String> = set
        .map(|(name, value, worker)| format!("{name} {value} for {}", for_worker(worker)))
        .collect();
    (!set.is_empty()).then(|| format!("\nset for the run's sessions: {}", set.join(", ")))
}

pub(super) fn session_settings_line(settings: &[SettingShown]) -> Option<String> {
    let set = settings.iter().map(|SettingShown { setting, .. }| {
        (
            setting.value.name(),
            setting.value.shown(),
            setting.worker.as_deref(),
        )
    });
    set_for_sessions(set).map(|line| format!("{line}{}", no_longer_applies(settings)))
}

fn no_longer_applies(settings: &[SettingShown]) -> String {
    let ignored = settings.iter().filter_map(|shown| {
        let why = shown.no_longer_applies.as_ref()?;
        let Setting { place, value, .. } = &shown.setting;
        Some(format!(
            "\n{} {} for {place} no longer applies: {why}.",
            value.name(),
            value.shown()
        ))
    });
    ignored.collect()
}

fn rows(settings: &[SettingShown]) -> String {
    let mut rows =
        vec![["FOR", "WORKER", "SETTING", "VALUE", "WHO", "SINCE", "WHY"].map(String::from)];
    rows.extend(settings.iter().map(|SettingShown { setting, .. }| {
        [
            setting.place.to_string(),
            setting
                .worker
                .clone()
                .unwrap_or_else(|| String::from("any")),
            match setting.value.provider() {
                Some(provider) => format!("{} of {provider}", setting.value.name()),
                None => setting.value.name().to_owned(),
            },
            setting.value.shown(),
            setting.by.clone(),
            local_time(setting.at),
            setting.why.replace('\n', " ⏎ "),
        ]
    }));
    format!("{}{}", table(&rows), no_longer_applies(settings))
}

impl Render for SettingsListed {
    fn human(&self) -> String {
        if self.settings.is_empty() {
            return String::from(
                "nothing is set: each session runs on the worker its program names, or the default one, at the model and effort the program or the worker names, and lanes pause at the factory's level",
            );
        }
        rows(&self.settings)
    }
}

impl Render for SettingsNow {
    fn human(&self) -> String {
        const WHEN: &str = "Sessions that start from now on read it, and lanes a pause level within a minute; a session that runs keeps what it started with.";
        if self.settings.is_empty() {
            return format!("nothing is set for {} any more\n{WHEN}", self.place);
        }
        format!("{}\n{WHEN}", rows(&self.settings))
    }
}
