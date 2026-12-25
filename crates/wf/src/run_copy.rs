use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::Context;
use serde::Serialize;
use store::Store;

use crate::checks::{NEVER_FETCHES, resolve, short};

const VERSION_LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Holds {
    Held,
    NotHeld,
    CannotTell { why: String },
}

impl std::fmt::Display for Holds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Holds::Held => f.write_str("held"),
            Holds::NotHeld => f.write_str("not held"),
            Holds::CannotTell { why } => write!(f, "cannot tell: {why}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCopy {
    revision: Result<String, String>,
}

impl RunCopy {
    pub fn of_open_run(store: &mut Store, state_dir: &Path) -> RunCopy {
        RunCopy {
            revision: read_revision(store, state_dir).map_err(|error| format!("{error:#}")),
        }
    }

    pub fn revision(&self) -> Result<&str, &str> {
        self.revision.as_deref().map_err(String::as_str)
    }

    pub fn holds(&self, checkout: &Path, commit: &str) -> Holds {
        let answer = self
            .revision
            .as_deref()
            .map_err(|why| anyhow::anyhow!(why.to_owned()))
            .and_then(|revision| is_in(checkout, commit, revision));
        match answer {
            Ok(true) => Holds::Held,
            Ok(false) => Holds::NotHeld,
            Err(error) => Holds::CannotTell {
                why: format!("{error:#}"),
            },
        }
    }
}

fn read_revision(store: &mut Store, state_dir: &Path) -> anyhow::Result<String> {
    let run = tracker::Runs::new(store)
        .open_run()?
        .context("no run is open")?;
    let on = run.build.context(
        "the open run has not recorded its build yet: its keeper does so when it starts",
    )?;
    revision_of(state_dir, &on.build, VERSION_LIMIT)
}

pub fn revision_of(state_dir: &Path, build: &os::Build, limit: Duration) -> anyhow::Result<String> {
    let copy = crate::run_image::kept(state_dir, build)?;
    let ran = os::version_of(&copy, limit).map_err(|error| anyhow::anyhow!(error.why()))?;
    if !ran.succeeded() {
        anyhow::bail!("{} --version failed: {}", copy.display(), ran.stderr.trim());
    }
    crate::cli::revision_in(&ran.stdout)
        .map(str::to_owned)
        .with_context(|| {
            format!(
                "the run's copy names no revision it was built from: {} --version prints {:?}",
                copy.display(),
                ran.stdout.trim()
            )
        })
}

pub fn is_in(checkout: &Path, commit: &str, revision: &str) -> anyhow::Result<bool> {
    let revision = resolve(checkout, revision)?.with_context(|| {
        format!(
            "{} lacks {}, the revision the run's copy was built from: fetch it",
            checkout.display(),
            short(revision)
        )
    })?;
    let commit = resolve(checkout, commit)?.with_context(|| {
        format!(
            "{commit:?} does not resolve to a commit in {}: fetch it, or name one git rev-parse finds there",
            checkout.display()
        )
    })?;
    let (code, _) = git(
        checkout,
        &["merge-base", "--is-ancestor", &commit, &revision],
    )?;
    match code {
        Some(0) => Ok(true),
        Some(1) => {
            let (_, shallow) = git(checkout, &["rev-parse", "--is-shallow-repository"])?;
            if shallow != "false" {
                anyhow::bail!(
                    "{} is a shallow clone, whose history may be cut before {}: run git fetch --unshallow",
                    checkout.display(),
                    short(&commit)
                );
            }
            Ok(false)
        }
        _ => anyhow::bail!(
            "git could not compare {} with {} in {}",
            short(&commit),
            short(&revision),
            checkout.display()
        ),
    }
}

fn git(checkout: &Path, args: &[&str]) -> anyhow::Result<(Option<i32>, String)> {
    let output = Command::new("git")
        .args(args)
        .env(NEVER_FETCHES.0, NEVER_FETCHES.1)
        .current_dir(checkout)
        .output()
        .with_context(|| format!("cannot run git in {}", checkout.display()))?;
    let said = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((output.status.code(), said))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use jiff::Timestamp;
    use store::Store;
    use tracker::{Runs, Up};

    use super::{Holds, RunCopy, git};

    struct World {
        dir: tempfile::TempDir,
        store: Store,
        build: os::Build,
    }

    impl World {
        fn new() -> World {
            let dir = tempfile::tempdir().unwrap();
            let store = crate::commands::open_a_store_of_a_test(
                &dir.path().join("state.db"),
                uuid::Uuid::from_u128(1),
            );
            let world = World {
                dir,
                store,
                build: os::Build::of(b"stand-in"),
            };
            std::fs::create_dir(world.checkout()).unwrap();
            world.git(&["init", "-q", "-b", "main"]);
            world
        }

        fn checkout(&self) -> PathBuf {
            self.dir.path().join("repo")
        }

        fn git(&self, args: &[&str]) -> String {
            let identity = [
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgsign=false",
            ];
            let (code, said) = git(&self.checkout(), &[&identity, args].concat()).unwrap();
            assert_eq!(code, Some(0), "git {args:?}");
            said
        }

        fn commits(&self, message: &str) -> String {
            self.git(&["commit", "-q", "--allow-empty", "-m", message]);
            self.git(&["rev-parse", "HEAD"])
        }

        fn opens_a_run(&mut self) {
            let now = Timestamp::UNIX_EPOCH;
            let mut runs = Runs::new(&mut self.store);
            let up = Up {
                lanes: Some(1),
                ..Up::default()
            };
            let run = runs.up(&up, now).unwrap().run;
            runs.move_to_build(&run, &self.build, || now).unwrap();
        }

        fn copy_prints(&self, version: &str) {
            let folder = self.dir.path().join("run").join(self.build.hex());
            os::write_program(
                folder.join("factory"),
                format!("#!/bin/sh\n[ \"$1\" = --version ] && echo '{version}'\n"),
            )
            .unwrap();
        }

        fn copy_built_from(&self, revision: &str) {
            self.copy_prints(&format!("factory wfactory {revision} (store schema 7)"));
        }

        fn copy(&mut self) -> RunCopy {
            RunCopy::of_open_run(&mut self.store, self.dir.path())
        }

        fn cannot_tell(&mut self, commit: &str, because: &str) {
            let checkout = self.checkout();
            match self.copy().holds(&checkout, commit) {
                Holds::CannotTell { why } => assert!(why.contains(because), "{why}"),
                told => panic!("{told} where it should not tell because {because}"),
            }
        }
    }

    #[test]
    fn a_run_holds_its_copys_revision_and_what_came_before_whatever_the_checkout_is_at() {
        let mut world = World::new();
        let before = world.commits("before");
        let built = world.commits("built");
        let after = world.commits("after");
        world.opens_a_run();
        world.copy_built_from(&built);
        let checkout = world.checkout();
        let copy = world.copy();
        assert_eq!(copy.revision(), Ok(built.as_str()));
        assert_eq!(copy.holds(&checkout, &before), Holds::Held);
        assert_eq!(copy.holds(&checkout, &built), Holds::Held);
        assert_eq!(copy.holds(&checkout, &after), Holds::NotHeld);
        assert_eq!(copy.holds(&checkout, "main"), Holds::NotHeld);
        world.git(&["checkout", "-q", "--detach", &before]);
        assert_eq!(copy.holds(&checkout, &built), Holds::Held);
    }

    #[test]
    fn what_wf_cannot_read_is_never_not_held() {
        let mut world = World::new();
        let commit = world.commits("only");
        world.cannot_tell(&commit, "no run is open");
        world.opens_a_run();
        world.cannot_tell(&commit, "is gone from");
        world.copy_prints("factory wfactory unknown (store schema 7)");
        world.cannot_tell(&commit, "names no revision");
        world.copy_prints("factory 1.0");
        world.cannot_tell(&commit, "names no revision");
        world.copy_built_from(&"a".repeat(40));
        world.cannot_tell(&commit, "lacks aaaaaaaaaaaa");
        world.copy_built_from(&commit);
        world.cannot_tell(&"b".repeat(40), "does not resolve to a commit");
    }

    #[test]
    fn a_run_whose_keeper_has_not_recorded_a_build_cannot_tell() {
        let mut world = World::new();
        let commit = world.commits("only");
        let up = Up {
            lanes: Some(1),
            ..Up::default()
        };
        Runs::new(&mut world.store)
            .up(&up, Timestamp::UNIX_EPOCH)
            .unwrap();
        world.cannot_tell(&commit, "has not recorded its build yet");
    }

    #[test]
    fn a_shallow_clone_cannot_say_a_commit_is_not_held() {
        let mut world = World::new();
        let old = world.commits("old");
        let built = world.commits("built");
        world.opens_a_run();
        world.copy_built_from(&built);
        std::fs::write(world.checkout().join(".git/shallow"), format!("{built}\n")).unwrap();
        world.cannot_tell(&old, "shallow clone");
        let checkout: &Path = &world.checkout();
        assert_eq!(world.copy().holds(checkout, &built), Holds::Held);
    }

    #[test]
    fn the_version_line_this_build_prints_names_its_revision() {
        use clap::CommandFactory;
        store::Revision::of_wf(crate::REVISION_IN_TESTS).names_this_program();
        let line = crate::cli::FactoryCli::command()
            .name("factory")
            .render_version();
        let named = crate::cli::revision_in(&line);
        assert_eq!(named, Some(crate::REVISION_IN_TESTS));
    }
}
