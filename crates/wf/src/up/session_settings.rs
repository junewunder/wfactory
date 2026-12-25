use serde::Serialize;
use tracker::{Setting, SettingPlace};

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
    let ignored = settings.iter().filter_map(|shown| {
        let why = shown.no_longer_applies.as_ref()?;
        let Setting { place, value, .. } = &shown.setting;
        Some(format!(
            "\n{} {} for {place} no longer applies: {why}.",
            value.name(),
            value.shown()
        ))
    });
    std::iter::once(table(&rows)).chain(ignored).collect()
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
