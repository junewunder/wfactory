use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use machines::unit::State;
use os::Systemd;
use rusqlite::Connection;
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use test_services::{OwnedServices, own_services};
use tracker::UnitId;

use crate::breach::Breach;
use crate::injector::Awaits;
use crate::kill::{Kills, keeper};
use crate::landed::{Remote, unchecked_landings};
use crate::leftovers::{self, Leftovers, StartedAt};
use crate::promises;
use crate::report::Ended;
use crate::settled::{SETTLE, Verdict, Watch, World};
use crate::solutions::SOLUTIONS;
use crate::{Clock, Programs};

const POLL: Duration = Duration::from_millis(250);
const STEP_POLL: Duration = Duration::from_millis(10);
const CLOSES_WITHIN: Duration = Duration::from_secs(120);
const CLEARS_WITHIN: Duration = Duration::from_secs(60);

#[derive(Debug, Deserialize)]
pub struct Unit {
    pub id: UnitId,
    #[serde(deserialize_with = "state_named")]
    pub state: State,
}

impl Unit {
    fn runs_no_further(&self) -> bool {
        matches!(
            self.state,
            State::Done | State::Dropped | State::Parked | State::Stuck
        )
    }
}

fn state_named<'de, D: serde::Deserializer<'de>>(from: D) -> Result<State, D::Error> {
    String::deserialize(from)?
        .parse()
        .map_err(serde::de::Error::custom)
}

#[derive(Debug, Deserialize)]
struct Status {
    run: Option<IgnoredAny>,
}

pub struct Rig<'a> {
    _services: OwnedServices,
    jobs: String,
    os: Systemd,
    toy: Toy,
    clock: Clock<'a>,
}

struct Toy {
    exe: PathBuf,
    root: PathBuf,
    repo: PathBuf,
    origin: PathBuf,
    service_dir: PathBuf,
}

impl<'a> Rig<'a> {
    pub fn seed(
        programs: &Programs,
        root: &Path,
        functions: &[&str],
        held: &[String],
        clock: Clock<'a>,
    ) -> anyhow::Result<Rig<'a>> {
        let world = root.join("world");
        said_by(Command::new(&programs.toy_seed).arg(&world).args(functions))?;
        scripted_worker(root, held)?;
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .context("XDG_RUNTIME_DIR is not set: run this in a systemd user session")?;
        let toy = Toy {
            exe: programs.toy.clone(),
            root: root.to_path_buf(),
            repo: world.join("repo"),
            origin: world.join("origin.git"),
            service_dir: PathBuf::from(runtime).join("systemd").join("user"),
        };
        toy.json::<IgnoredAny>(&["schedule", "run", "file-unwritten"])?;
        let jobs = jobs::name_prefix(&toy.store()?.id().to_string());
        Ok(Rig {
            _services: toy.own_its_services(&jobs)?,
            jobs,
            os: Systemd::new(),
            toy,
            clock,
        })
    }

    pub fn remote(&self) -> anyhow::Result<Remote> {
        Remote::just_seeded(&self.toy.origin)
    }

    pub fn kills(&self) -> Kills<'_> {
        Kills {
            jobs: &self.jobs,
            os: &self.os,
            run: &|command| said_by(command).map(drop),
        }
    }

    pub fn up(&self, lanes: u32) -> anyhow::Result<()> {
        self.toy
            .json::<IgnoredAny>(&["up", "--lanes", &lanes.to_string()])?;
        Ok(())
    }

    pub fn up_again(&self) -> anyhow::Result<()> {
        self.toy.json::<IgnoredAny>(&["up"])?;
        Ok(())
    }

    pub fn database(&self) -> PathBuf {
        self.toy.database()
    }

    pub fn read_store(&self) -> anyhow::Result<Connection> {
        Ok(self.toy.store()?.read_only()?)
    }

    pub fn until_drained(
        &self,
        bound: Duration,
        mut at_each_look: impl FnMut(Instant) -> anyhow::Result<Awaits>,
    ) -> anyhow::Result<Ended> {
        let mut list_at = (self.clock.elapsing)();
        let drained = until(self.clock.elapsing, bound, || {
            let now = (self.clock.elapsing)();
            let awaits = at_each_look(now)?;
            if now >= list_at && awaits != Awaits::Undo {
                if self.toy.units()?.iter().all(Unit::runs_no_further) {
                    return Ok(None);
                }
                list_at = now + POLL;
            }
            Ok(Some(if awaits == Awaits::ItsStep {
                STEP_POLL
            } else {
                POLL
            }))
        })?;
        Ok(if drained {
            Ended::Drained
        } else {
            Ended::TimeUp
        })
    }

    pub fn down(&self) -> anyhow::Result<()> {
        self.toy.json::<IgnoredAny>(&["down", "--now"])?;
        let closed = until(self.clock.elapsing, CLOSES_WITHIN, || {
            Ok(self.toy.status()?.run.map(|_| POLL))
        })?;
        ensure!(
            closed,
            "the run was still open {CLOSES_WITHIN:?} after down --now"
        );
        Ok(())
    }

    pub fn leftovers(&self) -> anyhow::Result<Leftovers> {
        let world = leftovers::World {
            root: &self.toy.root,
            git_dir: &self.toy.repo.join(".git"),
            state_dir: &self.toy.state_dir(),
            service_dir: &self.toy.service_dir,
            jobs: &self.jobs,
            keeper: &keeper(&self.jobs)?,
            began: StartedAt::of_this_process()?,
        };
        let units = self.toy.units()?;
        let mut left = Leftovers::default();
        until(self.clock.elapsing, CLEARS_WITHIN, || {
            left = world.left(&units, &self.os)?;
            Ok((!left.is_empty()).then_some(POLL))
        })?;
        Ok(left)
    }

    pub fn judged_once_settled(&self, seeded: &[&str], remote: &Remote) -> anyhow::Result<Verdict> {
        let on_default_branch = |function: &str| self.toy.is_on_the_default_branch(function);
        let mut world = World {
            store: self.toy.store_to_read()?,
            os: &self.os,
            repo: &self.toy.repo,
            on_default_branch: &on_default_branch,
            removed: &|commit| remote.was_removed(commit),
            seeded,
        };
        let mut watch = Watch::default();
        until(self.clock.elapsing, SETTLE, || {
            watch.look(&mut world, (self.clock.wall)())?;
            Ok(self
                .toy
                .units()?
                .iter()
                .any(|unit| !unit.runs_no_further())
                .then_some(POLL))
        })?;
        watch.judge(&mut world, (self.clock.wall)())
    }

    pub fn log(&self) -> PathBuf {
        self.toy.state_dir().join(promises::LOG)
    }

    pub fn breaches(&self, remote: &Remote) -> anyhow::Result<Vec<Breach>> {
        let mut breaches = promises::breaches(&self.toy.state_dir())?;
        breaches.extend(unchecked_landings(remote, &self.read_store()?)?);
        Ok(breaches)
    }
}

impl Toy {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.exe);
        for inherited in std::env::vars_os().map(|(name, _)| name) {
            if is_a_factorys(&inherited) {
                command.env_remove(inherited);
            }
        }
        command
            .arg("--json")
            .args(args)
            .current_dir(&self.repo)
            .env("WF_SERVICE_DIR", &self.service_dir)
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env("TOY_POLL_MS", "100")
            .env("TOY_IDLE_MS", "100")
            .env("TOY_WORKER", worker(&self.root));
        command
    }

    fn json<T: DeserializeOwned>(&self, args: &[&str]) -> anyhow::Result<T> {
        let said = said_by(&mut self.command(args))?;
        serde_json::from_slice(&said)
            .with_context(|| format!("toy {} printed other JSON than soak reads", args.join(" ")))
    }

    fn units(&self) -> anyhow::Result<Vec<Unit>> {
        self.json(&["tracker", "list"])
    }

    fn status(&self) -> anyhow::Result<Status> {
        self.json(&["status"])
    }

    fn state_dir(&self) -> PathBuf {
        self.repo.join(".wf")
    }

    fn database(&self) -> PathBuf {
        self.state_dir().join("state.db")
    }

    fn store(&self) -> anyhow::Result<store::Store> {
        let db = self.database();
        ensure!(db.is_file(), "the toy made no store at {}", db.display());
        Ok(store::Store::open(&db, uuid::Uuid::nil())?)
    }

    fn store_to_read(&self) -> anyhow::Result<store::Store> {
        Ok(store::Store::open_to_read(&self.database())?)
    }

    fn is_on_the_default_branch(&self, function: &str) -> anyhow::Result<bool> {
        let Some((_, code)) = SOLUTIONS.iter().find(|(name, _)| *name == function) else {
            bail!("no scripted worker writes {function}");
        };
        let path = format!("src/toy/{function}.py");
        let origin = |args: &[&str]| {
            said_by(
                Command::new("git")
                    .arg("--git-dir")
                    .arg(&self.origin)
                    .args(args),
            )
        };
        if origin(&["ls-tree", "--name-only", "HEAD", &path])?.is_empty() {
            return Ok(false);
        }
        Ok(origin(&["show", &format!("HEAD:{path}")])? == code.as_bytes())
    }

    fn own_its_services(&self, jobs: &str) -> anyhow::Result<OwnedServices> {
        let keeper = keeper(jobs)?.systemd_unit();
        Ok(own_services(
            &[keeper.clone(), format!("{jobs}*")],
            &[
                self.service_dir.join(&keeper),
                self.service_dir.join("default.target.wants").join(&keeper),
            ],
        ))
    }
}

fn is_a_factorys(variable: &OsString) -> bool {
    variable
        .to_str()
        .is_some_and(|name| name.starts_with("WF_") || name.starts_with("TOY_"))
}

fn worker(root: &Path) -> PathBuf {
    root.join("worker.sh")
}

pub fn held(root: &Path, function: &str) -> PathBuf {
    root.join("held").join(function)
}

pub struct Looks {
    counted: u64,
    file: PathBuf,
    next: PathBuf,
}

impl Looks {
    pub fn of(root: &Path) -> Looks {
        Looks {
            counted: 0,
            file: root.join("looks"),
            next: root.join("looks.next"),
        }
    }

    pub fn count(&self, looks: u64) -> anyhow::Result<()> {
        std::fs::write(&self.next, looks.to_string())?;
        Ok(std::fs::rename(&self.next, &self.file)?)
    }

    pub fn one_more(&mut self) -> anyhow::Result<()> {
        self.counted += 1;
        self.count(self.counted)
    }

    pub fn end(&self) -> anyhow::Result<()> {
        Ok(std::fs::remove_file(&self.file)?)
    }
}

pub fn scripted_worker(root: &Path, to_hold: &[String]) -> anyhow::Result<PathBuf> {
    let solutions = root.join("solutions");
    std::fs::create_dir_all(&solutions)?;
    std::fs::create_dir_all(root.join("held"))?;
    for (function, code) in SOLUTIONS {
        std::fs::write(solutions.join(format!("{function}.py")), code)?;
    }
    for function in to_hold {
        std::fs::write(held(root, function), "")?;
    }
    let worker = worker(root);
    os::write_program(
        &worker,
        r#"#!/bin/bash
set -eu
root=$(dirname "$0")
name=$(grep -o 'Implement the function `[a-z_]*`' "$WF_PROMPT_FILE" | head -1 | cut -d'`' -f2)
looks() { cat "$root/looks" 2>/dev/null || echo 0; }
until_seen_at_work() {
  local first
  first=$(looks)
  while [ -e "$root/looks" ] && [ "$(looks)" -lt $((first + 2)) ]; do sleep 0.05; done
}
until_seen_at_work
while [ -e "$root/held/$name" ]; do
  sleep 0.2
  [ -e "$root/held/$name" ] || until_seen_at_work
done
cp "$root/solutions/$name.py" "src/toy/$name.py"
eval "$WF_SUBMIT --outcome done --report 'wrote $name'"
"#,
    )?;
    Ok(worker)
}

pub(crate) fn said_by(command: &mut Command) -> anyhow::Result<Vec<u8>> {
    let output = command
        .output()
        .with_context(|| format!("cannot run {}", command.get_program().display()))?;
    if !output.status.success() {
        bail!(
            "{command:?} failed ({}):\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(output.stdout)
}

fn until(
    clock: &dyn Fn() -> Instant,
    bound: Duration,
    mut next_look: impl FnMut() -> anyhow::Result<Option<Duration>>,
) -> anyhow::Result<bool> {
    let started = clock();
    while let Some(delay) = next_look()? {
        let left = bound.saturating_sub(clock().saturating_duration_since(started));
        if left.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(delay.min(left));
    }
    Ok(true)
}
