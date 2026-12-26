use std::collections::BTreeSet;
use std::path::PathBuf;

use jiff::SignedDuration;
use lane::{
    DEFAULT_CHECK_WAIT, JOB_TOOL, MAX_CHECK_WAIT, OwnerScope, START_JOB_TOOL, SessionScope,
    Submitter, Unanswered,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::harness_tool::{HarnessTool, Place};
use super::{FailedRun, JobTarget, Served, Server, TargetOf, target_args};
use crate::tool_answer::Answer;

pub(super) const START_JOB: HarnessTool = HarnessTool {
    name: START_JOB_TOOL,
    says: "Start one of the jobs this session may start, in the work tree, as a job of its own under its time limit, and answer with its id once it has started, or what it still waits for.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.takes_units || owners.has_jobs,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => {
            offers_jobs(scope).then(|| lanes_start_job_tool(scope, server.job_targets))
        }
        Served::Owner(owner) if owner.taking.is_some() => {
            Some(taking_start_job_tool(&owner.scope, server.job_targets))
        }
        Served::Owner(owner) => (!owner.scope.names_to_start().is_empty())
            .then(|| owners_start_job_tool(&owner.scope, server.job_targets)),
    },
    call: |server, arguments| server.start_job(arguments),
};

pub(super) const JOB: HarnessTool = HarnessTool {
    name: JOB_TOOL,
    says: "See how a job this session started is going.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.takes_units || owners.has_jobs,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => offers_jobs(scope).then(lanes_job_tool),
        Served::Owner(owner) => (owner.taking.is_some()
            || !owner.scope.names_to_start().is_empty())
        .then(owners_job_tool),
    },
    call: |server, arguments| server.job(arguments),
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartJobArgs {
    name: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    directory: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobArgs {
    id: i64,
    #[serde(default)]
    wait_seconds: Option<u64>,
}

impl Server<'_> {
    fn start_job(&mut self, arguments: Value) -> Answer {
        let held = self.held_scope();
        let mut names = match &self.session {
            Served::Lane(scope) => scope.job_names().join(", "),
            Served::Owner(owner) => owner.scope.names_to_start().join(", "),
        };
        if let Some(held) = &held {
            names = [held.job_names().join(", "), names]
                .into_iter()
                .filter(|listed| !listed.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
        }
        let shape = format!("start_job takes name, one of: {names}");
        let args: StartJobArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let holding = held.clone();
        let held = held.filter(|held| held.job_names().contains(&args.name.as_str()));
        if held.is_none()
            && let Served::Owner(owner) = &self.session
            && owner.scope.has_the_fix(&args.name)
        {
            return self.start_fix(&args, holding.as_ref());
        }
        if args.directory.is_some() {
            return Answer::refused(format!(
                "start_job's directory is for the fix of a check, and {} is none: leave directory out",
                args.name
            ));
        }
        let dir = match (&held, &self.session) {
            (Some(scope), _) => &scope.workspace,
            (None, Served::Lane(scope)) => &scope.workspace,
            (None, Served::Owner(owner)) => &owner.scope.checkout,
        };
        let asked = TargetOf {
            tool: START_JOB_TOOL,
            what: "job",
            name: &args.name,
            target: args.target.as_deref(),
        };
        let more = match target_args(self.job_targets, &asked, dir) {
            Ok(more) => more,
            Err(why) => return Answer::refused(why),
        };
        self.lending_what_it_follows(|server, followed| {
            let started = (args.name.as_str(), more.as_slice());
            server.begin_job(started, held, holding.as_ref(), &mut followed.unanswered)
        })
        .map_or_else(|error| Answer::refused(error.to_string()), Answer::ok)
    }

    fn begin_job(
        &mut self,
        (name, more): (&str, &[String]),
        held: Option<SessionScope>,
        holding: Option<&SessionScope>,
        unanswered: &mut Unanswered,
    ) -> Result<String, lane::Error> {
        let wait = DEFAULT_CHECK_WAIT;
        if let Some(held) = held {
            let started = held.start_job_with(&mut self.runner(), name, more, wait, unanswered)?;
            return Ok(started.in_taken_unit_words(&self.background_wait(&started, holding)));
        }
        match &self.session {
            Served::Lane(scope) => {
                let scope = scope.clone();
                let started =
                    scope.start_job_with(&mut self.runner(), name, more, wait, unanswered)?;
                Ok(started.in_words())
            }
            Served::Owner(owner) => {
                let scope = owner.scope.clone();
                let started =
                    scope.start_job_with(&mut self.runner(), name, more, wait, unanswered)?;
                if let lane::JobStart::Started { name, job, .. } = &started {
                    self.remember_started(name, *job);
                }
                Ok(started.in_owner_words(&self.background_wait(&started, holding)))
            }
        }
    }

    fn start_fix(&mut self, args: &StartJobArgs, holding: Option<&SessionScope>) -> Answer {
        let name = &args.name;
        if let Some(holding) = holding {
            return Answer::refused(format!(
                "the fix {name} works on this session's own checkout, and the session is working unit {} in a work tree of its own: start it once that unit is submitted",
                holding.unit.id
            ));
        }
        if args.target.is_some() {
            return Answer::refused(format!(
                "the fix {name} takes no target: which files it is given is read from the change, so leave target out"
            ));
        }
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(format!("the fix {name} is for a session with no unit"));
        };
        let (mut scope, repo) = (owner.scope.clone(), owner.repo.clone());
        if let Some(directory) = &args.directory {
            scope = match scope.in_the_tree(&self.state_dir, Some(directory)) {
                Ok((scope, _)) => scope,
                Err(error) => return Answer::refused(error.to_string()),
            };
        }
        let started = self.lending_what_it_follows(|server, followed| {
            let (runner, unanswered) = (&mut server.runner(), &mut followed.unanswered);
            scope.start_fix(runner, &repo, name, DEFAULT_CHECK_WAIT, unanswered)
        });
        let started = match started {
            Ok(started) => started,
            Err(error) => return Answer::refused(error.to_string()),
        };
        let mut said = started.in_owner_words(&self.background_wait(&started, None));
        if let Some(job) = started.job() {
            self.remember_started(name, job);
            said.push_str(&format!(
                " It works in {}. Once it has ended, `job` with id {job} lists the files that changed.",
                scope.checkout.display()
            ));
        }
        Answer::ok(said)
    }

    pub(crate) fn command_for_the_background(&self) -> [String; 4] {
        crate::job::quiet_command(self.factory, &self.state_dir)
    }

    fn background_wait(
        &mut self,
        started: &lane::JobStart,
        holding: Option<&SessionScope>,
    ) -> String {
        let own = match &self.session {
            Served::Owner(owner) => Some(owner.scope.clone()),
            Served::Lane(_) => None,
        };
        let wf = self.command_for_the_background();
        let runner = &mut self.runner();
        let mut running: BTreeSet<jobs::JobId> = started.job().into_iter().collect();
        for found in [
            own.map(|scope| scope.running(runner)),
            holding.map(|scope| scope.running(runner)),
        ]
        .into_iter()
        .flatten()
        {
            match found {
                Ok(found) => running.extend(found),
                Err(error) => tracing::warn!(
                    name: "mcp.running_jobs_not_listed",
                    why = %error,
                    "mcp.running_jobs_not_listed"
                ),
            }
        }
        lane::background_wait(&wf, &running)
    }

    fn session_heard(&self, id: jobs::JobId, now: &lane::JobNow) {
        if let lane::JobNow::Ended { .. } = now {
            self.session_heard_the_end_of(id);
        }
    }

    fn job(&mut self, arguments: Value) -> Answer {
        let shape = format!(
            "job takes id, the id start_job answered, and wait_seconds, from 0 to {}",
            MAX_CHECK_WAIT.as_secs()
        );
        let args: JobArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let wait = match crate::owner_take::waited(args.wait_seconds, &shape) {
            Ok(wait) => wait,
            Err(text) => return Answer::refused(text),
        };
        let id = jobs::JobId(args.id);
        let held = self.held_scope();
        self.lending_what_it_follows(|server, followed| {
            server.job_stands(held, id, wait, &mut followed.unanswered)
        })
        .unwrap_or_else(|error| Answer::refused(error.to_string()))
    }

    fn job_stands(
        &mut self,
        held: Option<SessionScope>,
        id: jobs::JobId,
        wait: SignedDuration,
        unanswered: &mut Unanswered,
    ) -> Result<Answer, lane::Error> {
        if let Some(held) = held {
            match held.job(&mut self.runner(), id, wait, unanswered) {
                Err(lane::Error::NotStartedBySession { .. }) => {}
                answered => {
                    let now = answered?;
                    self.session_heard(id, &now);
                    let failed = FailedRun::of_job(&now);
                    return Ok(
                        Answer::ok(now.in_taken_unit_words()).with_failed(held.workspace, failed)
                    );
                }
            }
        }
        match &self.session {
            Served::Lane(scope) => {
                let scope = scope.clone();
                let now = scope.job(&mut self.runner(), id, wait, unanswered)?;
                let failed = FailedRun::of_job(&now);
                Ok(Answer::ok(now.in_words()).with_failed(scope.workspace, failed))
            }
            Served::Owner(owner) => {
                let scope = owner.scope.clone();
                let now = scope.job(&mut self.runner(), id, wait, unanswered)?;
                self.session_heard(id, &now);
                let failed = FailedRun::of_job(&now);
                let at = self.clock.now();
                let changed = scope.changed_by_fix(&mut self.store, self.os, id, at)?;
                let said = match changed {
                    Some(changed) => {
                        format!(
                            "{}\n\n{}",
                            now.in_owner_words().trim_end(),
                            changed.in_words()
                        )
                    }
                    None => now.in_owner_words(),
                };
                Ok(Answer::ok(said).with_failed(scope.checkout, failed))
            }
        }
    }
}

pub(super) fn offers_jobs(scope: &SessionScope) -> bool {
    scope.submitter == Submitter::Session && !scope.ask.may_start.is_empty()
}

pub(super) fn listed_runs(runs: &[lane::Run]) -> String {
    runs.iter()
        .map(|run| {
            format!(
                "{}: `{}`, limit {:#}",
                run.name,
                lane::shell_join(&run.command),
                run.time_limit
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn start_job_tool(description: String, names: Vec<&str>, targets: &[JobTarget]) -> Value {
    let offered: Vec<JobTarget> = targets
        .iter()
        .filter(|target| names.contains(&target.job.as_str()))
        .cloned()
        .collect();
    named_job_tool(
        description,
        json!({ "type": "string", "enum": names, "description": "Which job to start" }),
        &offered,
    )
}

fn named_job_tool(description: String, name: Value, targets: &[JobTarget]) -> Value {
    let mut tool = json!({
        "name": START_JOB_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": { "name": name },
            "required": ["name"],
            "additionalProperties": false
        }
    });
    if !targets.is_empty() {
        let described: Vec<String> = targets
            .iter()
            .map(|target| format!("{} needs one: {}.", target.job, target.description))
            .collect();
        tool["inputSchema"]["properties"]["target"] = json!({
            "type": "string",
            "description": format!("What the job runs on. {} Any other job takes none.", described.join(" "))
        });
    }
    tool
}

fn job_tool(description: &str) -> Value {
    json!({
        "name": JOB_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {
                    "type": "integer",
                    "description": "The job's id, as start_job answered"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the job to end before answering; 0 answers at once"
                }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

fn taking_start_job_tool(scope: &OwnerScope, targets: &[JobTarget]) -> Value {
    let own_jobs = match scope.may_start.as_slice() {
        [] => String::new(),
        runs => format!(" This session's own jobs: {}.", listed_runs(runs)),
    };
    let own_jobs = format!("{own_jobs}{}", fixes_words(scope));
    let tool = named_job_tool(
        format!(
            "Start a job by name, as a job of its own under its time limit. Names listed in the taken unit's prompt run in its work tree, even if also listed here. Other names run in the owner's checkout. Answers with its id once it has started, or what it still waits for. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. A unit's job is stopped when submit is called, unless submit says waits on it, and this session's own when the session ends.{own_jobs}"
        ),
        json!({ "type": "string", "description": "Which job to start" }),
        targets,
    );
    with_a_directory_for_fixes(tool, scope)
}

fn owners_start_job_tool(scope: &OwnerScope, targets: &[JobTarget]) -> Value {
    let jobs = match scope.may_start.as_slice() {
        [] => String::new(),
        runs => format!(" Jobs: {}.", listed_runs(runs)),
    };
    let tool = start_job_tool(
        format!(
            "Start one of the jobs this session may start, in this checkout, as a job of its own under its time limit, so it waits for memory and slots. Answers with its id once it has started, or what it still waits for. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. The job is stopped when this session ends.{jobs}{}",
            fixes_words(scope)
        ),
        scope.names_to_start(),
        targets,
    );
    with_a_directory_for_fixes(tool, scope)
}

fn fixes_words(scope: &OwnerScope) -> String {
    let fixes: Vec<String> = scope
        .fixes()
        .map(|fix| {
            format!(
                "{}: {}, limit {:#}",
                fix.run.name,
                fix.runs_in_words(),
                fix.run.time_limit
            )
        })
        .collect();
    match fixes.as_slice() {
        [] => String::new(),
        fixes => format!(
            " Fixes, each of a check that names it when it fails, for a session with no unit: {}. `job` lists the files that changed.",
            fixes.join("; ")
        ),
    }
}

fn with_a_directory_for_fixes(mut tool: Value, scope: &OwnerScope) -> Value {
    if scope.fixes().next().is_some() {
        tool["inputSchema"]["properties"]["directory"] = json!({
            "type": "string",
            "description": "For a fix only: the directory given to run_check when the check failed, if one was. Without it the fix works on this session's checkout"
        });
    }
    tool
}

fn lanes_start_job_tool(scope: &SessionScope, targets: &[JobTarget]) -> Value {
    start_job_tool(
        format!(
            "Start one of the jobs this session may start, in the work tree, as a job of its own under its time limit, and answer with its id once it has started, or what it still waits for. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. The job is stopped when this session ends, unless the session submits waits on it: then it keeps running, the session ends, and the next session continues it with how the job ended. Jobs: {}.",
            listed_runs(&scope.ask.may_start)
        ),
        scope.job_names(),
        targets,
    )
}

fn lanes_job_tool() -> Value {
    job_tool(
        "See how a job this session started is going. Waits for it up to wait_seconds, then answers: how it ended, with where its whole output is, the failures that output shows and its last lines, or that it is still running. Never poll a job with sleep in Bash: when there is nothing left to do until it ends, submit waits with its id.",
    )
}

fn owners_job_tool() -> Value {
    job_tool(
        "See how a job this session started is going. Waits for it up to wait_seconds, then answers: how it ended, with where its whole output is, the failures that output shows and its last lines, or that it is still running. Never poll a job with sleep in Bash.",
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::SignedDuration;
    use lane::{Run, Submitter};
    use serde_json::json;

    use super::super::Served;
    use super::super::for_tests::{every_job_runs, job, lane_session, owner_session, serving};

    fn waits_on(answer: &str) -> (Vec<i64>, Option<SignedDuration>) {
        use clap::Parser;

        let command = answer
            .split('`')
            .find(|quoted| quoted.contains(" job wait "))
            .unwrap_or_else(|| panic!("no command to run in the background: {answer}"));
        let words: Vec<&str> = command.split(' ').collect();
        assert!(Path::new(words[0]).is_absolute(), "{command}");
        let crate::cli::Command::Job(crate::cli::JobCommand::Wait { ids, timeout, .. }) =
            crate::cli::Cli::try_parse_from(words).unwrap().command
        else {
            panic!("{command}");
        };
        (ids, timeout)
    }

    #[test]
    fn each_start_in_an_owners_session_gives_one_command_that_waits_for_all_its_running_jobs() {
        for takes in [false, true] {
            let state = tempfile::tempdir().unwrap();
            let os = every_job_runs();
            let mut session = owner_session(takes);
            if let Served::Owner(owner) = &mut session {
                owner.scope.may_start = ["build", "lint", "docs"]
                    .map(|name| Run {
                        name: String::from(name),
                        command: vec![String::from(name)],
                        ..job()
                    })
                    .to_vec();
            }
            let mut server = serving(session, state.path(), &os);
            let mut start = |name: &str| {
                let answer = server.start_job(json!({"name": name})).within_limit();
                assert!(!answer.refused, "{}", answer.text);
                waits_on(&answer.text)
            };
            let before_an_app_stops_it = Some(SignedDuration::from_mins(25));
            assert_eq!(start("build"), (vec![1], before_an_app_stops_it));
            assert_eq!(start("lint"), (vec![1, 2], before_an_app_stops_it));
            assert_eq!(start("build"), (vec![1, 2], before_an_app_stops_it));
            let build = &os.starts()[0].name;
            os.set(build, os::Observed::Absent);
            assert_eq!(start("docs"), (vec![2, 3], before_an_app_stops_it));
        }
    }

    #[test]
    fn a_start_in_a_lanes_session_is_told_of_waits_and_of_no_command_for_the_background() {
        let state = tempfile::tempdir().unwrap();
        let os = every_job_runs();
        let session = lane_session(Submitter::Session, vec![job()]);
        let mut server = serving(session, state.path(), &os);
        let conn = server.store.sql().unwrap();
        conn.execute(
            "INSERT INTO unit (title, state, attempt, holder, lease_until, created_at) VALUES ('a unit', 'claimed', 1, 'lane-1', 9000000000000, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '{}', 0)",
            [],
        )
        .unwrap();
        let answer = server.start_job(json!({"name": "build"})).within_limit();
        assert_eq!(
            answer.text,
            "started the job build as job 1. It runs on its own, under its time limit. Its command has no earlier good run. Call `job` with id 1 to see how it is going, or, when there is nothing else to do until it ends, submit waits with job 1: the session ends and the next one continues it with how the job ended."
        );
    }
}
