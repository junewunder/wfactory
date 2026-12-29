use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::carried::Carried;
use super::expression::{self, OPENS, World};
use super::step::{Around, Named, Runners, filled, named, setting};
use super::{
    Found, Job, NotFollowed, NotFollowedBecause, System, Trigger, condition, matrix, text, texts,
};
use crate::files::Files;
use crate::judge::Index;
use crate::{NotRead, paths};

const FOLDER: &str = ".github/workflows";
const ENDINGS: &[&str] = &[".yml", ".yaml"];
const ON_A_PULL_REQUEST: &[&str] = &["pull_request", "pull_request_target"];
const PUSH: &str = "push";
const ANY_BRANCH: &[&str] = &["*", "**"];
const DEEPEST: usize = 10;

fn is_a_workflow(file: &str) -> bool {
    paths::parent(file) == FOLDER && ENDINGS.iter().any(|ending| file.ends_with(ending))
}

pub fn is_there(files: &Files) -> bool {
    files
        .names()
        .chain(files.unreadable_names().iter().map(String::as_str))
        .chain(files.marked().map(|(name, _)| name))
        .any(is_a_workflow)
}

fn parsed(text: &str) -> Result<Map<String, Value>, String> {
    let value: yaml_serde::Value =
        yaml_serde::from_str(text).map_err(|error| format!("it is not valid YAML: {error}"))?;
    match serde_json::to_value(value) {
        Ok(Value::Object(workflow)) => Ok(workflow),
        Ok(_) => Err(String::from("it holds no YAML mapping")),
        Err(error) => Err(error.to_string()),
    }
}

fn is_for_every_branch(push: &Value) -> bool {
    let branches = texts(push.get("branches"));
    if branches.is_empty() {
        return push.get("branches-ignore").is_some()
            || (push.get("tags").is_none() && push.get("tags-ignore").is_none());
    }
    branches
        .iter()
        .any(|branch| ANY_BRANCH.contains(&branch.as_str()))
}

fn triggers(on: &Value) -> Vec<Trigger> {
    let nothing = Value::Null;
    let events: Vec<(String, &Value)> = match on {
        Value::Object(events) => events
            .iter()
            .map(|(event, limits)| (event.clone(), limits))
            .collect(),
        named => texts(Some(named))
            .into_iter()
            .map(|event| (event, &nothing))
            .collect(),
    };
    let of = |wanted: &dyn Fn(&str, &Value) -> bool| -> Vec<Trigger> {
        events
            .iter()
            .filter(|(event, limits)| wanted(event, limits))
            .map(|(event, limits)| Trigger {
                event: event.clone(),
                paths: texts(limits.get("paths")),
                paths_ignore: texts(limits.get("paths-ignore")),
                branches: texts(limits.get("branches")),
                branches_ignore: texts(limits.get("branches-ignore")),
                types: texts(limits.get("types")),
            })
            .collect()
    };
    let on_a_pull_request = of(&|event, _| ON_A_PULL_REQUEST.contains(&event));
    if on_a_pull_request.is_empty() {
        return of(&|event, limits| event == PUSH && is_for_every_branch(limits));
    }
    on_a_pull_request
}

struct Within<'a> {
    workflow: String,
    on: &'a [Trigger],
    callers: Vec<&'a str>,
    names: Vec<String>,
    conditions: Vec<String>,
    matrices: Vec<Value>,
    inputs: Named,
}

struct Reader<'a> {
    workflows: &'a BTreeMap<String, Map<String, Value>>,
    scripts: &'a Index<'a>,
    files: &'a Files,
    here: System,
    found: Found,
}

pub fn read(files: &Files, scripts: &Index<'_>, here: System) -> Found {
    let mut not_read = Vec::new();
    for name in files.unreadable_names() {
        if is_a_workflow(name) {
            not_read.push(NotRead {
                file: name.clone(),
                error: String::from("its path is not UTF-8"),
            });
        }
    }
    let marked = files.marked().filter(|(name, _)| is_a_workflow(name));
    not_read.extend(marked.map(|(name, why)| NotRead {
        file: name.to_owned(),
        error: format!("it is left out, since it is {why}"),
    }));
    let mut workflows = BTreeMap::new();
    for file in files.names().filter(|file| is_a_workflow(file)) {
        match files
            .text(file)
            .and_then(|text| text.map(|text| parsed(&text)).transpose())
        {
            Ok(None) => {}
            Ok(Some(workflow)) => {
                workflows.insert(file.to_owned(), workflow);
            }
            Err(error) => not_read.push(NotRead {
                file: file.to_owned(),
                error,
            }),
        }
    }
    let mut reader = Reader {
        workflows: &workflows,
        scripts,
        files,
        here,
        found: Found {
            jobs: Vec::new(),
            not_read,
        },
    };
    for (file, workflow) in &workflows {
        let Some(on) = workflow.get("on") else {
            reader.not_read(file, String::from("it does not say what it runs on"));
            continue;
        };
        let on = triggers(on);
        if !on.is_empty() {
            let within = Within {
                workflow: workflow
                    .get("name")
                    .and_then(text)
                    .unwrap_or_else(|| file.clone()),
                on: &on,
                callers: Vec::new(),
                names: Vec::new(),
                conditions: Vec::new(),
                matrices: Vec::new(),
                inputs: Named::new(),
            };
            reader.jobs(file, workflow, &within);
        }
    }
    reader.found
}

fn worlds(on: &[Trigger]) -> impl Iterator<Item = World<'_>> {
    on.iter().map(|trigger| World {
        event: &trigger.event,
        system: None,
        known: None,
    })
}

fn is_settled_as(condition: &str, on: &[Trigger], expected: bool) -> bool {
    worlds(on).all(|world| expression::holds(condition, &world) == Some(expected))
}

fn left_out<'a>(jobs: &'a Map<String, Value>, on: &[Trigger]) -> BTreeSet<&'a str> {
    let condition = |job: &Value| condition(job).ok().flatten();
    let mut out: BTreeSet<&str> = jobs
        .iter()
        .filter(|(_, job)| {
            condition(job).is_some_and(|condition| is_settled_as(&condition, on, false))
        })
        .map(|(id, _)| id.as_str())
        .collect();
    loop {
        let before = out.len();
        for (id, job) in jobs {
            let runs_anyway = condition(job).is_some_and(|words| {
                worlds(on).any(|world| expression::runs_after_a_skipped_job(&words, &world))
            });
            let waits_for_one = texts(job.get("needs"))
                .iter()
                .any(|needed| out.contains(needed.as_str()));
            if waits_for_one && !runs_anyway {
                out.insert(id);
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

fn inputs_of(called: &Map<String, Value>, given: Named) -> Named {
    let declared = called
        .get("on")
        .and_then(|on| on.get("workflow_call")?.get("inputs")?.as_object());
    let mut inputs: Named = declared
        .into_iter()
        .flatten()
        .map(|(name, input)| {
            let default = input.get("default").and_then(text);
            (name.clone(), default.unwrap_or_default())
        })
        .collect();
    inputs.extend(given);
    inputs
}

impl<'a> Reader<'a> {
    fn not_read(&mut self, file: &str, error: String) {
        self.found.not_read.push(NotRead {
            file: file.to_owned(),
            error,
        });
    }

    fn jobs(&mut self, file: &'a str, workflow: &'a Map<String, Value>, within: &Within<'_>) {
        let Some(Value::Object(jobs)) = workflow.get("jobs") else {
            self.not_read(file, String::from("its jobs are not a mapping"));
            return;
        };
        let left_out = left_out(jobs, within.on);
        for (id, job) in jobs {
            if left_out.contains(id.as_str()) {
                continue;
            }
            if !job.is_object() {
                self.not_read(file, format!("its job {id} is not a mapping"));
                continue;
            }
            match condition(job) {
                Ok(condition) => self.job(file, workflow, (id, job, condition), within),
                Err(error) => self.not_read(file, format!("its job {id}: {error}")),
            }
        }
    }

    fn job(
        &mut self,
        file: &'a str,
        workflow: &'a Map<String, Value>,
        (id, job, condition): (&str, &'a Value, Option<String>),
        within: &Within<'_>,
    ) {
        let nothing = Named::new();
        let given_name = job.get("name").and_then(text);
        let mut name = filled(
            given_name.as_deref().unwrap_or(id),
            &within.inputs,
            &nothing,
        );
        let mut matrices = within.matrices.clone();
        if let Some(matrix) = job.get("strategy").and_then(|how| how.get("matrix")) {
            let is_an_expression = given_name.is_some_and(|name| name.contains(OPENS));
            name = matrix::name_of_each(&name, is_an_expression, matrix);
            matrices.push(matrix.clone());
        }
        let mut names = within.names.clone();
        names.push(name);
        let mut conditions = within.conditions.clone();
        conditions.extend(condition.filter(|words| !is_settled_as(words, within.on, true)));
        let runners = Runners::of(job.get("runs-on"), &within.inputs, &matrices);
        let mut listed = Job {
            id: id.to_owned(),
            name: names.join(" / "),
            workflow: within.workflow.clone(),
            file: file.to_owned(),
            called_from: within.callers.iter().map(|&file| file.to_owned()).collect(),
            on: within.on.to_vec(),
            needs: texts(job.get("needs")),
            conditions: conditions.clone(),
            runs_on: runners.each.clone(),
            matrices: matrices.clone(),
            steps: Vec::new(),
            not_followed: None,
        };
        if let Some(uses) = job.get("uses").and_then(text) {
            listed.runs_on.clear();
            let mut callers = within.callers.clone();
            callers.push(file);
            match self.workflow_called(&uses, &callers) {
                Ok((called_file, called)) => {
                    let given = named(job.get("with"), &within.inputs, &nothing);
                    let within = Within {
                        workflow: within.workflow.clone(),
                        on: within.on,
                        callers,
                        names,
                        conditions,
                        matrices,
                        inputs: inputs_of(called, given),
                    };
                    self.jobs(called_file, called, &within);
                }
                Err(because) => {
                    listed.not_followed = Some(NotFollowed { uses, because });
                    self.found.jobs.push(listed);
                }
            }
            return;
        }
        let defaults = [job.get("defaults"), workflow.get("defaults")];
        let mut env = named(workflow.get("env"), &within.inputs, &nothing);
        let of_the_job = named(job.get("env"), &within.inputs, &env);
        env.extend(of_the_job);
        let services = job.get("services").and_then(Value::as_object);
        let around = Around {
            scripts: self.scripts,
            files: self.files,
            here: self.here,
            events: within.on.iter().map(|on| on.event.as_str()).collect(),
            inputs: &within.inputs,
            env,
            matrices: &matrices,
            runners,
            directory: setting(&defaults, "working-directory"),
            shell: setting(&defaults, "shell"),
            services: services.into_iter().flat_map(Map::keys).cloned().collect(),
            container: job
                .get("container")
                .and_then(|container| text(container.get("image").unwrap_or(container)))
                .map(|image| filled(&image, &within.inputs, &nothing)),
        };
        let Some(Value::Array(steps)) = job.get("steps") else {
            self.not_read(file, format!("the steps of its job {id} are not a list"));
            return;
        };
        let mut carried = Carried::default();
        for (at, step) in steps.iter().enumerate() {
            let read = around.step(step, &carried);
            if !matches!(read, Ok(None)) {
                around.carry_on(step, &mut carried);
            }
            match read {
                Ok(step) => listed.steps.extend(step),
                Err(error) => {
                    self.not_read(file, format!("step {} of its job {id}: {error}", at + 1));
                }
            }
        }
        self.found.jobs.push(listed);
    }

    fn workflow_called(
        &self,
        uses: &str,
        callers: &[&str],
    ) -> Result<(&'a str, &'a Map<String, Value>), NotFollowedBecause> {
        let file = uses
            .strip_prefix("./")
            .ok_or(NotFollowedBecause::Elsewhere)?;
        if callers.contains(&file) {
            return Err(NotFollowedBecause::CallsItself);
        }
        if callers.len() >= DEEPEST {
            return Err(NotFollowedBecause::TooDeep);
        }
        if let Some((file, called)) = self.workflows.get_key_value(file) {
            return Ok((file, called));
        }
        let is_named = self.found.not_read.iter().any(|not| not.file == file);
        Err(if is_named {
            NotFollowedBecause::NotRead
        } else {
            NotFollowedBecause::Missing
        })
    }
}
