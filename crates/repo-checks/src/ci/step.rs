use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::carried::Carried;
use super::expression::{self, OPENS, World};
use super::{Reason, Runner, Runs, RunsHere, Step, System, What, condition, matrix, text, texts};
use crate::files::Files;
use crate::followed::{Followed, Follower};
use crate::judge::Index;
use crate::{Called, paths, shell, wrappers};

pub type Named = BTreeMap<String, String>;

const DEEPEST: usize = 8;
const USUAL_SHELL: &str = "bash";
const SHELLS_LIKE_SH: &[&str] = &["sh", "bash", "pwsh", "powershell", "cmd"];
const BY_HAND: &[&str] = &["sh", "bash"];
const SET_BY_GITHUB: &[&str] = &["GITHUB_", "RUNNER_"];
const STANDS_FOR_AN_EXPRESSION: &str = "$_";
const BETWEEN_SETTINGS: &str = "\0";
const FILE_FOR_LATER_STEPS: &str = "$GITHUB_ENV";

pub fn is_like_sh(shell: &str) -> bool {
    let program = shell.split_whitespace().next().unwrap_or_default();
    SHELLS_LIKE_SH.contains(&paths::file_name(program))
}

fn is_one_plain_command(command: &str) -> bool {
    command
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || " _@%+=:,./-".contains(c))
}

fn by_hand(settings: &[String], command: &str, directory: &str, shell: &str) -> Option<String> {
    let program = shell.split_whitespace().next().map(paths::file_name)?;
    if command.contains(OPENS) || !BY_HAND.contains(&program) {
        return None;
    }
    let mut set = String::new();
    for setting in settings {
        let (name, value) = setting.split_once('=')?;
        if value.contains(OPENS) || !wrappers::is_assignment(setting) {
            return None;
        }
        set.push_str(&format!("{name}={} ", shell::quoted(value)));
    }
    let needs_a_shell = !settings.is_empty() && !is_one_plain_command(command);
    let command = if needs_a_shell || command.contains('\n') {
        format!("{program} -ec {}", shell::quoted(command))
    } else {
        command.to_owned()
    };
    Some(match directory {
        paths::TOP => format!("{set}{command}"),
        directory => format!("cd {} && {set}{command}", shell::quoted(directory)),
    })
}

fn without_expressions(text: &str) -> String {
    expression::filled(text, |name| {
        let stands_for_it = if name == "github.env" {
            FILE_FOR_LATER_STEPS
        } else {
            STANDS_FOR_AN_EXPRESSION
        };
        Some(stands_for_it.to_owned())
    })
}

#[derive(Default)]
struct StoodFor(BTreeMap<String, String>);

impl StoodFor {
    fn taken_out_of(&mut self, text: &str) -> String {
        let mut read = text.to_owned();
        for expression in expression::each_as_written(text) {
            if without_expressions(expression) != STANDS_FOR_AN_EXPRESSION {
                continue;
            }
            let stands_for_it = format!("{STANDS_FOR_AN_EXPRESSION}{}_", self.0.len());
            read = read.replacen(expression, &stands_for_it, 1);
            self.0.insert(stands_for_it, expression.to_owned());
        }
        without_expressions(&read)
    }

    fn put_back_in(&self, text: &mut String) {
        for (stands_for_it, expression) in &self.0 {
            if text.contains(stands_for_it.as_str()) {
                *text = text.replace(stands_for_it.as_str(), expression);
            }
        }
    }
}

pub fn filled(text: &str, inputs: &Named, env: &Named) -> String {
    expression::filled(text, |name| {
        let (context, key) = name.split_once('.')?;
        match context {
            "inputs" => inputs.get(key).cloned(),
            "env" => env.get(key).cloned(),
            _ => None,
        }
    })
}

pub fn named(value: Option<&Value>, inputs: &Named, env: &Named) -> Named {
    let Some(Value::Object(values)) = value else {
        return Named::new();
    };
    values
        .iter()
        .map(|(name, value)| {
            let value = text(value).unwrap_or_default();
            (name.clone(), filled(&value, inputs, env))
        })
        .collect()
}

pub fn setting(run_defaults: &[Option<&Value>], name: &str) -> Option<String> {
    run_defaults
        .iter()
        .flatten()
        .find_map(|defaults| text(defaults.get("run")?.get(name)?))
}

pub struct Runners {
    pub each: Vec<Runner>,
    named_by: Option<String>,
}

fn system_of(labels: &str) -> Option<System> {
    if labels.contains(OPENS) {
        return None;
    }
    let labels = labels.to_ascii_lowercase();
    labels
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find_map(|word| {
            let starts = |names: &[&str]| names.iter().any(|name| word.starts_with(name));
            if starts(&["ubuntu", "linux", "debian"]) {
                Some(System::Linux)
            } else if starts(&["macos", "osx"]) || word == "mac" {
                Some(System::Mac)
            } else if starts(&["windows"]) || word == "win" {
                Some(System::Windows)
            } else {
                None
            }
        })
}

impl Runners {
    pub fn of(runs_on: Option<&Value>, inputs: &Named, matrices: &[Value]) -> Runners {
        let labels = match runs_on {
            Some(Value::Object(chosen)) => {
                let mut labels = texts(chosen.get("group"));
                labels.extend(texts(chosen.get("labels")));
                labels
            }
            other => texts(other),
        };
        let written = filled(&labels.join(", "), inputs, &Named::new());
        let inside = expression::without_braces(&written);
        let named_by = (inside != written).then(|| inside.to_owned());
        let each = matrix::each_value_filled_in(&written, matrices)
            .into_iter()
            .map(|labels| Runner {
                system: system_of(&labels),
                labels,
            })
            .collect();
        Runners { each, named_by }
    }
}

pub struct Around<'a> {
    pub scripts: &'a Index<'a>,
    pub files: &'a Files,
    pub here: System,
    pub events: Vec<&'a str>,
    pub inputs: &'a Named,
    pub env: Named,
    pub matrices: &'a [Value],
    pub runners: Runners,
    pub directory: Option<String>,
    pub shell: Option<String>,
    pub services: Vec<String>,
    pub container: Option<String>,
}

struct Reads<'a> {
    matrices: &'a [Value],
    carried: &'a Carried,
    secrets: BTreeSet<String>,
    outputs: BTreeSet<String>,
    from_github: BTreeSet<String>,
    may_be_outputs: BTreeSet<String>,
}

impl<'a> Reads<'a> {
    fn of(matrices: &'a [Value], carried: &'a Carried) -> Reads<'a> {
        Reads {
            matrices,
            carried,
            secrets: BTreeSet::new(),
            outputs: BTreeSet::new(),
            from_github: BTreeSet::new(),
            may_be_outputs: BTreeSet::new(),
        }
    }

    fn add(&mut self, text: &str) {
        self.add_at(text, 0);
    }

    fn add_at(&mut self, text: &str, depth: usize) {
        for name in expression::all_in(text)
            .into_iter()
            .flat_map(expression::names_in)
        {
            let lowercase = name.to_ascii_lowercase();
            let context = lowercase.split('.').next().unwrap_or_default();
            let key = name.get(context.len() + 1..).unwrap_or_default();
            match context {
                "secrets" => {
                    let secret = if key.is_empty() { "every secret" } else { key };
                    self.secrets.insert(secret.to_owned());
                }
                "github" if lowercase == "github.token" => {
                    self.secrets.insert(String::from("GITHUB_TOKEN"));
                }
                "steps" | "needs" => {
                    self.outputs.insert(name);
                }
                "env" if self.carried.names.contains(key) => {
                    self.outputs.insert(name);
                }
                "env" if self.carried.has_unread_names => {
                    self.may_be_outputs.insert(name);
                }
                "matrix" if !key.is_empty() => {
                    for value in matrix::values(self.matrices, key) {
                        if depth < DEEPEST {
                            self.add_at(&value, depth + 1);
                        }
                    }
                }
                _ => {
                    self.from_github.insert(name);
                }
            }
        }
    }
}

fn variables(command: &str) -> BTreeSet<&str> {
    command
        .split('$')
        .skip(1)
        .filter_map(|after| {
            let after = after.strip_prefix('{').unwrap_or(after);
            let after = after.strip_prefix("env:").unwrap_or(after);
            let end = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            (end > 0).then_some(&after[..end])
        })
        .collect()
}

struct Condition<'a> {
    words: Option<String>,
    runners: Vec<&'a Runner>,
}

impl Around<'_> {
    fn condition(&self, step: &Value) -> Result<Option<Condition<'_>>, &'static str> {
        let Some(words) = condition(step)? else {
            return Ok(Some(Condition {
                words: None,
                runners: self.runners.each.iter().collect(),
            }));
        };
        let mut always = true;
        let mut runners = Vec::new();
        for runner in &self.runners.each {
            let named_by = self.runners.named_by.as_deref();
            let held = self.events.iter().map(|event| {
                let world = World {
                    event,
                    system: runner.system,
                    known: named_by
                        .map(|name| (name, runner.labels.as_str()))
                        .filter(|(_, labels)| !labels.contains(OPENS)),
                };
                expression::holds(&words, &world)
            });
            let held: Vec<Option<bool>> = held.collect();
            always &= held.iter().all(|held| *held == Some(true));
            if held.iter().any(|held| *held != Some(false)) {
                runners.push(runner);
            }
        }
        Ok((!runners.is_empty()).then(|| Condition {
            words: (!always).then_some(words),
            runners,
        }))
    }

    fn of_the_system(&self, runners: &[&Runner]) -> Option<Reason> {
        if runners
            .iter()
            .any(|runner| runner.system == Some(self.here))
        {
            return None;
        }
        let unknown: Vec<String> = runners
            .iter()
            .filter(|runner| runner.system.is_none())
            .map(|runner| runner.labels.clone())
            .collect();
        if !unknown.is_empty() {
            return Some(Reason::CannotTellTheSystem { runners: unknown });
        }
        let systems: BTreeSet<System> = runners.iter().filter_map(|runner| runner.system).collect();
        Some(Reason::NeedsAnotherSystem {
            systems: systems.into_iter().collect(),
        })
    }

    fn given(
        &self,
        step: &Value,
        name: &str,
        otherwise: Option<&String>,
        env: &Named,
    ) -> Option<String> {
        let written = step.get(name).and_then(text);
        let written = written.or_else(|| otherwise.cloned())?;
        Some(filled(&written, self.inputs, env))
    }

    fn scripts_called(&self, command: &str, directory: &str, shell: &str) -> Vec<Called> {
        let mut calls = Vec::new();
        for [command, directory, shell] in
            matrix::filled_in_together([command, directory, shell], self.matrices)
        {
            if !is_like_sh(&shell) {
                continue;
            }
            let directory = paths::joined(paths::TOP, &directory);
            let read = without_expressions(&command);
            for called in self.scripts.scripts_called(&read, directory.as_deref()) {
                if !calls.contains(&called) {
                    calls.push(called);
                }
            }
        }
        calls
    }

    fn runs(&self, own_env: &Named, command: &str, directory: &str, shell: &str) -> Runs {
        let mut runs = Runs::default();
        let settings: Vec<String> = own_env
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        let settings = settings.join(BETWEEN_SETTINGS);
        for (at, [command, directory, shell, settings]) in
            matrix::filled_in_together([command, directory, shell, &settings], self.matrices)
                .into_iter()
                .enumerate()
        {
            let directory = paths::joined(paths::TOP, &directory);
            let settings: Vec<String> = settings
                .split(BETWEEN_SETTINGS)
                .filter(|setting| !setting.is_empty())
                .map(str::to_owned)
                .collect();
            if at == 0 {
                runs.by_hand = directory
                    .as_deref()
                    .and_then(|directory| by_hand(&settings, &command, directory, &shell));
            }
            let followed = if is_like_sh(&shell) {
                let mut stood_for = StoodFor::default();
                let read = stood_for.taken_out_of(&command);
                let settings: Vec<String> = settings
                    .iter()
                    .map(|setting| stood_for.taken_out_of(setting))
                    .collect();
                let mut followed = Follower::new(self.scripts, self.files).step(
                    &settings,
                    &read,
                    directory.as_deref(),
                );
                for one in &mut followed {
                    one.change_each_text(&|text| stood_for.put_back_in(text));
                }
                followed
            } else {
                vec![Followed::not_a_shells(&command)]
            };
            for one in followed {
                if !runs.followed.contains(&one) {
                    runs.followed.push(one);
                }
            }
        }
        runs
    }

    pub fn carry_on(&self, step: &Value, carried: &mut Carried) {
        let Some(command) = step.get("run").and_then(text) else {
            return;
        };
        let command = without_expressions(&filled(&command, self.inputs, &self.env));
        let shell = self.given(step, "shell", self.shell.as_ref(), &self.env);
        if shell.as_deref().is_none_or(is_like_sh) {
            carried.add_written_by(&command);
        } else {
            carried.add_written_by_another_language(&command);
        }
    }

    fn command(&self, step: &Value, command: &str, env: &Named, own_env: &Named) -> What {
        let shell = self.given(step, "shell", self.shell.as_ref(), env);
        let written = self.given(step, "working-directory", self.directory.as_ref(), env);
        let directory = paths::joined(paths::TOP, written.as_deref().unwrap_or(paths::TOP));
        let from = written.as_deref().unwrap_or(paths::TOP);
        let by = shell.as_deref().unwrap_or(USUAL_SHELL);
        let calls = self.scripts_called(command, from, by);
        let runs = self.runs(own_env, command, from, by);
        What::Command {
            command: command.to_owned(),
            directory: match directory {
                Some(directory) => paths::shown(&directory),
                None => written.unwrap_or_default(),
            },
            shell,
            calls,
            runs,
        }
    }

    pub fn step(&self, step: &Value, carried: &Carried) -> Result<Option<Step>, &'static str> {
        let Some(Condition { words, runners }) = self.condition(step)? else {
            return Ok(None);
        };
        let mut set_around = self.env.clone();
        set_around.retain(|name, _| !carried.names.contains(name));
        let own_env = named(step.get("env"), self.inputs, &set_around);
        let mut env = set_around.clone();
        env.extend(own_env.clone());
        let mut reads = Reads::of(self.matrices, carried);
        let mut add = |text: &str| reads.add(text);
        own_env.values().for_each(|value| add(value));
        let mut because = Vec::new();
        let (what, mentioned) = match (step.get("run"), step.get("uses").and_then(text)) {
            (Some(run), None) => {
                let command = text(run).ok_or("its run is not text")?;
                let command = filled(command.trim_end(), self.inputs, &env);
                add(&command);
                let what = self.command(step, &command, &env, &own_env);
                if let What::Command { directory, .. } = &what {
                    add(directory);
                }
                let mentioned: BTreeSet<String> =
                    variables(&command).into_iter().map(str::to_owned).collect();
                (what, mentioned)
            }
            (None, Some(action)) => {
                named(step.get("with"), self.inputs, &env)
                    .values()
                    .for_each(|value| add(value));
                because.push(Reason::UsesAnAction {
                    action: action.clone(),
                });
                (What::Action { action }, BTreeSet::new())
            }
            _ => return Err("it has neither a run nor a uses, or both"),
        };
        let mut around = Reads::of(self.matrices, carried);
        let is_set_around = |name: &String| !own_env.contains_key(name);
        for (name, value) in set_around.iter().filter(|(name, _)| is_set_around(name)) {
            if mentioned.contains(name) {
                reads.add(value);
            } else {
                around.add(value);
            }
        }
        for name in carried.names.iter().filter(|name| is_set_around(name)) {
            if mentioned.contains(name) {
                reads.outputs.insert(format!("${name}"));
            } else if !reads.outputs.contains(&format!("env.{name}")) {
                around.outputs.insert(format!("${name}"));
            }
        }
        if carried.has_unread_names {
            around.outputs.insert(FILE_FOR_LATER_STEPS.to_owned());
        }
        around.outputs.append(&mut around.may_be_outputs);
        around.outputs.append(&mut reads.may_be_outputs);
        reads.from_github.extend(
            mentioned
                .iter()
                .filter(|name| !env.contains_key(*name))
                .filter(|name| SET_BY_GITHUB.iter().any(|start| name.starts_with(start)))
                .map(|name| format!("${name}")),
        );
        let besides = |around: BTreeSet<String>, read: &BTreeSet<String>| -> BTreeSet<String> {
            around.difference(read).cloned().collect()
        };
        let may_read_secrets = besides(around.secrets, &reads.secrets);
        let may_read_outputs = besides(around.outputs, &reads.outputs);
        let may_read_from_github = besides(around.from_github, &reads.from_github);
        type OfNames = fn(Vec<String>) -> Reason;
        let of_names: [(BTreeSet<String>, OfNames); 7] = [
            (reads.secrets, |names| Reason::ReadsASecret { names }),
            (reads.outputs, |names| Reason::NeedsAnEarlierOutput {
                names,
            }),
            (reads.from_github, |names| Reason::NeedsAValueFromGithub {
                names,
            }),
            (may_read_secrets, |names| Reason::MayReadASecret { names }),
            (may_read_outputs, |names| Reason::MayReadAnEarlierOutput {
                names,
            }),
            (may_read_from_github, |names| {
                Reason::MayReadAValueFromGithub { names }
            }),
            (self.services.iter().cloned().collect(), |names| {
                Reason::ExpectsServices { names }
            }),
        ];
        because.extend(self.of_the_system(&runners));
        let also_on: BTreeSet<System> = runners
            .iter()
            .filter_map(|runner| runner.system)
            .filter(|system| *system != self.here)
            .collect();
        because.extend(
            of_names
                .into_iter()
                .filter(|(names, _)| !names.is_empty())
                .map(|(names, reason)| reason(names.into_iter().collect())),
        );
        because.extend(
            self.container
                .clone()
                .map(|image| Reason::RunsInAContainer { image }),
        );
        Ok(Some(Step {
            name: step
                .get("name")
                .and_then(text)
                .map(|name| filled(&name, self.inputs, &env)),
            what,
            condition: words,
            runs_here: RunsHere::given(&because),
            because,
            also_on: also_on.into_iter().collect(),
            guides: Vec::new(),
        }))
    }
}
