use serde::Serialize;
use tracker::{Setting, SettingPlace};

use super::sign_ins::local_time;
use crate::commands::table;
use crate::output::Render;

#[derive(Debug, Serialize)]
pub struct SettingsListed {
    pub settings: Vec<Setting>,
}

#[derive(Debug, Serialize)]
pub struct SettingsNow {
    #[serde(flatten)]
    pub place: SettingPlace,
    pub settings: Vec<Setting>,
}

fn rows(settings: &[Setting]) -> String {
    let mut rows =
        vec![["FOR", "WORKER", "SETTING", "VALUE", "WHO", "SINCE", "WHY"].map(String::from)];
    rows.extend(settings.iter().map(|setting| {
        [
            setting.place.to_string(),
            setting
                .worker
                .clone()
                .unwrap_or_else(|| String::from("any")),
            setting.value.name().to_owned(),
            setting.value.shown().to_owned(),
            setting.by.clone(),
            local_time(setting.at),
            setting.why.replace('\n', " ⏎ "),
        ]
    }));
    table(&rows)
}

impl Render for SettingsListed {
    fn human(&self) -> String {
        if self.settings.is_empty() {
            return String::from(
                "nothing is set: each session runs at the model and effort its program or its worker names",
            );
        }
        rows(&self.settings)
    }
}

impl Render for SettingsNow {
    fn human(&self) -> String {
        const WHEN: &str =
            "Sessions that start from now on read it; one that runs keeps what it started with.";
        if self.settings.is_empty() {
            return format!("nothing is set for {} any more\n{WHEN}", self.place);
        }
        format!("{}\n{WHEN}", rows(&self.settings))
    }
}
