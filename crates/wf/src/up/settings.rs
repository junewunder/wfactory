use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;
use os::{JobName, Os};
use serde::Serialize;

use super::keeper::KEEPERS_OWN;

const BESIDE_SETTINGS: [&str; 2] = ["PATH", "HOME"];
const HIDDEN: &str = "(hidden)";
const SECRET_ENDINGS: [&str; 4] = ["TOKEN", "KEY", "SECRET", "PASSWORD"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvironmentChanges {
    pub settings: Vec<SettingChange>,
    pub beside_settings: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SettingChange {
    pub name: String,
    pub was: Option<String>,
    pub now: Option<String>,
    pub hidden: bool,
}

pub fn changes_beside_settings(
    was: &BTreeMap<String, String>,
    now: &BTreeMap<String, String>,
) -> Vec<&'static str> {
    BESIDE_SETTINGS
        .into_iter()
        .filter(|name| was.get(*name) != now.get(*name))
        .collect()
}

pub(super) fn beside_settings_line(names: &[&str]) -> Option<String> {
    (!names.is_empty()).then(|| {
        format!(
            "\nthis up changes the {} the run passes on",
            names.join(" and ")
        )
    })
}

fn is_setting(name: &str) -> bool {
    !BESIDE_SETTINGS.contains(&name) && !KEEPERS_OWN.contains(&name)
}

pub fn is_secret(name: &str) -> bool {
    SECRET_ENDINGS.iter().any(|ending| name.ends_with(ending))
}

pub fn setting_changes(
    was: &BTreeMap<String, String>,
    now: &BTreeMap<String, String>,
) -> Vec<SettingChange> {
    let names: BTreeSet<&String> = was.keys().chain(now.keys()).collect();
    names
        .into_iter()
        .filter(|name| is_setting(name) && was.get(*name) != now.get(*name))
        .map(|name| {
            let hidden = is_secret(name);
            let shown = |value: &String| {
                if hidden {
                    HIDDEN.to_owned()
                } else {
                    value.clone()
                }
            };
            SettingChange {
                name: name.clone(),
                was: was.get(name).map(shown),
                now: now.get(name).map(shown),
                hidden,
            }
        })
        .collect()
}

pub(super) fn setting_lines(changes: &[SettingChange]) -> String {
    let shown = |value: &Option<String>, hidden: bool| match value {
        Some(value) if hidden => value.clone(),
        Some(value) => format!("{value:?}"),
        None => String::from("unset"),
    };
    changes
        .iter()
        .map(|change| {
            format!(
                "\n  {}: {} in the run, {} now",
                change.name,
                shown(&change.was, change.hidden),
                shown(&change.now, change.hidden)
            )
        })
        .collect()
}

pub fn unnamed_changes(changes: &[SettingChange], named: &[String]) -> Vec<SettingChange> {
    changes
        .iter()
        .filter(|change| change.was.is_some() && !named.contains(&change.name))
        .cloned()
        .collect()
}

pub fn how_to_settle(factory: &str, keeper: &JobName, unnamed: &[SettingChange]) -> String {
    let (hidden, printed): (Vec<_>, Vec<_>) = unnamed.iter().partition(|setting| setting.hidden);
    let mut lines = Vec::new();
    if !printed.is_empty() {
        let mut keep = vec![String::from("env")];
        keep.extend(printed.iter().map(|setting| {
            let was = setting.was.as_deref().unwrap_or_default();
            format!("{}={was}", setting.name)
        }));
        keep.extend([factory.to_owned(), String::from("up")]);
        lines.push(format!(
            "To keep what the run has, run up with it set, as in: {}",
            lane::shell_join(&keep)
        ));
    }
    if !hidden.is_empty() {
        let names = hidden
            .iter()
            .map(|setting| setting.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let start = if printed.is_empty() {
            format!("To keep what the run has, set {names} before {factory} up")
        } else {
            format!("That command leaves out {names}: set that too")
        };
        lines.push(format!(
            "{start}, to the value the run was started with. It is not printed here; the keeper's service file holds it, and systemctl --user cat {} prints that file with every value in it",
            keeper.systemd_unit()
        ));
    }
    let change: Vec<String> = unnamed
        .iter()
        .flat_map(|setting| [String::from("--change-setting"), setting.name.clone()])
        .collect();
    lines.push(format!(
        "To change it on purpose, or when the factory's own code now sets it otherwise, add: {}",
        lane::shell_join(&change)
    ));
    lines.join("\n")
}

pub fn settings_refused(unnamed: &[SettingChange], how_to_settle: &str) -> String {
    format!(
        "up changed nothing: the open run has settings that this up would change:{}\n{how_to_settle}",
        setting_lines(unnamed)
    )
}

pub fn changes_to_the_keepers(
    os: &dyn Os,
    keeper: &JobName,
    now: &BTreeMap<String, String>,
) -> anyhow::Result<EnvironmentChanges> {
    let was = os
        .service_env(keeper)
        .context("up changed nothing: it could not read the settings the open run has")?;
    Ok(
        was.map_or_else(EnvironmentChanges::default, |was| EnvironmentChanges {
            settings: setting_changes(&was, now),
            beside_settings: changes_beside_settings(&was, now),
        }),
    )
}
