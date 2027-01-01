use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use lane::{
    DEFAULT_CHECK_WAIT, JOB_TOOL, MAX_CHECK_WAIT, OwnerScope, START_JOB_TOOL, SessionScope,
    Submitter, Unanswered,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::{FailedRun, Served, Server, StartedHere, TakesATarget, TargetOf, target_args};
use crate::job_variables::{JobVariables, Variables, of_the_jobs};
use crate::room_waits::{Asked, RoomWaits, RunnerParts, StartsIn, ToStart};
use crate::takeover::WaitedBefore;
use crate::tool_answer::Answer;

const ANSWERS_THAT_IT_WAITS_AFTER: SignedDuration = SignedDuration::from_secs(3);

pub(super) const START_JOB: HarnessTool = HarnessTool {
    name: START_JOB_TOOL,
    says: "Start one of the jobs this session may start, in the work tree, as a job of its own under its time limit, and answer with its id once it has started, or what it still waits for.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.takes_units || owners.has_jobs,
    waits: true,
    beside: Beside::CallsThatWait,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| {
        let tool = match &server.session {
            Served::Lane(scope) => {
                offers_jobs(scope).then(|| lanes_start_job_tool(scope, server.job_targets))
            }
            Served::Owner(owner) if owner.taking.is_some() => {
                Some(taking_start_job_tool(&owner.scope, server.job_targets))
            }
            Served::Owner(owner) => (!owner.scope.names_to_start().is_empty())
                .then(|| owners_start_job_tool(&owner.scope, server.job_targets)),
        }?;
        let jobs = match &server.session {
            Served::Lane(scope) => scope.job_names(),
            Served::Owner(owner) => owner.scope.job_names(),
        };
        Some(with_words_on_variables(tool, server.job_variables, &jobs))
    },
    call: |server, arguments| server.start_job(arguments),
};

pub(super) const JOB: HarnessTool = HarnessTool {
    name: JOB_TOOL,
    says: "See how a job this session started is going, list the jobs it started, or stop one of them.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.takes_units || owners.has_jobs || owners.has_checks,
    waits: true,
    beside: Beside::CallsThatWait,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => {
            (offers_jobs(scope) || offers_checks(scope)).then(|| lanes_job_tool(scope))
        }
        Served::Owner(owner) => {
            let starts_jobs = server.starts_jobs();
            (starts_jobs || !owner.scope.may_run.is_empty()).then(|| owners_job_tool(starts_jobs))
        }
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
    inside: Option<i64>,
    #[serde(default)]
    directory: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobArgs {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    wait_seconds: Option<u64>,
    #[serde(default)]
    stop: bool,
}

impl Server<'_> {
    fn starts_jobs(&self) -> bool {
        match &self.session {
            Served::Lane(scope) => offers_jobs(scope),
            Served::Owner(owner) => {
                owner.taking.is_some() || !owner.scope.names_to_start().is_empty()
            }
        }
    }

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
        let (dir, may_start) = match (&held, &self.session) {
            (Some(scope), _) => (&scope.workspace, &scope.ask.may_start),
            (None, Served::Lane(scope)) => (&scope.workspace, &scope.ask.may_start),
            (None, Served::Owner(owner)) => (&owner.scope.checkout, &owner.scope.may_start),
        };
        let asked = TargetOf {
            tool: START_JOB_TOOL,
            what: "job",
            name: &args.name,
            command: command_of(may_start, &args.name),
            target: args.target.as_deref(),
        };
        let more = match target_args(self.job_targets, &asked, dir) {
            Ok(more) => more,
            Err(why) => return Answer::refused(why),
        };
        let env = match self.env_of_the_job(&args.name) {
            Ok(env) => env,
            Err(why) => return Answer::refused(why),
        };
        if let Served::Owner(owner) = &self.session
            && let Some(waits) = self.room_waits.clone()
        {
            let starts_in = match held {
                Some(held) => StartsIn::TheTakenUnit(Box::new(held)),
                None => StartsIn::TheCheckout(Box::new(owner.scope.clone())),
            };
            let Some(run) = starts_in.run(&args.name, &more) else {
                return Answer::refused(shape);
            };
            let asks = ToStart {
                starts_in,
                job: args.name,
                target: args.target,
                inside: args.inside.map(jobs::JobId),
                more,
                run,
                since: self.clock.now(),
                looked: self.unanswered.clone(),
            };
            return self.start_once_there_is_room(&waits, (asks, env), holding.as_ref());
        }
        self.lending_what_it_follows(|server, followed| {
            let started = (args.name.as_str(), more.as_slice(), &env);
            server.begin_job(
                started,
                args.inside.map(jobs::JobId),
                held,
                holding.as_ref(),
                &mut followed.unanswered,
            )
        })
        .map_or_else(|error| Answer::refused(error.to_string()), Answer::ok)
    }

    fn begin_job(
        &mut self,
        (name, more, env): (&str, &[String], &Variables),
        inside_hold: Option<jobs::JobId>,
        held: Option<SessionScope>,
        holding: Option<&SessionScope>,
        unanswered: &mut Unanswered,
    ) -> Result<String, lane::Error> {
        let wait = DEFAULT_CHECK_WAIT;
        if let Some(held) = held {
            let started = held.start_job_with(
                &mut lane::CheckRunner {
                    passed_env: env,
                    ..self.runner_inside(inside_hold)
                },
                name,
                more,
                wait,
                unanswered,
            )?;
            return Ok(started.in_taken_unit_words(&self.background_wait(&started, holding)));
        }
        match &self.session {
            Served::Lane(scope) => {
                let scope = scope.clone();
                let started = scope.start_job_with(
                    &mut lane::CheckRunner {
                        passed_env: env,
                        ..self.runner_inside(inside_hold)
                    },
                    name,
                    more,
                    wait,
                    unanswered,
                )?;
                Ok(started.in_words())
            }
            Served::Owner(owner) => {
                let scope = owner.scope.clone();
                let started = scope.start_job_with(
                    &mut lane::CheckRunner {
                        passed_env: env,
                        ..self.runner_inside(inside_hold)
                    },
                    name,
                    more,
                    wait,
                    unanswered,
                )?;
                if let lane::JobStart::Started { name, job, .. } = &started {
                    self.remember_started(name, *job);
                }
                Ok(started.in_owner_words(&self.background_wait(&started, holding)))
            }
        }
    }

    fn runner_inside(&mut self, inside_hold: Option<jobs::JobId>) -> lane::CheckRunner<'_> {
        lane::CheckRunner {
            inside_hold,
            ..self.runner()
        }
    }

    fn start_once_there_is_room(
        &mut self,
        waits: &RoomWaits,
        (asks, env): (ToStart, Variables),
        holding: Option<&SessionScope>,
    ) -> Answer {
        let named = asks.named();
        let is_answered = |asked: &Asked| asked.answer.is_some();
        let waits_already = waits.of(&named).filter(|asked| !is_answered(asked));
        let asked = match waits_already {
            Some(asked) if asked.inside == asks.inside => Some(asked),
            _ => {
                if !waits.goes_on_inside(&named, asks.inside)
                    && let Err(why) = waits.begin(asks, self.runner_parts(env))
                {
                    return Answer::refused(why);
                }
                let clock = self.clock;
                waits.wait_until(clock, &named, ANSWERS_THAT_IT_WAITS_AFTER, is_answered);
                waits.wait_until(clock, &named, DEFAULT_CHECK_WAIT, Asked::has_been_heard_of)
            }
        };
        self.remember_what_started_after_a_wait();
        let Some(asked) = asked else {
            return Answer::refused(format!("the job {} was not asked for", named.run));
        };
        match asked.stands() {
            Ok(started) => {
                let background_wait = self.background_wait(&started, holding);
                Answer::ok(match named.of_step {
                    Some(_) => started.in_taken_unit_words(&background_wait),
                    None => started.in_owner_words(&background_wait),
                })
            }
            Err(why) => Answer::refused(why),
        }
    }

    fn env_of_the_job(&self, name: &str) -> Result<Variables, String> {
        let mut env = self.passed_env.clone();
        if let Some(declared) = self.job_variables.iter().find(|of| of.job == name) {
            env.extend(declared.read(|name| std::env::var(name))?);
        }
        Ok(env)
    }

    pub(super) fn runner_parts(&self, passed_env: Variables) -> RunnerParts {
        RunnerParts {
            state_dir: self.state_dir.clone(),
            passed_env,
            memory_reserve: self.memory_reserve,
            slot_limits: self.slot_limits.clone(),
            machine_file: self.machine_file.clone(),
            stop_timeout: self.stop_timeout,
            poll: self.poll,
            room_poll: self.room_poll,
            prepare: self.prepare,
            max_attempts: self.max_attempts,
        }
    }

    pub(super) fn remember_what_started_after_a_wait(&mut self) {
        let started = self
            .room_waits
            .as_ref()
            .map(RoomWaits::started_unremembered)
            .unwrap_or_default();
        if let Served::Owner(owner) = &self.session {
            for (run, job, unit) in started {
                owner.started.remember(StartedHere { run, job, unit });
            }
        }
    }

    pub(super) fn has_a_job_that_waits_for_room(&self) -> bool {
        self.room_waits
            .as_ref()
            .is_some_and(|waits| !waits.waiting().is_empty())
    }

    pub(crate) fn goes_on_waiting_for_room(&mut self, before: &WaitedBefore) {
        if let Err(why) = self.waits_anew(before) {
            tracing::warn!(
                name: "mcp.room_wait_not_taken_over",
                why,
                "mcp.room_wait_not_taken_over"
            );
        }
    }

    fn waits_anew(&mut self, before: &WaitedBefore) -> Result<(), String> {
        let held = self.held_scope();
        let (Served::Owner(owner), Some(waits)) = (&self.session, &self.room_waits) else {
            return Err(String::from("a lane's session keeps no wait"));
        };
        let starts_in = match (before.of_step, held) {
            (None, _) => StartsIn::TheCheckout(Box::new(owner.scope.clone())),
            (Some(step), Some(held)) if held.effect == step => {
                StartsIn::TheTakenUnit(Box::new(held))
            }
            (Some(_), _) => {
                return Err(String::from(
                    "the session no longer holds the unit it was for",
                ));
            }
        };
        let (dir, may_start) = match &starts_in {
            StartsIn::TheTakenUnit(scope) => (&scope.workspace, &scope.ask.may_start),
            StartsIn::TheCheckout(scope) => (&scope.checkout, &scope.may_start),
        };
        let asked = TargetOf {
            tool: START_JOB_TOOL,
            what: "job",
            name: &before.job,
            command: command_of(may_start, &before.job),
            target: before.target.as_deref(),
        };
        let more = target_args(self.job_targets, &asked, dir)
            .map_err(|_| "this build does not take the target it was asked for on")?;
        let run = starts_in
            .run(&before.job, &more)
            .ok_or("this build offers no job of that name")?;
        let asks = ToStart {
            starts_in,
            job: before.job.clone(),
            target: before.target.clone(),
            inside: before.inside.map(jobs::JobId),
            more,
            run,
            since: before.since,
            looked: self.unanswered.clone(),
        };
        let env = self.env_of_the_job(&before.job)?;
        waits.begin(asks, self.runner_parts(env))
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
            let runner = &mut server.runner_inside(args.inside.map(jobs::JobId));
            let unanswered = &mut followed.unanswered;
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
        let takes = match &self.room_waits {
            _ if !self.starts_jobs() => "id, the id run_check answered,",
            Some(_) => {
                "either id, the id start_job or run_check answered, or name, the job's name,"
            }
            None => "id, the id start_job or run_check answered,",
        };
        let shape = format!(
            "job takes {takes} and wait_seconds, from 0 to {}. With an id it also takes stop. Without either it lists the jobs this session started",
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
        let held = self.held_scope();
        let waits = self.room_waits.clone();
        let (id, wait) = match (args.id, args.name, waits) {
            (Some(id), None, _) if args.stop => return self.stop_job(held, jobs::JobId(id), wait),
            (Some(id), None, _) => (jobs::JobId(id), wait),
            (None, None, _) if !args.stop => return self.list_jobs(held.as_ref()),
            (None, Some(name), Some(waits)) if !args.stop => {
                match self.started_by_name(&waits, &name, held.as_ref(), wait) {
                    Ok(started) => started,
                    Err(answer) => return answer,
                }
            }
            _ => return Answer::refused(shape),
        };
        self.lending_what_it_follows(|server, followed| {
            server.job_stands(held, id, wait, &mut followed.unanswered)
        })
        .unwrap_or_else(|error| Answer::refused(error.to_string()))
    }

    fn list_jobs(&mut self, held: Option<&SessionScope>) -> Answer {
        let waits = self.room_waits.as_ref();
        let waiting = waits.map(RoomWaits::still_waiting).unwrap_or_default();
        self.remember_what_started_after_a_wait();
        match self.jobs_of(held) {
            Ok(jobs) => Answer::ok(lane::own_jobs_in_words(jobs, &waiting)),
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn jobs_of(
        &mut self,
        held: Option<&SessionScope>,
    ) -> Result<Vec<lane::ListedJob>, lane::Error> {
        let (step, own) = match &self.session {
            Served::Lane(scope) => (Some(scope.as_ref().clone()), None),
            Served::Owner(owner) => (held.cloned(), Some(owner.scope.clone())),
        };
        let runner = &mut self.runner();
        let mut jobs = Vec::new();
        if let Some(step) = step {
            jobs.extend(step.listed_jobs(runner)?);
        }
        if let Some(own) = own {
            jobs.extend(own.listed_jobs(runner)?);
        }
        Ok(jobs)
    }

    fn stop_job(
        &mut self,
        held: Option<SessionScope>,
        id: jobs::JobId,
        wait: SignedDuration,
    ) -> Answer {
        let stopped = self.lending_what_it_follows(|server, followed| {
            if let Some(held) = held {
                let runner = &mut server.runner();
                match held.stop_job(runner, id, wait, &mut followed.unanswered) {
                    Err(lane::Error::NotThisSessionsToStop { .. }) => {}
                    stopped => return Ok((stopped?, None)),
                }
            }
            match &server.session {
                Served::Lane(scope) => {
                    let scope = scope.clone();
                    let runner = &mut server.runner();
                    let stopped = scope.stop_job(runner, id, wait, &mut followed.unanswered)?;
                    Ok((stopped, None))
                }
                Served::Owner(owner) => {
                    let scope = owner.scope.clone();
                    let following = (&mut followed.checks, &mut followed.unanswered);
                    let stopped = scope.stop_job(&mut server.runner(), id, wait, following)?;
                    let at = server.clock.now();
                    let changed = scope.changed_by_fix(&mut server.store, server.os, id, at)?;
                    Ok((stopped, changed))
                }
            }
        });
        let (stopped, changed) = match stopped {
            Ok(stopped) => stopped,
            Err(error) => {
                let error: lane::Error = error;
                return Answer::refused(error.to_string());
            }
        };
        if let Some(now) = stopped.now() {
            self.session_heard(id, now);
        }
        let said = stopped.in_words();
        Answer::ok(match changed {
            Some(changed) => format!("{}\n\n{}", said.trim_end(), changed.in_words()),
            None => said,
        })
    }

    fn started_by_name(
        &mut self,
        waits: &RoomWaits,
        name: &str,
        held: Option<&SessionScope>,
        wait: SignedDuration,
    ) -> Result<(jobs::JobId, SignedDuration), Answer> {
        let mut called = Vec::new();
        if let Some(held) = held {
            called = waits.called(name, Some(held.effect));
            if called.is_empty()
                && let Some(job) = self.started_in_the_held_step_as(held, name)?
            {
                return Ok((job, wait));
            }
        }
        if called.is_empty() {
            called = waits.called(name, None);
            if called.iter().all(|asked| asked.has_started().is_some())
                && let Some(job) = self.of_the_checkout_as(name)?
            {
                return Ok((job, wait));
            }
        }
        let asked = match called.as_slice() {
            [] => {
                return self
                    .started_before_as(name)
                    .map(|job| (job, wait))
                    .ok_or_else(|| {
                        Answer::refused(format!(
                            "this session asked for no job named {name:?}, and none of that name that belongs to this checkout has run here. Call job with the id start_job answered, or start the job with start_job"
                        ))
                    });
            }
            [asked] => asked,
            several => {
                let runs = several.iter().map(|asked| asked.named.run.as_str());
                return Err(asked_for_on_several_targets(name, runs));
            }
        };
        let began = self.clock.awake();
        let asked = waits
            .wait_until(self.clock, &asked.named, wait, |asked| {
                asked.answer.is_some()
            })
            .unwrap_or_else(|| asked.clone());
        self.remember_what_started_after_a_wait();
        if let Some(job) = asked.has_started() {
            let waited = self.clock.awake().saturating_sub(began);
            let left = wait.saturating_sub(waited).max(SignedDuration::ZERO);
            return Ok((job, left));
        }
        Err(Answer::ok(match asked.stands() {
            Ok(stands) => stands.in_words(),
            Err(why) => lane::JobStart::NotStarted {
                name: asked.named.run.clone(),
                why,
            }
            .in_words(),
        }))
    }

    fn of_the_checkout_as(&self, name: &str) -> Result<Option<jobs::JobId>, Answer> {
        let Served::Owner(owner) = &self.session else {
            return Ok(None);
        };
        let ran = owner
            .scope
            .latest_of_the_checkout_as(&self.store, name)
            .map_err(|error| Answer::refused(error.to_string()))?;
        the_one_run_as(name, ran)
    }

    fn started_in_the_held_step_as(
        &self,
        held: &SessionScope,
        name: &str,
    ) -> Result<Option<jobs::JobId>, Answer> {
        let started = held
            .latest_started_as(&self.store, name)
            .map_err(|error| Answer::refused(error.to_string()))?;
        the_one_run_as(name, started)
    }

    fn started_before_as(&self, name: &str) -> Option<jobs::JobId> {
        let Served::Owner(owner) = &self.session else {
            return None;
        };
        let on_a_target = format!("{name} ");
        owner
            .started
            .all()
            .iter()
            .rev()
            .find(|started| started.run == name || started.run.starts_with(&on_a_target))
            .map(|started| started.job)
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

fn the_one_run_as(
    name: &str,
    runs: BTreeMap<String, jobs::JobId>,
) -> Result<Option<jobs::JobId>, Answer> {
    if runs.len() > 1 {
        let runs = runs.keys().map(String::as_str);
        return Err(asked_for_on_several_targets(name, runs));
    }
    Ok(runs.into_values().next())
}

fn asked_for_on_several_targets<'r>(name: &str, runs: impl Iterator<Item = &'r str>) -> Answer {
    let names: Vec<String> = runs.map(|run| format!("{run:?}")).collect();
    Answer::refused(format!(
        "{name} was asked for on several targets. Call job with one of these names: {}",
        names.join(", ")
    ))
}

pub(super) fn offers_jobs(scope: &SessionScope) -> bool {
    scope.submitter == Submitter::Session && !scope.ask.may_start.is_empty()
}

fn offers_checks(scope: &SessionScope) -> bool {
    scope.submitter == Submitter::Session && !scope.ask.may_run.is_empty()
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

fn with_words_on_variables(mut tool: Value, declared: &[JobVariables], jobs: &[&str]) -> Value {
    if let Value::String(description) = &mut tool["description"] {
        description.push_str(&of_the_jobs(declared, jobs));
    }
    tool
}

fn command_of<'r>(may_start: &'r [lane::Run], job: &str) -> &'r [String] {
    let run = may_start.iter().find(|run| run.name == job);
    run.map(|run| run.command.as_slice()).unwrap_or_default()
}

fn start_job_tool(
    description: String,
    runs: &[&lane::Run],
    (targets, checkout): (&[TakesATarget], &Path),
) -> Value {
    let names: Vec<&str> = runs.iter().map(|run| run.name.as_str()).collect();
    let targets: Vec<String> = runs
        .iter()
        .filter_map(|run| TakesATarget::of(targets, &run.name, &run.command))
        .map(|takes| takes.needs_one(checkout))
        .collect();
    named_job_tool(
        description,
        json!({ "type": "string", "enum": names, "description": "Which job to start" }),
        &targets,
        runs.iter().any(|run| !run.slots.is_empty()),
    )
}

fn named_job_tool(
    description: String,
    name: Value,
    targets: &[String],
    may_take_a_slot: bool,
) -> Value {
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
        tool["inputSchema"]["properties"]["target"] = json!({
            "type": "string",
            "description": format!("What the job runs on. {} Any other job takes none.", targets.join(" "))
        });
    }
    if may_take_a_slot {
        tool["inputSchema"]["properties"]["inside"] = json!({
            "type": "integer",
            "description": "The id of a hold this session has on a slot, as job hold printed: the job takes that slot without waiting for it"
        });
    }
    tool
}

fn job_tool(description: &str, starts_jobs: bool) -> Value {
    let id = match starts_jobs {
        true => "The job's id, as start_job answered, or run_check for its run",
        false => "The id of the run, as run_check answered",
    };
    json!({
        "name": JOB_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {
                    "type": "integer",
                    "description": format!("{id}. Without it, the answer lists the jobs this session started")
                },
                "stop": {
                    "type": "boolean",
                    "default": false,
                    "description": "Stop the job of that id and all it started, then wait for its end as above"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the job to end before answering; 0 answers at once"
                }
            },
            "additionalProperties": false
        }
    })
}

fn taking_start_job_tool(scope: &OwnerScope, targets: &[TakesATarget]) -> Value {
    let own_jobs = match scope.may_start.as_slice() {
        [] => String::new(),
        runs => format!(" This session's own jobs: {}.", listed_runs(runs)),
    };
    let own_jobs = format!("{own_jobs}{}", fixes_words(scope));
    let targets: Vec<String> = targets
        .iter()
        .map(|takes| takes.needs_one(&scope.checkout))
        .collect();
    let tool = named_job_tool(
        format!(
            "Start a job by name, as a job of its own under its time limit. Names listed in the taken unit's prompt run in its work tree, even if also listed here. Other names run in the operator's checkout. Answers with its id once it has started. If there is no room, it answers after a few seconds with what the job waits for, and wf starts the job by itself once there is room: call job with its name to see how it stands. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. A unit's job is stopped when submit is called, unless submit says waits on it, and this session's own when the session ends.{}{own_jobs}",
            checkouts_words(scope)
        ),
        json!({ "type": "string", "description": "Which job to start" }),
        &targets,
        true,
    );
    with_a_directory_for_fixes(tool, scope)
}

fn owners_start_job_tool(scope: &OwnerScope, targets: &[TakesATarget]) -> Value {
    let jobs = match scope.may_start.as_slice() {
        [] => String::new(),
        runs => format!(" Jobs: {}.", listed_runs(runs)),
    };
    let fixes = scope.fixes().map(|fix| &fix.run);
    let runs: Vec<&lane::Run> = scope.may_start.iter().chain(fixes).collect();
    let tool = start_job_tool(
        format!(
            "Start one of the jobs this session may start, in this checkout, as a job of its own under its time limit, so it waits for memory and slots. Answers with its id once it has started. If there is no room, it answers after a few seconds with what the job waits for, and wf starts the job by itself once there is room: call job with its name to see how it stands. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. The job is stopped when this session ends.{}{jobs}{}",
            checkouts_words(scope),
            fixes_words(scope)
        ),
        &runs,
        (targets, &scope.checkout),
    );
    with_a_directory_for_fixes(tool, scope)
}

fn checkouts_words(scope: &OwnerScope) -> String {
    let names: Vec<&str> = scope
        .job_names()
        .into_iter()
        .filter(|name| scope.jobs_of_the_checkout.contains(*name))
        .collect();
    match names.as_slice() {
        [] => String::new(),
        names => format!(
            " These belong to the checkout and are not stopped with a session, only at their time limit: {}. Any session in this checkout finds one with `job` by its name, also once it has ended.",
            names.join(", ")
        ),
    }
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
            " Fixes, each of a check that names it when it fails, for a session with no unit: {}. `job` lists the files that changed. A fix that finds no room is not started later: make the same start_job call again.",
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

fn lanes_start_job_tool(scope: &SessionScope, targets: &[TakesATarget]) -> Value {
    start_job_tool(
        format!(
            "Start one of the jobs this session may start, in the work tree, as a job of its own under its time limit, and answer with its id once it has started, or what it still waits for. Refuses at once if the state directory has too little disk space. A job of that name still running is not started again: you get its id. The job is stopped when this session ends, unless the session submits waits on it: then it keeps running, the session ends, and the next session continues it with how the job ended. Jobs: {}.",
            listed_runs(&scope.ask.may_start)
        ),
        &scope.ask.may_start.iter().collect::<Vec<_>>(),
        (targets, &scope.workspace),
    )
}

fn lanes_job_tool(scope: &SessionScope) -> Value {
    let starts_jobs = offers_jobs(scope);
    let waits = match starts_jobs {
        true => {
            ": when there is nothing left to do until a job start_job started ends, submit waits with its id. The run of a check cannot be waited on that way: call run_check or this tool again"
        }
        false => "",
    };
    job_tool(&job_tool_words(waits), starts_jobs)
}

fn job_tool_words(waits: &str) -> String {
    format!(
        "See how a job this session started is going, list the jobs it started, or stop one of them. Waits for it up to wait_seconds, then answers: how it ended, with where its whole output is, the failures that output shows and its last lines, or that it is still running. The first failure the output of a running job shows is answered at once, and the job goes on. Without an id it lists the jobs this session started, runs of checks included, each with its id: those that run or wait first, then the last few that ended. With stop it ends the job of that id, which must be one of them. Never poll a job with sleep in Bash{waits}."
    )
}

fn owners_job_tool(starts_jobs: bool) -> Value {
    if !starts_jobs {
        return job_tool(&job_tool_words(""), false);
    }
    let mut tool = job_tool(
        "See how a job this session started is going, list the jobs it started, or stop one of them. Give its id, or its name if it had no room yet when start_job answered or if it belongs to the checkout, whichever session started it. Waits for it up to wait_seconds, then answers: how it ended, with where its whole output is, the failures that output shows and its last lines, that it is still running, or since when it waits for room and what it lacks. The first failure the output of a running job shows is answered at once, and the job goes on. Without an id or name it lists the jobs this session started, runs of checks included, each with its id: those that run or wait first, then the last few that ended. With stop it ends the job of that id, which must be one of them. Never poll a job with sleep in Bash.",
        true,
    );
    tool["inputSchema"]["properties"]["name"] = json!({
        "type": "string",
        "description": "The job's name instead of its id, as start_job answered it, with its target if it has one"
    });
    tool
}

#[cfg(test)]
mod room_tests;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::SignedDuration;
    use lane::{Run, Submitter};
    use serde_json::json;

    use super::super::for_tests::{every_job_runs, job, lane_session, owner_session, serving};
    use super::super::{Served, Server};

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
    fn start_job_offers_a_hold_only_beside_a_job_that_names_a_slot_and_refuses_an_unknown_one() {
        for slots in [vec![], vec![String::from("phone")]] {
            let state = tempfile::tempdir().unwrap();
            let os = every_job_runs();
            let mut session = owner_session(false);
            if let Served::Owner(owner) = &mut session {
                owner.scope.may_start = vec![Run {
                    name: String::from("install"),
                    slots: slots.clone(),
                    ..job()
                }];
                let tool = super::owners_start_job_tool(&owner.scope, &[]);
                let offered = tool["inputSchema"]["properties"].get("inside").is_some();
                assert_eq!(offered, !slots.is_empty());
            }
            let mut server = serving(session, state.path(), &os);
            let asked = json!({"name": "install", "inside": 9});
            let answer = server.start_job(asked).within_limit();
            assert!(answer.refused, "{}", answer.text);
            assert!(
                answer.text.contains("job 9: no such job"),
                "{}",
                answer.text
            );
        }
    }

    #[test]
    fn start_job_says_which_variables_its_jobs_need_and_nothing_of_a_job_it_does_not_offer() {
        let declared = [
            crate::JobVariables::of("build")
                .needs(["TOKEN"])
                .takes(["DISPLAY", "VENV"]),
            crate::JobVariables::of("elsewhere").needs(["OTHER"]),
        ];
        let state = tempfile::tempdir().unwrap();
        let os = every_job_runs();
        for session in [
            owner_session(false),
            owner_session(true),
            lane_session(Submitter::Session, vec![job()]),
        ] {
            let mut server = serving(session, state.path(), &os);
            let described = |server: &Server<'_>| {
                let tools = server.tool_list();
                let tool = tools.iter().find(|tool| tool["name"] == "start_job");
                tool.unwrap()["description"].as_str().unwrap().to_owned()
            };
            assert!(!described(&server).contains("Variables handed on"));
            server.job_variables = &declared;
            let said = described(&server);
            assert!(
                said.ends_with(": build needs TOKEN and takes DISPLAY, VENV if set. A start without a needed one is refused."),
                "{said}"
            );
        }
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
    fn job_without_an_id_lists_and_with_stop_ends_only_a_job_named_by_its_id() {
        let state = tempfile::tempdir().unwrap();
        let os = every_job_runs();
        os.on_stop(|_| Some(os::Observed::Absent));
        let mut server = serving(owner_session(false), state.path(), &os);
        let said = |server: &mut Server<'_>, arguments| server.job(arguments).within_limit();
        assert_eq!(
            said(&mut server, json!({})).text,
            "This session has started no job."
        );
        server.start_job(json!({"name": "build"})).within_limit();
        let listed = said(&mut server, json!({})).text;
        assert!(
            listed.contains("\n- job 1, build: running for "),
            "{listed}"
        );
        for unnamed in [
            json!({"stop": true}),
            json!({"stop": true, "name": "build"}),
            json!({"stop": true, "id": 1, "name": "build"}),
            json!({"stop": true, "id": 2}),
        ] {
            let refused = said(&mut server, unnamed);
            assert!(refused.refused, "{}", refused.text);
        }
        for ends in ["the job build (job 1) was stopped: ", "Nothing was stopped"] {
            let stopped = said(&mut server, json!({"stop": true, "id": 1}));
            assert!(
                !stopped.refused && stopped.text.starts_with(ends),
                "{}",
                stopped.text
            );
        }
    }

    #[test]
    fn a_session_with_only_checks_is_offered_job_and_told_of_waits_only_beside_start_job() {
        let only_checks = |mut session| {
            if let Served::Owner(owner) = &mut session {
                owner.scope.may_start.clear();
            }
            session
        };
        let told_of_job = |session| {
            let state = tempfile::tempdir().unwrap();
            let os = every_job_runs();
            let server = serving(session, state.path(), &os);
            let tools = server.tool_list();
            let named = |name: &str| tools.iter().find(|tool| tool["name"] == name).cloned();
            let job = named("job").map(|tool| tool.to_string());
            (named("start_job").is_some(), job)
        };
        for session in [
            only_checks(owner_session(false)),
            lane_session(Submitter::Session, Vec::new()),
        ] {
            let (starts_jobs, job) = told_of_job(session);
            let job = job.expect("job is offered where run_check is");
            assert!(
                !starts_jobs && !job.contains("submit waits") && !job.contains("start_job"),
                "{job}"
            );
        }
        let (starts_jobs, job) = told_of_job(lane_session(Submitter::Session, vec![job()]));
        let job = job.unwrap();
        assert!(
            starts_jobs
                && job.contains("a job start_job started ends, submit waits")
                && job.contains("The run of a check cannot be waited on that way"),
            "{job}"
        );
        let (_, of_a_review) = told_of_job(lane_session(Submitter::Review, Vec::new()));
        assert_eq!(of_a_review, None);
    }

    fn holds_its_unit(server: &Server<'_>) {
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
    }

    #[test]
    fn a_session_with_only_checks_lists_and_stops_a_run_and_is_told_what_job_run_started() {
        let state = tempfile::tempdir().unwrap();
        let os = every_job_runs();
        os.on_stop(|_| Some(os::Observed::Absent));
        let session = lane_session(Submitter::Session, Vec::new());
        let mut server = serving(session, state.path(), &os);
        holds_its_unit(&server);
        let called = |server: &mut Server<'_>, tool: &str, arguments| {
            let answer = server.call(&json!({"name": tool, "arguments": arguments}));
            let answer = answer.unwrap_or_else(|_| panic!("{tool} is not offered"));
            let said = answer["content"][0]["text"].as_str().unwrap().to_owned();
            (answer["isError"] == true, said)
        };
        let asked = json!({"check": "gate", "wait_seconds": 0});
        let (_, runs) = called(&mut server, "run_check", asked);
        assert!(runs.contains("is still running"), "{runs}");
        let (_, listed) = called(&mut server, "job", json!({}));
        assert!(
            listed.contains("\n- job 1, gate (a check): running for "),
            "{listed}"
        );
        let (refused, stopped) = called(&mut server, "job", json!({"id": 1, "stop": true}));
        assert!(
            !refused && stopped.starts_with("the job gate (job 1) was stopped: "),
            "{stopped}"
        );

        let command = [String::from("make")];
        let every_run = crate::job_run::tag_of_every_run(&command, state.path());
        let typed = jobs::Request {
            command: command.to_vec(),
            dir: state.path().to_path_buf(),
            env: std::collections::BTreeMap::new(),
            output_dir: state.path().to_path_buf(),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: Some(format!("{every_run}1")),
            sandbox: None,
        };
        let typed = jobs::Jobs::new(&mut server.store, &os)
            .launch(&typed, "a shell", jiff::Timestamp::UNIX_EPOCH)
            .unwrap();
        let stop = json!({"id": typed.id.0, "stop": true});
        let (refused, why) = called(&mut server, "job", stop);
        assert!(
            refused && why.contains("it was started with `job run` in a shell"),
            "{why}"
        );
    }

    #[test]
    fn a_start_in_a_lanes_session_is_told_of_waits_and_of_no_command_for_the_background() {
        let state = tempfile::tempdir().unwrap();
        let os = every_job_runs();
        let session = lane_session(Submitter::Session, vec![job()]);
        let mut server = serving(session, state.path(), &os);
        holds_its_unit(&server);
        let answer = server.start_job(json!({"name": "build"})).within_limit();
        assert_eq!(
            answer.text,
            "started the job build as job 1. It runs on its own, under its time limit. Its command has no earlier good run. Call `job` with id 1 to see how it is going, or, when there is nothing else to do until it ends, submit waits with job 1: the session ends and the next one continues it with how the job ended."
        );
    }
}
