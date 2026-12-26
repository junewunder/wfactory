use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::expression::{self, OPENS, World};
use super::{Reason, Runner, RunsHere, Step, System, What, matrix, text, texts};
use crate::judge::Index;
use crate::paths;

pub type Named = BTreeMap<String, String>;

const DEEPEST: usize = 8;
const SHELLS_LIKE_SH: &[&str] = &["sh", "bash", "pwsh", "powershell", "cmd"];
const SET_BY_GITHUB: &[&str] = &["GITHUB_", "RUNNER_"];
const STANDS_FOR_AN_EXPRESSION: &str = "$_";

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

#[derive(Default)]
struct Reads {
    secrets: BTreeSet<String>,
    outputs: BTreeSet<String>,
    from_github: BTreeSet<String>,
}

impl Reads {
    fn add(&mut self, text: &str, matrices: &[Value], depth: usize) {
        for name in expression::all_in(text)
            .into_iter()
            .flat_map(expression::names_in)
        {
            let lowercase = name.to_ascii_lowercase();
            let context = lowercase.split('.').next().unwrap_or_default();
            match context {
                "secrets" => {
                    let secret = name.split_once('.').map_or("every secret", |(_, key)| key);
                    self.secrets.insert(secret.to_owned());
                }
                "github" if lowercase == "github.token" => {
                    self.secrets.insert(String::from("GITHUB_TOKEN"));
                }
                "steps" | "needs" => {
                    self.outputs.insert(name);
                }
                "matrix" if lowercase != context => {
                    let key = &name[context.len() + 1..];
                    for value in matrix::values(matrices, key) {
                        if depth < DEEPEST {
                            self.add(&value, matrices, depth + 1);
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
    fn condition(&self, step: &Value) -> Option<Condition<'_>> {
        let Some(words) = step.get("if").and_then(text) else {
            return Some(Condition {
                words: None,
                runners: self.runners.each.iter().collect(),
            });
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
        (!runners.is_empty()).then(|| Condition {
            words: (!always).then(|| words.trim().to_owned()),
            runners,
        })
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

    fn command(&self, step: &Value, command: &str, env: &Named) -> What {
        let given = |name: &str, otherwise: &Option<String>| {
            let written = step.get(name).and_then(text);
            let written = written.or_else(|| otherwise.clone())?;
            Some(filled(&written, self.inputs, env))
        };
        let shell = given("shell", &self.shell);
        let written = given("working-directory", &self.directory);
        let directory = paths::joined(paths::TOP, written.as_deref().unwrap_or(paths::TOP));
        let is_like_sh = shell.as_deref().is_none_or(|shell| {
            let program = shell.split_whitespace().next().unwrap_or_default();
            SHELLS_LIKE_SH.contains(&paths::file_name(program))
        });
        let calls = if is_like_sh {
            let read = expression::filled(command, |_| Some(STANDS_FOR_AN_EXPRESSION.to_owned()));
            self.scripts.scripts_called(&read, directory.as_deref())
        } else {
            Vec::new()
        };
        What::Command {
            command: command.to_owned(),
            directory: match directory {
                Some(directory) => paths::shown(&directory),
                None => written.unwrap_or_default(),
            },
            shell,
            calls,
        }
    }

    pub fn step(&self, step: &Value) -> Result<Option<Step>, &'static str> {
        let Some(Condition { words, runners }) = self.condition(step) else {
            return Ok(None);
        };
        let own_env = named(step.get("env"), self.inputs, &self.env);
        let mut env = self.env.clone();
        env.extend(own_env.clone());
        let mut reads = Reads::default();
        let mut add = |text: &str| reads.add(text, self.matrices, 0);
        own_env.values().for_each(|value| add(value));
        let mut because = Vec::new();
        let (what, mentioned) = match (step.get("run"), step.get("uses").and_then(text)) {
            (Some(run), None) => {
                let command = text(run).ok_or("its run is not text")?;
                let command = filled(command.trim_end(), self.inputs, &env);
                add(&command);
                let what = self.command(step, &command, &env);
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
        let mut around = Reads::default();
        for (name, value) in &self.env {
            if own_env.contains_key(name) {
                continue;
            }
            if mentioned.contains(name) {
                reads.add(value, self.matrices, 0);
            } else {
                around.add(value, self.matrices, 0);
            }
        }
        reads.from_github.extend(
            mentioned
                .iter()
                .filter(|name| !env.contains_key(*name))
                .filter(|name| SET_BY_GITHUB.iter().any(|start| name.starts_with(start)))
                .map(|name| format!("${name}")),
        );
        let mut may_read = around.secrets;
        may_read.retain(|name| !reads.secrets.contains(name));
        type OfNames = fn(Vec<String>) -> Reason;
        let of_names: [(BTreeSet<String>, OfNames); 5] = [
            (reads.secrets, |names| Reason::ReadsASecret { names }),
            (reads.outputs, |names| Reason::NeedsAnEarlierOutput {
                names,
            }),
            (reads.from_github, |names| Reason::NeedsAValueFromGithub {
                names,
            }),
            (may_read, |names| Reason::MayReadASecret { names }),
            (self.services.iter().cloned().collect(), |names| {
                Reason::ExpectsServices { names }
            }),
        ];
        because.extend(self.of_the_system(&runners));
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
        }))
    }
}
