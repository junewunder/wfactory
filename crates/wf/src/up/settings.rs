use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use anyhow::Context;
use os::{JobName, Os};
use secrets::{HIDDEN, names_a_secret};
use serde::{Deserialize, Serialize};

use super::keeper::{KEEPERS_OWN, open_runs_keeper};

const COULD_NOT_READ: &str = "up changed nothing: it could not read the settings the open run has";
const BESIDE_SETTINGS: [&str; 2] = ["PATH", "HOME"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvironmentChanges {
    pub settings: Vec<SettingChange>,
    pub beside_settings: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

pub fn setting_changes(
    was: &BTreeMap<String, String>,
    now: &BTreeMap<String, String>,
) -> Vec<SettingChange> {
    let names: BTreeSet<&String> = was.keys().chain(now.keys()).collect();
    names
        .into_iter()
        .filter(|name| is_setting(name) && was.get(*name) != now.get(*name))
        .map(|name| {
            let hidden = names_a_secret(name);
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

pub(super) fn ignored_settings_lines(ignored: &[SettingChange]) -> Option<String> {
    (!ignored.is_empty()).then(|| {
        format!(
            "\nthe run keeps its own settings, and these values of this shell were ignored:{}",
            lines_beside(ignored, "in this shell")
        )
    })
}

pub(super) fn setting_lines(changes: &[SettingChange]) -> String {
    lines_beside(changes, "now")
}

fn lines_beside(changes: &[SettingChange], beside: &str) -> String {
    let shown = |value: &Option<String>, hidden: bool| match value {
        Some(value) if hidden => value.clone(),
        Some(value) => format!("{value:?}"),
        None => String::from("unset"),
    };
    changes
        .iter()
        .map(|change| {
            format!(
                "\n  {}: {} in the run, {} {beside}",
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
    let mut lines = vec![String::from(
        "To keep every setting the run has, whatever this shell holds, add: --keep-settings",
    )];
    lines.extend(how_to_set_them_here(factory, keeper, unnamed));
    lines.push(format!(
        "To change it on purpose, or when the factory's own code now sets it otherwise, add: {}",
        naming(unnamed)
    ));
    lines.join("\n")
}

pub fn how_to_settle_what_was_not_kept(unnamed: &[SettingChange]) -> String {
    format!(
        "--keep-settings could not keep it: another up changed it meanwhile, and then the same command works again, or the factory's own code sets it otherwise. To take what the code sets, add: {}",
        naming(unnamed)
    )
}

fn naming(unnamed: &[SettingChange]) -> String {
    let words: Vec<String> = unnamed
        .iter()
        .flat_map(|setting| [String::from("--change-setting"), setting.name.clone()])
        .collect();
    lane::shell_join(&words)
}

fn how_to_set_them_here(factory: &str, keeper: &JobName, unnamed: &[SettingChange]) -> Vec<String> {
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
            "Or run up with it set to what the run has, as in: {}",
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
            format!("Or set {names} before {factory} up")
        } else {
            format!("That command leaves out {names}: set that too")
        };
        lines.push(format!(
            "{start}, to the value the run was started with. It is not printed here; the keeper's service file holds it, and systemctl --user cat {} prints that file with every value in it",
            keeper.systemd_unit()
        ));
    }
    lines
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
    let was = os.service_env(keeper).context(COULD_NOT_READ)?;
    Ok(
        was.map_or_else(EnvironmentChanges::default, |was| EnvironmentChanges {
            settings: setting_changes(&was, now),
            beside_settings: changes_beside_settings(&was, now),
        }),
    )
}

pub const KEPT_SETTINGS_ENV: &str = "WF_KEPT_SETTINGS";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptSettings {
    pub from_the_run: BTreeMap<String, String>,
    pub not_in_the_run: Vec<String>,
    pub ignored: Vec<SettingChange>,
}

impl KeptSettings {
    pub fn unless_the_same(
        was: &BTreeMap<String, String>,
        now: &BTreeMap<String, String>,
        named: &[String],
    ) -> Option<KeptSettings> {
        let mut differs = setting_changes(was, now);
        differs.retain(|change| !named.contains(&change.name));
        if differs.is_empty() {
            return None;
        }
        Some(KeptSettings {
            from_the_run: was
                .iter()
                .filter(|(name, _)| is_setting(name) && !named.contains(name))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            not_in_the_run: differs
                .iter()
                .filter(|change| change.was.is_none())
                .map(|change| change.name.clone())
                .collect(),
            ignored: differs
                .into_iter()
                .filter(|change| change.now.is_some())
                .collect(),
        })
    }

    pub fn start_up_again_with_them(&self) -> anyhow::Error {
        let again = || {
            let ignored = serde_json::to_string(&self.ignored)?;
            let mut up = Command::new(os::executable()?);
            up.args(std::env::args_os().skip(1));
            for name in &self.not_in_the_run {
                up.env_remove(name);
            }
            up.envs(&self.from_the_run).env(KEPT_SETTINGS_ENV, ignored);
            crate::logging::flush_the_log();
            Err::<std::convert::Infallible, anyhow::Error>(up.exec().into())
        };
        let Err(why) = again();
        why.context("up changed nothing: it could not start itself again with the run's settings")
    }
}

pub fn ignored_before_up_started_again(
    in_its_process: Option<String>,
) -> anyhow::Result<Option<Vec<SettingChange>>> {
    in_its_process
        .map(|ignored| serde_json::from_str(&ignored))
        .transpose()
        .with_context(|| {
            format!(
                "up changed nothing: {KEPT_SETTINGS_ENV} is not what up sets for itself: unset it"
            )
        })
}

pub fn settings_to_keep(os: &dyn Os, state_dir: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let keeper = open_runs_keeper(state_dir)?.context(
        "up changed nothing: no run is open, so --keep-settings has no settings to keep: leave it out to start a run with this shell's",
    )?;
    os.service_env(&keeper)
        .context(COULD_NOT_READ)?
        .with_context(|| {
            format!(
                "{COULD_NOT_READ}: its keeper's service {} is gone. Run up without --keep-settings, with each variable the factory passes to its lanes set in this shell",
                keeper.systemd_unit()
            )
        })
}
