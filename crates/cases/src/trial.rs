use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use jiff::Timestamp;
use lane::KeptTexts;
use os::Os;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracker::{Cause, On, QuestionRef, Standing, UnitId, Waiting};
use wf::{UnitState, json};

use crate::asked::{Answered, Asked, NO_LONGER_WAITING, Question, Recorded, RecordedAnswer, Reply};
use crate::git;
use crate::journal::{self, DATABASE};
use crate::leaks::{self, Bounds, Reached};
use crate::left_running::{ItsLane, NotStopped, stop_left_running};
use crate::materialize::REPO_DIR;

const ORIGIN_DIR: &str = "origin.git";
pub(crate) const STATE_DIR: &str = "state";
pub(crate) const PROGRAMS_DIR: &str = "bin";
pub(crate) const ASSIGNMENT: &str = "assignment.json";
const BEGUN_FILE: &str = "begun.json";
const ANSWERED_FILE: &str = "answered.json";
const GH: &str = "gh";
const SSH: &str = "ssh";

const TRIAL_FACTORY: (&str, &str) = ("WFACTORY_TRIAL", "on");
pub const TRIAL_ARM: &str = "WFACTORY_TRIAL_ARM";
const KIND: &str = "trial";
const HANDED_IN: &str = "finished: handed in ";
const LANE: &str = "trial";
const ONLY_ATTEMPT: u32 = 1;
const LEFT_LANE_POLL: Duration = Duration::from_millis(200);

const WHAT_THE_TESTS_OWN_SERVERS_SPEAK: &str = "file:ssh:http";
const GH_REFUSED: u8 = 1;
const SSH_REFUSED: u8 = 255;

#[derive(Debug)]
pub struct Trial<'a> {
    pub factory: &'a Path,
    pub repository: &'a Path,
    pub base: &'a str,
    pub assignment: &'a Path,
    pub arm: Option<&'a str>,
    pub gate: Option<&'a [String]>,
    pub world: &'a Path,
    pub recorded_answer: Option<&'a RecordedAnswer>,
    pub kept: Option<&'a KeptTexts>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Begun {
    unit: i64,
    pub started: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resumed {
    Ended(TrialEnded),
    CannotResume {
        why: String,
        state_dir: PathBuf,
        not_stopped: Vec<NotStopped>,
    },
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
    repo: PathBuf,
    state_dir: PathBuf,
    programs: PathBuf,
    env: BTreeMap<OsString, OsString>,
}

impl World {
    fn changed_on_the_branch_of(&self, unit: UnitId, base: &str) -> anyhow::Result<Vec<String>> {
        let state = journal::open(&self.state_dir.join(DATABASE))?;
        let branch = tracker::branch_of(&state, unit)?;
        git::changed_on_branch(&self.repo, base, &branch)
    }

    fn asked_as_its_last_session_stopped(
        &self,
        unit: UnitId,
        attempt: u32,
    ) -> anyhow::Result<Vec<On>> {
        let state = journal::open(&self.state_dir.join(DATABASE))?;
        journal::asked_as_its_last_session_stopped(&state, unit, attempt)
            .context("cannot tell what the unit's last session asked")
    }
}

struct Stands {
    state: UnitState,
    attempt: u32,
    waiting: Option<Waiting>,
    cause: Option<Cause>,
    note: String,
}

impl Stands {
    fn a_lane_moves_it_on(&self) -> bool {
        a_lane_moves_it_on(self.state, self.attempt, self.waiting.as_ref())
    }
}

struct LeftToTheOwner {
    questions: Vec<Question>,
    changed_paths: Vec<String>,
    still_waits: bool,
}

pub fn begun(world: &Path) -> anyhow::Result<Option<Begun>> {
    noted(&world.join(BEGUN_FILE), "which unit the trial works")
}

pub fn reached_in_trial(world: &Path, bounds: Bounds) -> anyhow::Result<Reached> {
    let begun = begun(world)?
        .with_context(|| format!("no unit was begun in the trial's world {}", world.display()))?;
    leaks::reached(
        &world.join(STATE_DIR),
        UnitId(begun.unit),
        ONLY_ATTEMPT,
        bounds,
    )
}

fn refusing(words: &str, exit_code: u8) -> String {
    format!("#!/bin/sh\necho '{words}' >&2\nexit {exit_code}\n")
}

fn noted<T: DeserializeOwned>(path: &Path, what: &str) -> anyhow::Result<Option<T>> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    serde_json::from_slice(&text)
        .map(Some)
        .with_context(|| format!("{} does not say {what}", path.display()))
}

fn note_once(world: &Path, name: &str, noted: &impl Serialize) -> anyhow::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(world)?;
    file.write_all(&serde_json::to_vec(noted)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(world.join(name))?;
    Ok(())
}

impl LeftToTheOwner {
    fn replied(self, reply: &Reply) -> Vec<Asked> {
        for question in &self.questions {
            tracing::info!(
                name: "trial.asked",
                question = question.title,
                changed_paths = self.changed_paths.len(),
                answered = matches!(reply, Reply::Answer(_)),
                "trial.asked"
            );
        }
        self.questions
            .into_iter()
            .map(|question| question.replied(&self.changed_paths, reply))
            .collect()
    }
}

impl Trial<'_> {
    pub fn run(&self, started: Timestamp) -> anyhow::Result<TrialEnded> {
        let base = self.base()?;
        let span = tracing::info_span!("trial", base, world = %self.world.display());
        let _entered = span.enter();
        let (world, begun) = self
            .make_world(&base, started)
            .with_context(|| format!("cannot make a trial's world in {}", self.world.display()))?;
        tracing::info!(name: "trial.world_made", base, unit = begun.unit, "trial.world_made");
        self.work(&world, begun.unit)
    }

    pub fn resume(&self, begun: &Begun, os: &dyn Os) -> anyhow::Result<Resumed> {
        let span = tracing::info_span!("trial", world = %self.world.display());
        let _entered = span.enter();
        let world = self.world_at(&self.world.canonicalize()?)?;
        let undamaged = self.refuse_a_damaged(&world);
        let beside_its_lane =
            wait_out_a_lane_left_running(&world.state_dir, || match &undamaged {
                Ok(()) => Vec::new(),
                Err(_) => stop_left_running(&world.state_dir, os, ItsLane::Lives),
            })?;
        if let Err(error) = undamaged.and_then(|()| self.refuse_a_broken(&world, begun.unit)) {
            let why = format!("its world cannot be resumed: {error:#}");
            tracing::warn!(name: "trial.cannot_resume", unit = begun.unit, why, "trial.cannot_resume");
            let not_stopped = if beside_its_lane.is_empty() {
                stop_left_running(&world.state_dir, os, ItsLane::IsGone)
            } else {
                beside_its_lane
            };
            for NotStopped { services, why } in &not_stopped {
                tracing::warn!(name: "trial.service_not_stopped", ?services, why, "trial.service_not_stopped");
            }
            return Ok(Resumed::CannotResume {
                why,
                state_dir: world.state_dir,
                not_stopped,
            });
        }
        tracing::info!(name: "trial.resumed", unit = begun.unit, "trial.resumed");
        self.work(&world, begun.unit).map(Resumed::Ended)
    }

    fn world_at(&self, at: &Path) -> anyhow::Result<World> {
        let state_dir = at.join(STATE_DIR);
        let programs = at.join(PROGRAMS_DIR);
        let mut env = env_within(&self.caller_env, &programs, &state_dir)?;
        env.remove(OsStr::new(TRIAL_ARM));
        if let Some(arm) = self.arm {
            env.insert(TRIAL_ARM.into(), arm.into());
        }
        Ok(World {
            env,
            repo: at.join(REPO_DIR),
            state_dir,
            programs,
        })
    }

    fn refuse_a_broken(&self, world: &World, unit: i64) -> anyhow::Result<()> {
        self.refuse_a_damaged(world)?;
        self.stands(world, unit).map(drop)
    }

    fn refuse_a_damaged(&self, world: &World) -> anyhow::Result<()> {
        for (what, path) in [
            ("state file", world.state_dir.join(DATABASE)),
            ("repository", world.repo.clone()),
            ("program that refuses gh", world.programs.join(GH)),
            ("program that refuses ssh", world.programs.join(SSH)),
        ] {
            ensure!(path.exists(), "its {what} {} is missing", path.display());
        }
        git::commit_named_in_its_own(&world.repo, "HEAD")?;
        self.base()?;
        self.answered().map(drop)
    }

    fn make_world(&self, base: &str, started: Timestamp) -> anyhow::Result<(World, Begun)> {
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
        let world = self.world_at(&at)?;
        git::make_repository_of_its_own(self.repository, &world.repo, base)?;
        git::publish_to_an_origin_of_its_own(&world.repo, &at.join(ORIGIN_DIR))?;
        std::fs::create_dir(&world.state_dir)?;
        if let Some(kept) = self.kept {
            kept.write_in(&world.state_dir)
                .context("cannot write the texts the case keeps")?;
        }
        let assignment = at.join(ASSIGNMENT);
        std::fs::write(&assignment, given)?;
        os::write_program(
            world.programs.join(GH),
            refusing(lane::GH_REFUSED_IN_A_TRIAL, GH_REFUSED),
        )?;
        os::write_program(
            world.programs.join(SSH),
            refusing(lane::SSH_REFUSED_IN_A_TRIAL, SSH_REFUSED),
        )?;
        let mut payload = json!({"assignment": assignment, "arm": self.arm});
        if let Some(gate) = self.gate {
            payload["gate"] = json!(gate);
        }
        let payload = payload.to_string();
        let Added { id } = self.answer(
            &world,
            &[
                "tracker",
                "add",
                "--kind",
                KIND,
                "--payload",
                &payload,
                "--",
                &title,
            ],
        )?;
        let begun = Begun { unit: id, started };
        note_once(&at, BEGUN_FILE, &begun)?;
        Ok((world, begun))
    }

    fn stands(&self, world: &World, unit: i64) -> anyhow::Result<Stands> {
        let shown: Shown = self.answer(world, &["tracker", "show", &unit.to_string()])?;
        let state: UnitState = shown
            .unit
            .state
            .parse()
            .with_context(|| format!("no unit state is called {:?}", shown.unit.state))?;
        let (cause, note) = shown
            .transitions
            .into_iter()
            .next_back()
            .map(|last| (last.cause, last.note))
            .unzip();
        Ok(Stands {
            state,
            attempt: shown.unit.attempt,
            waiting: shown.waiting,
            cause,
            note: note.unwrap_or_default(),
        })
    }

    fn work(&self, world: &World, unit: i64) -> anyhow::Result<TrialEnded> {
        let mut answered = self.answered()?;
        let (stands, unanswered) = loop {
            let stands = self.stands(world, unit)?;
            if stands.a_lane_moves_it_on() {
                tracing::info!(name: "trial.lane", state = %stands.state, "trial.lane");
                self.said(world, &["lane", "--name", LANE, "--once"])?;
                continue;
            }
            let Some(left) = self.left_to_the_owner(world, UnitId(unit), &stands)? else {
                break (stands, Vec::new());
            };
            if let (Some(answered), [question]) = (&answered, &left.questions[..])
                && answered.question == question.id
            {
                self.give(world, answered)?;
                continue;
            }
            let reply = if left.still_waits {
                Recorded::of(self.recorded_answer, answered.as_ref()).reply_to(&left.questions)
            } else {
                Reply::Unanswered(NO_LONGER_WAITING.to_owned())
            };
            let question = left.questions.first().map(|question| question.id);
            let mut asked = left.replied(&reply);
            let (Reply::Answer(answer), Some(question)) = (reply, question) else {
                break (stands, asked);
            };
            let given = Answered {
                question,
                answer,
                asked: asked.remove(0),
            };
            note_once(self.world, ANSWERED_FILE, &given)
                .context("cannot note the answer before it is given")?;
            answered = Some(given);
        };
        let Stands { state, note, .. } = stands;
        let ended = TrialEnded {
            handed_in: handed_in(state, &note, &world.repo)?,
            state,
            note,
            asked: answered
                .map(|answered| answered.asked)
                .into_iter()
                .chain(unanswered)
                .collect(),
            repo: world.repo.clone(),
            state_dir: world.state_dir.clone(),
        };
        tracing::info!(
            name: "trial.ended",
            state = %ended.state,
            handed_in = ended.handed_in,
            note = ended.note,
            "trial.ended"
        );
        Ok(ended)
    }

    fn base(&self) -> anyhow::Result<String> {
        git::commit_named_in_its_own(self.repository, self.base)
    }

    fn answered(&self) -> anyhow::Result<Option<Answered>> {
        noted(
            &self.world.join(ANSWERED_FILE),
            "what the trial's worker was answered",
        )
    }

    fn left_to_the_owner(
        &self,
        world: &World,
        unit: UnitId,
        stands: &Stands,
    ) -> anyhow::Result<Option<LeftToTheOwner>> {
        let (asked, still_waits) = match (stands.state, &stands.waiting, &stands.cause) {
            (UnitState::Waiting, Some(waiting), _) => {
                (questions_the_owner_left_open(waiting), true)
            }
            (UnitState::Stuck, _, &Some(Cause::NeedsOperator)) => (
                world.asked_as_its_last_session_stopped(unit, stands.attempt)?,
                false,
            ),
            _ => return Ok(None),
        };
        let questions = self.questions(world, &asked)?;
        if questions.is_empty() {
            return Ok(None);
        }
        let base = self.base()?;
        let changed_paths = if still_waits {
            let tree = lane::work_tree(&world.state_dir, unit, stands.attempt);
            git::changed_paths(&tree, &base)
        } else {
            world.changed_on_the_branch_of(unit, &base)
        }
        .context("cannot tell what the worker had changed when it asked")?;
        Ok(Some(LeftToTheOwner {
            questions,
            changed_paths,
            still_waits,
        }))
    }

    fn questions(&self, world: &World, asked: &[On]) -> anyhow::Result<Vec<Question>> {
        asked
            .iter()
            .map(|on| {
                let shown: ShownQuestion =
                    self.answer(world, &["tracker", "question", "show", &on.to_string()])?;
                Ok(shown.question)
            })
            .collect()
    }

    fn give(&self, world: &World, answered: &Answered) -> anyhow::Result<()> {
        let reference = On::Question(QuestionRef::Id(answered.question)).to_string();
        let note = format!("--note={}", answered.answer.note);
        let mut args = vec!["tracker", "answer", &reference];
        args.extend(answered.answer.option.as_deref());
        args.push(&note);
        self.said(world, &args).map(drop)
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

fn wait_out_a_lane_left_running(
    state_dir: &Path,
    stop_what_it_waits_for: impl Fn() -> Vec<NotStopped>,
) -> anyhow::Result<Vec<NotStopped>> {
    let mut told = false;
    while !lane::holder_gone(state_dir, LANE)? {
        if !told {
            tracing::info!(name: "trial.waits_for_its_lane", "trial.waits_for_its_lane");
            told = true;
        }
        let not_stopped = stop_what_it_waits_for();
        if !not_stopped.is_empty() {
            return Ok(not_stopped);
        }
        std::thread::sleep(LEFT_LANE_POLL);
    }
    Ok(Vec::new())
}

fn a_lane_moves_it_on(state: UnitState, attempt: u32, waiting: Option<&Waiting>) -> bool {
    match state {
        UnitState::Queued => attempt == 0,
        UnitState::Claimed | UnitState::Parking | UnitState::Dropping | UnitState::Requeueing => {
            true
        }
        UnitState::Waiting => {
            waiting.is_some_and(|waiting| waiting.only_the_operator_moves().is_none())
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

fn questions_the_owner_left_open(waiting: &Waiting) -> Vec<On> {
    let left: Vec<&Standing> = waiting.only_the_operator_moves().unwrap_or_default();
    left.into_iter()
        .map(|standing| standing.on.clone())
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

pub fn state_dir_in(world: &Path) -> PathBuf {
    world.join(STATE_DIR)
}

fn points_at_the_caller(name: &OsStr) -> bool {
    let names_what_the_trial_shares = [lane::USAGE_FILE_ENV, os::ADMISSION_DIR_ENV]
        .iter()
        .any(|shared| name == *shared);
    let name = name.as_encoded_bytes();
    (name.starts_with(b"WF_") && !names_what_the_trial_shares) || name.starts_with(b"GIT_")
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
    env.insert(
        lane::GIT_PROTOCOLS_ENV.into(),
        WHAT_THE_TESTS_OWN_SERVERS_SPEAK.into(),
    );
    env.insert(TRIAL_FACTORY.0.into(), TRIAL_FACTORY.1.into());
    env.insert(
        os::OTHER_FACTORIES_ENV.into(),
        os::OTHER_FACTORIES_UNNAMED.into(),
    );
    Ok(env)
}
