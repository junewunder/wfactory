use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracker::Waiting;
use wf::{UnitState, json};

use crate::git;
use crate::journal::DATABASE;
use crate::materialize::REPO_DIR;

const ORIGIN_DIR: &str = "origin.git";
pub(crate) const STATE_DIR: &str = "state";
pub(crate) const PROGRAMS_DIR: &str = "bin";
const ASSIGNMENT: &str = "assignment.json";
const BEGUN_FILE: &str = "begun.json";
const GH: &str = "gh";

const TRIAL_FACTORY: (&str, &str) = ("WFACTORY_TRIAL", "on");
const KIND: &str = "trial";
const HANDED_IN: &str = "finished: handed in ";
const LANE: &str = "trial";
const LEFT_LANE_POLL: Duration = Duration::from_millis(200);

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
    pub caller_env: BTreeMap<OsString, OsString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialEnded {
    pub state: UnitState,
    pub note: String,
    pub handed_in: Option<String>,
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
    CannotResume { why: String, state_dir: PathBuf },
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
    note: String,
}

struct World {
    repo: PathBuf,
    state_dir: PathBuf,
    programs: PathBuf,
    env: BTreeMap<OsString, OsString>,
}

struct Stands {
    state: UnitState,
    note: String,
    a_lane_moves_it_on: bool,
}

pub fn begun(world: &Path) -> anyhow::Result<Option<Begun>> {
    let path = world.join(BEGUN_FILE);
    let text = match std::fs::read(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    serde_json::from_slice(&text)
        .map(Some)
        .with_context(|| format!("{} does not say which unit the trial works", path.display()))
}

impl Begun {
    fn write(&self, world: &Path) -> anyhow::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(world)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(world.join(BEGUN_FILE))?;
        Ok(())
    }
}

impl Trial<'_> {
    pub fn run(&self, started: Timestamp) -> anyhow::Result<TrialEnded> {
        let base = git::commit_named(self.repository, self.base)?;
        let span = tracing::info_span!("trial", base, world = %self.world.display());
        let _entered = span.enter();
        let (world, begun) = self
            .make_world(&base, started)
            .with_context(|| format!("cannot make a trial's world in {}", self.world.display()))?;
        tracing::info!(name: "trial.world_made", base, unit = begun.unit, "trial.world_made");
        self.work(&world, begun.unit)
    }

    pub fn resume(&self, begun: &Begun) -> anyhow::Result<Resumed> {
        let span = tracing::info_span!("trial", world = %self.world.display());
        let _entered = span.enter();
        let world = self.world_at(&self.world.canonicalize()?)?;
        wait_out_a_lane_left_running(&world.state_dir)?;
        if let Err(error) = self.refuse_a_broken(&world, begun.unit) {
            let why = format!("its world cannot be resumed: {error:#}");
            tracing::warn!(name: "trial.cannot_resume", unit = begun.unit, why, "trial.cannot_resume");
            return Ok(Resumed::CannotResume {
                why,
                state_dir: world.state_dir,
            });
        }
        tracing::info!(name: "trial.resumed", unit = begun.unit, "trial.resumed");
        self.work(&world, begun.unit).map(Resumed::Ended)
    }

    fn world_at(&self, at: &Path) -> anyhow::Result<World> {
        let state_dir = at.join(STATE_DIR);
        let programs = at.join(PROGRAMS_DIR);
        Ok(World {
            env: env_within(&self.caller_env, &programs, &state_dir)?,
            repo: at.join(REPO_DIR),
            state_dir,
            programs,
        })
    }

    fn refuse_a_broken(&self, world: &World, unit: i64) -> anyhow::Result<()> {
        for (what, path) in [
            ("state file", world.state_dir.join(DATABASE)),
            ("repository", world.repo.clone()),
            ("program that refuses gh", world.programs.join(GH)),
        ] {
            ensure!(path.exists(), "its {what} {} is missing", path.display());
        }
        git::commit_named(&world.repo, "HEAD")?;
        self.stands(world, unit).map(drop)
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
        let assignment = at.join(ASSIGNMENT);
        std::fs::write(&assignment, given)?;
        os::write_program(world.programs.join(GH), REFUSING_GH)?;
        let payload = json!({"assignment": assignment, "arm": self.arm}).to_string();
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
        begun.write(&at)?;
        Ok((world, begun))
    }

    fn stands(&self, world: &World, unit: i64) -> anyhow::Result<Stands> {
        let shown: Shown = self.answer(world, &["tracker", "show", &unit.to_string()])?;
        let state: UnitState = shown
            .unit
            .state
            .parse()
            .with_context(|| format!("no unit state is called {:?}", shown.unit.state))?;
        Ok(Stands {
            state,
            note: shown
                .transitions
                .last()
                .map(|last| last.note.clone())
                .unwrap_or_default(),
            a_lane_moves_it_on: a_lane_moves_it_on(
                state,
                shown.unit.attempt,
                shown.waiting.as_ref(),
            ),
        })
    }

    fn work(&self, world: &World, unit: i64) -> anyhow::Result<TrialEnded> {
        let mut stands = self.stands(world, unit)?;
        while stands.a_lane_moves_it_on {
            tracing::info!(name: "trial.lane", state = %stands.state, "trial.lane");
            self.said(world, &["lane", "--name", LANE, "--once"])?;
            stands = self.stands(world, unit)?;
        }
        let Stands { state, note, .. } = stands;
        let ended = TrialEnded {
            handed_in: handed_in(state, &note, &world.repo)?,
            state,
            note,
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

fn wait_out_a_lane_left_running(state_dir: &Path) -> anyhow::Result<()> {
    let mut told = false;
    while !lane::holder_gone(state_dir, LANE)? {
        if !told {
            tracing::info!(name: "trial.waits_for_its_lane", "trial.waits_for_its_lane");
            told = true;
        }
        std::thread::sleep(LEFT_LANE_POLL);
    }
    Ok(())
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
