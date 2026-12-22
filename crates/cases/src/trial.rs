use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context, bail, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tracker::{AskedBy, Cause, On, QuestionRef, Standing, UnitId, Waiting};
use wf::{UnitState, json};

use crate::asked::{Asked, NO_LONGER_WAITING, Question, Recorded, RecordedAnswer, Reply};
use crate::git;
use crate::materialize::REPO_DIR;

const ORIGIN_DIR: &str = "origin.git";
const STATE_DIR: &str = "state";
const PROGRAMS_DIR: &str = "bin";
const ASSIGNMENT: &str = "assignment.json";

const TRIAL_FACTORY: (&str, &str) = ("WFACTORY_TRIAL", "on");
const KIND: &str = "trial";
const HANDED_IN: &str = "finished: handed in ";
const LANE: &str = "trial";

const ONLY_LOCAL_PATHS: &str = "file";
const REFUSING_GH: &str = "#!/bin/sh
echo 'gh is refused in a trial: work from the assignment you were given' >&2
exit 1
";

#[derive(Debug)]
pub struct Trial<'a> {
    pub factory: &'a Path,
    pub repository: &'a Path,
    pub base: &'a str,
    pub assignment: &'a Path,
    pub arm: Option<&'a str>,
    pub world: &'a Path,
    pub recorded_answer: Option<&'a RecordedAnswer>,
    pub caller_env: BTreeMap<OsString, OsString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialEnded {
    pub state: UnitState,
    pub note: String,
    pub handed_in: Option<String>,
    pub asked: Vec<Asked>,
    pub repo: PathBuf,
    pub state_dir: PathBuf,
}

#[derive(Deserialize)]
struct Titled {
    title: String,
}

#[derive(Deserialize)]
struct Added {
    id: i64,
}

#[derive(Deserialize)]
struct Shown {
    unit: ShownUnit,
    waiting: Option<Waiting>,
    transitions: Vec<ShownTransition>,
}

#[derive(Deserialize)]
struct ShownUnit {
    state: String,
    attempt: u32,
}

#[derive(Deserialize)]
struct ShownTransition {
    cause: Cause,
    note: String,
}

#[derive(Deserialize)]
struct ShownQuestion {
    question: Question,
}

struct World {
    base: String,
    repo: PathBuf,
    state_dir: PathBuf,
    assignment: PathBuf,
    title: String,
    env: BTreeMap<OsString, OsString>,
}

impl World {
    fn changed_on_the_branch_of(&self, unit: UnitId) -> anyhow::Result<Vec<String>> {
        let state = Connection::open_with_flags(
            self.state_dir.join(wf::DATABASE_FILE),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let branch = tracker::branch_of(&state, unit)?;
        git::changed_on_branch(&self.repo, &self.base, &branch)
    }
}

impl Trial<'_> {
    pub fn run(&self) -> anyhow::Result<TrialEnded> {
        let base = git::commit_named(self.repository, self.base)?;
        let span = tracing::info_span!("trial", base, world = %self.world.display());
        let _entered = span.enter();
        let world = self
            .make_world(&base)
            .with_context(|| format!("cannot make a trial's world in {}", self.world.display()))?;
        tracing::info!(name: "trial.world_made", base, "trial.world_made");
        let ended = self.work(&world)?;
        tracing::info!(
            name: "trial.ended",
            state = %ended.state,
            handed_in = ended.handed_in,
            note = ended.note,
            "trial.ended"
        );
        Ok(ended)
    }

    fn make_world(&self, base: &str) -> anyhow::Result<World> {
        let given = std::fs::read(self.assignment)
            .with_context(|| format!("cannot read {}", self.assignment.display()))?;
        let Titled { title } = serde_json::from_slice(&given).with_context(|| {
            format!(
                "{} is not an assignment as the factory gathers one",
                self.assignment.display()
            )
        })?;
        std::fs::create_dir_all(self.world)?;
        ensure!(
            std::fs::read_dir(self.world)?.next().is_none(),
            "it holds files already: give each trial an empty directory"
        );
        let at = self.world.canonicalize()?;
        let repo = at.join(REPO_DIR);
        git::make_repository_of_its_own(self.repository, &repo, base)?;
        git::publish_to_an_origin_of_its_own(&repo, &at.join(ORIGIN_DIR))?;
        let state_dir = at.join(STATE_DIR);
        std::fs::create_dir(&state_dir)?;
        let assignment = at.join(ASSIGNMENT);
        std::fs::write(&assignment, given)?;
        let programs = at.join(PROGRAMS_DIR);
        os::write_program(programs.join("gh"), REFUSING_GH)?;
        Ok(World {
            base: base.to_owned(),
            env: env_within(&self.caller_env, &programs, &state_dir)?,
            repo,
            state_dir,
            assignment,
            title,
        })
    }

    fn work(&self, world: &World) -> anyhow::Result<TrialEnded> {
        let payload = json!({"assignment": world.assignment, "arm": self.arm}).to_string();
        let Added { id } = self.answer(
            world,
            &[
                "tracker",
                "add",
                "--kind",
                KIND,
                "--payload",
                &payload,
                "--",
                &world.title,
            ],
        )?;
        let unit = UnitId(id);
        let id = id.to_string();
        let mut recorded = Recorded::of(self.recorded_answer);
        let mut asked = Vec::new();
        loop {
            self.said(world, &["lane", "--name", LANE, "--once"])?;
            let shown: Shown = self.answer(world, &["tracker", "show", &id])?;
            let state: UnitState = shown
                .unit
                .state
                .parse()
                .with_context(|| format!("no unit state is called {:?}", shown.unit.state))?;
            if a_lane_moves_it_on(state, shown.unit.attempt, shown.waiting.as_ref()) {
                tracing::info!(name: "trial.lane_again", state = %state, "trial.lane_again");
                continue;
            }
            let last = shown.transitions.last();
            let asker = AskedBy {
                unit,
                attempt: shown.unit.attempt,
            };
            let just_asked = match (state, &shown.waiting) {
                (UnitState::Waiting, Some(waiting)) => {
                    let questions = self.waited_on(world, waiting)?;
                    let reply = recorded.reply_to(&questions);
                    let tree = lane::work_tree(&world.state_dir, unit, asker.attempt);
                    let changed_paths = git::changed_paths(&tree, &world.base);
                    Some((questions, reply, changed_paths))
                }
                (UnitState::Stuck, _)
                    if last.is_some_and(|last| last.cause == Cause::NeedsOwner) =>
                {
                    let questions = self.left_open_by(world, asker)?;
                    let reply = Reply::Unanswered(NO_LONGER_WAITING.to_owned());
                    let changed_paths = world.changed_on_the_branch_of(unit);
                    Some((questions, reply, changed_paths))
                }
                _ => None,
            };
            if let Some((questions, reply, changed_paths)) =
                just_asked.filter(|(questions, ..)| !questions.is_empty())
            {
                let changed_paths = changed_paths
                    .context("cannot tell what the worker had changed when it asked")?;
                asked.extend(self.hear(world, questions, &changed_paths, &reply)?);
                if matches!(reply, Reply::Answer(_)) {
                    recorded = Recorded::Given;
                    continue;
                }
            }
            let note = last.map(|last| last.note.clone()).unwrap_or_default();
            return Ok(TrialEnded {
                handed_in: handed_in(state, &note, &world.repo)?,
                asked,
                state,
                note,
                repo: world.repo.clone(),
                state_dir: world.state_dir.clone(),
            });
        }
    }

    fn waited_on(&self, world: &World, waiting: &Waiting) -> anyhow::Result<Vec<Question>> {
        questions_the_owner_left_open(waiting)
            .into_iter()
            .map(|on| {
                let shown: ShownQuestion =
                    self.answer(world, &["tracker", "question", "show", &on.to_string()])?;
                Ok(shown.question)
            })
            .collect()
    }

    fn left_open_by(&self, world: &World, asker: AskedBy) -> anyhow::Result<Vec<Question>> {
        let mut questions: Vec<Question> = self.answer(world, &["tracker", "question", "list"])?;
        questions.retain(|question| question.left_open_by(asker));
        Ok(questions)
    }

    fn hear(
        &self,
        world: &World,
        questions: Vec<Question>,
        changed_paths: &[String],
        reply: &Reply,
    ) -> anyhow::Result<Vec<Asked>> {
        if let (Reply::Answer(given), [question]) = (reply, &questions[..]) {
            let reference = On::Question(QuestionRef::Id(question.id)).to_string();
            let note = format!("--note={}", given.note);
            let mut args = vec!["tracker", "answer", &reference];
            args.extend(given.option.as_deref());
            args.push(&note);
            self.said(world, &args)?;
        }
        for question in &questions {
            tracing::info!(
                name: "trial.asked",
                question = question.title,
                changed_paths = changed_paths.len(),
                answered = matches!(reply, Reply::Answer(_)),
                "trial.asked"
            );
        }
        Ok(questions
            .into_iter()
            .map(|question| question.replied(changed_paths, reply))
            .collect())
    }

    fn answer<T: DeserializeOwned>(&self, world: &World, args: &[&str]) -> anyhow::Result<T> {
        let args = [&["--json"], args].concat();
        let said = self.said(world, &args)?;
        serde_json::from_slice(&said.stdout).with_context(|| {
            format!(
                "the trial factory's answer to {} is not the JSON a trial reads: {}",
                args.join(" "),
                String::from_utf8_lossy(&said.stdout)
            )
        })
    }

    fn said(&self, world: &World, args: &[&str]) -> anyhow::Result<Output> {
        let shown = format!("{} {}", self.factory.display(), args.join(" "));
        let output = Command::new(self.factory)
            .args(args)
            .current_dir(&world.repo)
            .env_clear()
            .envs(&world.env)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("cannot run {shown}"))?;
        if !output.status.success() {
            bail!(
                "{shown} failed with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(output)
    }
}

fn a_lane_moves_it_on(state: UnitState, attempt: u32, waiting: Option<&Waiting>) -> bool {
    match state {
        UnitState::Queued => attempt == 0,
        UnitState::Claimed => true,
        UnitState::Waiting => {
            waiting.is_some_and(|waiting| waiting.only_the_owner_moves().is_none())
        }
        UnitState::ReadyToLand
        | UnitState::Landing
        | UnitState::Recalling
        | UnitState::Done
        | UnitState::Stuck
        | UnitState::Parked
        | UnitState::Dropped => false,
    }
}

fn questions_the_owner_left_open(waiting: &Waiting) -> Vec<&On> {
    let left: Vec<&Standing> = waiting.only_the_owner_moves().unwrap_or_default();
    left.into_iter()
        .map(|standing| &standing.on)
        .filter(|on| matches!(on, On::Question(_)))
        .collect()
}

fn handed_in(state: UnitState, note: &str, repo: &Path) -> anyhow::Result<Option<String>> {
    if state != UnitState::Done {
        return Ok(None);
    }
    let commit = note
        .strip_prefix(HANDED_IN)
        .with_context(|| format!("the trial ended done, but its note names no commit: {note:?}"))?;
    git::refuse_missing(repo, "handed-in commit", commit)?;
    Ok(Some(commit.to_owned()))
}

fn points_at_the_caller(name: &OsStr) -> bool {
    let name = name.as_encoded_bytes();
    let names_the_shared_usage = name == lane::USAGE_FILE_ENV.as_bytes();
    (name.starts_with(b"WF_") && !names_the_shared_usage) || name.starts_with(b"GIT_")
}

fn env_within(
    caller: &BTreeMap<OsString, OsString>,
    programs: &Path,
    state_dir: &Path,
) -> anyhow::Result<BTreeMap<OsString, OsString>> {
    let mut env: BTreeMap<OsString, OsString> = caller
        .iter()
        .filter(|(name, _)| !points_at_the_caller(name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let callers = env.get(OsStr::new("PATH")).into_iter();
    let path = std::env::join_paths(
        std::iter::once(programs.to_path_buf()).chain(callers.flat_map(std::env::split_paths)),
    )
    .with_context(|| format!("cannot put {} on PATH", programs.display()))?;
    env.insert("PATH".into(), path);
    env.insert(lane::WF_STATE_DIR.into(), state_dir.into());
    env.insert(lane::GIT_PROTOCOLS_ENV.into(), ONLY_LOCAL_PATHS.into());
    env.insert(TRIAL_FACTORY.0.into(), TRIAL_FACTORY.1.into());
    Ok(env)
}
