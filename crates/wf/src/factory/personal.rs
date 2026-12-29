use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, ensure};
use lane::Personal;
use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use super::Factory;
use crate::cli::FactoryCommand;
use crate::first_look::work_tree::repository_of;
use crate::logging::toplevel_by_files_or_git;
use crate::output::Render;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    all: Table,
    repo: BTreeMap<String, Table>,
}

#[derive(Debug, Serialize)]
pub(super) struct Listed {
    settings: Vec<Setting>,
}

#[derive(Debug, Serialize)]
struct Setting {
    name: &'static str,
    value: Value,
    source: &'static str,
    variable: String,
    help: &'static str,
}

impl Render for Listed {
    fn human(&self) -> String {
        if self.settings.is_empty() {
            return "This factory declares no personal settings.".to_owned();
        }
        self.settings
            .iter()
            .map(|s| {
                format!(
                    "{} = {} (from {}, {}, {})\n  {}",
                    s.name,
                    s.value,
                    s.source,
                    s.value.type_str(),
                    s.variable,
                    s.help
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn read(file: &Path) -> anyhow::Result<File> {
    if !file.is_absolute() {
        return Ok(File::default());
    }
    let resolved = match file.canonicalize() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(File::default()),
        other => other?,
    };
    if let Some(top) = toplevel_by_files_or_git() {
        let repository = repository_of(&top);
        for dir in resolved.ancestors().skip(1) {
            let in_project = dir == top
                || repository
                    .as_ref()
                    .is_some_and(|own| repository_of(dir).as_ref() == Some(own));
            ensure!(
                !in_project,
                "move personal.toml outside the checkout at {}",
                dir.display()
            );
        }
    }
    Ok(toml::from_str(&std::fs::read_to_string(resolved)?)?)
}

fn passed(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadFrom {
    Run,
    Shell,
    ShellWithTheRunsSettings,
}

pub(super) struct Declaration {
    name: &'static str,
    help: &'static str,
    pub(super) variable: String,
    default: Value,
    parse: fn(&str) -> Option<Value>,
}

impl ReadFrom {
    fn for_a_member_of(run: Option<i64>) -> ReadFrom {
        match run {
            Some(_) => ReadFrom::Run,
            None => ReadFrom::Shell,
        }
    }
}

impl Declaration {
    fn check(&self, value: &Value) -> anyhow::Result<()> {
        ensure!(
            self.default.type_str() == value.type_str() && (self.parse)(&passed(value)).is_some(),
            "set {} to a valid {}",
            self.name,
            self.default.type_str()
        );
        Ok(())
    }

    fn parse_environment(&self, text: &str) -> anyhow::Result<Value> {
        let expected = match &self.default {
            Value::Boolean(_) => "true or false",
            Value::Integer(_) => "a whole number in range",
            _ => "a string",
        };
        (self.parse)(text).with_context(|| format!("set {} to {expected}", self.variable))
    }
}

impl Listed {
    pub(super) fn defaulted_variables(&self) -> impl Iterator<Item = &str> {
        self.settings
            .iter()
            .filter(|s| s.source == "default")
            .map(|s| s.variable.as_str())
    }

    pub(super) fn variables(self) -> impl Iterator<Item = (String, String)> {
        self.settings
            .into_iter()
            .map(|s| (s.variable, passed(&s.value)))
    }
}

impl Factory {
    pub fn personal<T: Into<Value> + FromStr>(mut self, setting: Personal<T>) -> Factory {
        self.personal.push(Declaration {
            variable: setting.variable(),
            parse: |text| text.parse::<T>().ok().map(Into::into),
            name: setting.name,
            default: setting.default.into(),
            help: setting.help,
        });
        self
    }

    pub(super) fn check_personal(&self) -> anyhow::Result<()> {
        let mut names = BTreeSet::new();
        for setting in &self.personal {
            let name = setting.name;
            ensure!(
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'),
                "use lowercase letters, digits and underscores for the personal setting {name:?}"
            );
            ensure!(
                names.insert(name),
                "declare the personal setting {name} only once"
            );
            ensure!(
                !setting.help.trim().is_empty() && !setting.help.contains(['\n', '\r']),
                "give the personal setting {name} one line of help"
            );
            ensure!(
                matches!(
                    setting.default,
                    Value::Boolean(_) | Value::Integer(_) | Value::String(_)
                ),
                "declare {name} as a boolean, integer or string"
            );
            ensure!(
                !self.env.iter().any(|(key, _)| key == &setting.variable),
                "remove {} from Factory::env, it sets {name} twice",
                setting.variable
            );
        }
        Ok(())
    }

    pub(super) fn pass_personal(&mut self, command: &FactoryCommand) -> anyhow::Result<()> {
        let from = match command {
            FactoryCommand::Keep => ReadFrom::Run,
            FactoryCommand::Lane(args) => ReadFrom::for_a_member_of(args.run),
            FactoryCommand::Lander(args) => ReadFrom::for_a_member_of(args.run),
            FactoryCommand::StackLander(args) => ReadFrom::for_a_member_of(args.run),
            FactoryCommand::Up(args) if args.back => return Ok(()),
            FactoryCommand::Up(args) if super::up::kept_before(args).is_some() => {
                ReadFrom::ShellWithTheRunsSettings
            }
            FactoryCommand::Up(_) => ReadFrom::Shell,
            _ => return Ok(()),
        };
        let listed = self.personal_settings(from)?;
        self.env.extend(listed.variables());
        Ok(())
    }

    pub(super) fn personal_settings(&self, from: ReadFrom) -> anyhow::Result<Listed> {
        let path = jobs::machine_file().with_file_name("personal.toml");
        let env = std::env::vars_os()
            .filter(|(name, _)| {
                self.personal.iter().any(|s| name == s.variable.as_str())
                    || (from == ReadFrom::Shell
                        && name.as_encoded_bytes().starts_with(b"WF_PERSONAL_")
                        && !self
                            .planned_env
                            .keys()
                            .any(|planned| name == planned.as_str()))
            })
            .map(|(name, value)| {
                let name = name
                    .into_string()
                    .ok()
                    .context("use UTF-8 for personal setting names")?;
                let value = value
                    .into_string()
                    .ok()
                    .with_context(|| format!("use UTF-8 for {name}"))?;
                Ok((name, value))
            })
            .collect::<anyhow::Result<BTreeMap<_, _>>>()?;
        self.resolve_personal((from != ReadFrom::Run).then_some(path.as_path()), &env)
    }

    fn resolve_personal(
        &self,
        path: Option<&Path>,
        env: &BTreeMap<String, String>,
    ) -> anyhow::Result<Listed> {
        let names = self
            .personal
            .iter()
            .map(|s| s.name)
            .collect::<Vec<_>>()
            .join(", ");
        let declared = if names.is_empty() { "none" } else { &names };
        let Some(path) = path else {
            return self.values(&File::default(), env, declared);
        };
        for key in env.keys() {
            ensure!(
                self.personal.iter().any(|s| &s.variable == key),
                "unknown personal setting {key}. Declared settings: {declared}"
            );
        }
        let file = read(path).with_context(|| {
            format!(
                "{} ([all] or [repo.\"OWNER/REPO\"]). Declared settings: {declared}",
                path.display()
            )
        })?;
        self.values(&file, env, declared)
            .with_context(|| path.display().to_string())
    }

    fn values(
        &self,
        file: &File,
        env: &BTreeMap<String, String>,
        declared: &str,
    ) -> anyhow::Result<Listed> {
        let repository = if file.repo.is_empty() {
            None
        } else {
            crate::logging::git_toplevel().and_then(|top| {
                lane::github_repositories(&top, Some(&self.remote))
                    .into_iter()
                    .flatten()
                    .next()
            })
        };
        let here = repository.as_ref().and_then(|repo| {
            file.repo
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(repo))
                .map(|(_, table)| table)
        });
        for table in [Some(&file.all), here].into_iter().flatten() {
            for (name, value) in table {
                let setting = self
                    .personal
                    .iter()
                    .find(|s| s.name == name)
                    .with_context(|| {
                        format!("unknown personal setting {name:?}. Declared settings: {declared}")
                    })?;
                setting.check(value)?;
            }
        }
        let mut settings = Vec::new();
        for setting in &self.personal {
            let name = setting.name;
            let variable = setting.variable.clone();
            let (value, source) = if let Some(raw) = env.get(&variable) {
                (setting.parse_environment(raw)?, "environment")
            } else if let Some(value) = here.and_then(|table| table.get(name)) {
                (value.clone(), "this repository")
            } else if let Some(value) = file.all.get(name) {
                (value.clone(), "all projects")
            } else {
                (setting.default.clone(), "default")
            };
            settings.push(Setting {
                name,
                value,
                source,
                variable,
                help: setting.help,
            });
        }
        Ok(Listed { settings })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory::up::tests::{asks_no_worker, up_of};

    fn factory() -> Factory {
        asks_no_worker()
            .personal(Personal {
                name: "copies",
                default: 1u8,
                help: "How many copies to make.",
            })
            .personal(Personal {
                name: "paper",
                default: String::from("plain"),
                help: "Which paper to use.",
            })
    }

    #[test]
    fn the_run_keeps_the_values_it_started_with_after_the_personal_file_changes() {
        let mut factory = factory().checked().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("personal.toml");
        std::fs::write(&path, "[all]\ncopies = 4\npaper = \"lined\"").unwrap();
        let listed = factory
            .resolve_personal(Some(&path), &BTreeMap::new())
            .unwrap();
        assert_eq!(listed.settings.len(), 2);
        factory.env.extend(listed.variables());
        up_of(
            &factory,
            &test_services::Scripted::new(),
            dir.path(),
            &["--lanes", "1"],
        )
        .unwrap();
        std::fs::write(&path, "[all]\ncopies = 2").unwrap();
        let mut store =
            crate::commands::open_store(&dir.path().join("state"), jiff::Timestamp::UNIX_EPOCH)
                .unwrap();
        let runs = tracker::Runs::new(&mut store);
        let run = runs.open_run().unwrap().unwrap();
        let kept = runs.as_a_last_run(run.id).unwrap().variables.unwrap().kept;
        assert_eq!(kept["WF_PERSONAL_COPIES"], "4");
        assert_eq!(kept["WF_PERSONAL_PAPER"], "lined");
    }

    #[test]
    fn only_declared_names_and_values_of_the_declared_type_are_accepted() {
        let factory = factory();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("personal.toml");
        for line in ["copise = 1", "copies = 256", "paper = true"] {
            std::fs::write(&path, format!("[all]\n{line}")).unwrap();
            assert!(
                factory
                    .resolve_personal(Some(&path), &BTreeMap::new())
                    .is_err(),
                "refuse {line}"
            );
        }
        let env = BTreeMap::from([("WF_PERSONAL_COPISE".into(), "3".into())]);
        let error = factory
            .resolve_personal(Some(&path), &env)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("WF_PERSONAL_COPISE") && error.contains("copies, paper"),
            "{error}"
        );
    }
}
