#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Output;

use test_services::{OwnedServices, RUNTIME_DIR_ENV, StandIn, command_in_world, own_services};

const LEAVES_IT_OUT: &str = "";
const FAILS_AT_ONCE: &str = "#!/bin/sh\nexit 1\n";
const LEAVES_THE_FACTORY_AS_IT_WAS: &str = "";
const FIRST_UP: [&str; 3] = ["up", "--lanes", "1"];
const DRY_RUN: &[&str] = &["up", "--lanes", "1", "--dry-run"];

struct World {
    _owned: Option<OwnedServices>,
    stand_in: Option<StandIn>,
    dir: tempfile::TempDir,
    repo: PathBuf,
}

fn runtime_service_dir() -> PathBuf {
    let runtime = std::env::var_os(RUNTIME_DIR_ENV).expect("a systemd user session");
    PathBuf::from(runtime).join("systemd").join("user")
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let repo = toy::seed(&dir.path().join("world"), &["clamp"])
            .unwrap()
            .repo;
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        os::write_program(bin.join("claude"), FAILS_AT_ONCE).unwrap();
        os::write_program(dir.path().join("worker"), FAILS_AT_ONCE).unwrap();
        World {
            _owned: None,
            stand_in: None,
            dir,
            repo,
        }
    }

    fn where_no_service_can_start() -> World {
        let mut world = World::new();
        world.stand_in = Some(StandIn::install(world.dir.path().join("services")).unwrap());
        world
    }

    fn where_services_start() -> World {
        let mut world = World::new();
        let made = world.toy(LEAVES_IT_OUT, None, &["tracker", "list"]);
        assert!(made.status.success(), "{made:?}");
        let id: String = world.read("SELECT value FROM meta WHERE key = 'store_id'");
        let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
        let tail = &hex[hex.len() - 8..];
        let keeper = format!("wf-keeper-{tail}.service");
        let folder = runtime_service_dir();
        world._owned = Some(own_services(
            &[keeper.clone(), format!("wf-{tail}-*")],
            &[
                folder.join(&keeper),
                folder.join("default.target.wants").join(&keeper),
            ],
        ));
        world
    }

    fn script(&self) -> String {
        let script = self.dir.path().join("worker");
        script.into_os_string().into_string().unwrap()
    }

    fn toy(&self, variant: &str, worker: Option<&str>, args: &[&str]) -> Output {
        let inherited = std::env::var_os("PATH").unwrap();
        let ours = [
            Some(self.dir.path().join("bin")),
            self.stand_in.as_ref().map(|it| it.dir().to_owned()),
        ];
        let path = std::env::join_paths(
            ours.into_iter()
                .flatten()
                .chain(std::env::split_paths(&inherited)),
        )
        .unwrap();
        let mut command =
            command_in_world(env!("CARGO_BIN_EXE_toy-reads-a-variable"), self.dir.path());
        command
            .args(args)
            .current_dir(&self.repo)
            .env("PATH", path)
            .env("WF_USAGE_FILE", self.dir.path().join("usage.json"))
            .env("WF_GITHUB_FILE", self.dir.path().join("github.json"))
            .env(toy::VARIANT_ENV, variant)
            .env_remove(toy::VARIANT_WORKER_ENV);
        match &self.stand_in {
            Some(stand_in) => command
                .env(RUNTIME_DIR_ENV, stand_in.runtime_dir())
                .env("WF_SERVICE_DIR", stand_in.runtime_dir()),
            None => command.env("WF_SERVICE_DIR", runtime_service_dir()),
        };
        if let Some(worker) = worker {
            command.env(toy::VARIANT_WORKER_ENV, worker);
        }
        command.output().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.repo.join(".wf/state.db")
    }

    fn read<T: rusqlite::types::FromSql>(&self, query: &str) -> T {
        rusqlite::Connection::open(self.state())
            .unwrap()
            .query_row(query, [], |row| row.get(0))
            .unwrap()
    }

    fn refuses(&self, variant: &str, worker: &str, args: &[&str]) -> String {
        let output = self.toy(variant, Some(worker), args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert_eq!(self.runs(), 0, "{args:?} opened a run");
        let started = self.stand_in.as_ref().unwrap().started();
        assert!(started.is_empty(), "{args:?} started {started:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn runs(&self) -> i64 {
        if !self.state().exists() {
            return 0;
        }
        self.read("SELECT count(*) FROM run")
    }
}

#[test]
fn up_its_dry_run_and_a_planned_up_refuse_a_worker_the_lanes_would_not_have_and_name_both() {
    let world = World::where_no_service_can_start();
    for args in [
        DRY_RUN,
        &FIRST_UP,
        &["at", "8h", "--", "up", "--lanes", "1"],
    ] {
        let said = world.refuses(LEAVES_IT_OUT, &world.script(), args);
        for part in [
            "default worker: script in this shell, claude with model haiku in the lanes",
            "Factory::env",
        ] {
            assert!(said.contains(part), "{args:?}: {said}");
        }
    }
}

#[test]
fn up_starts_when_the_variable_is_passed_or_changes_nothing() {
    for (variant, names_a_script) in [(toy::PASSES_THE_WORKER, true), (LEAVES_IT_OUT, false)] {
        let world = World::where_services_start();
        let worker = if names_a_script {
            world.script()
        } else {
            LEAVES_THE_FACTORY_AS_IT_WAS.to_owned()
        };
        for (args, runs) in [(DRY_RUN, 0), (&FIRST_UP, 1), (&["down", "--now"], 1)] {
            let output = world.toy(variant, Some(&worker), args);
            assert!(output.status.success(), "{variant:?} {args:?}: {output:?}");
            assert_eq!(world.runs(), runs, "{variant:?} {args:?}");
        }
    }
}

#[test]
fn a_first_dry_run_without_lanes_fails_as_up_does_and_with_them_leaves_no_run_transition_or_job() {
    let world = World::where_no_service_can_start();
    let worker = world.script();
    let failed = |args: &[&str]| {
        let output = world.toy(toy::PASSES_THE_WORKER, Some(&worker), args);
        (
            output.status.code(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let refused = failed(&["up"]);
    assert_eq!(failed(&["up", "--dry-run"]), refused);
    assert!(
        refused.0 != Some(0) && refused.1.contains("up needs --lanes N"),
        "{refused:?}"
    );
    let output = world.toy(toy::PASSES_THE_WORKER, Some(&worker), DRY_RUN);
    assert!(output.status.success(), "{output:?}");
    for table in ["run", "transition", "job"] {
        let rows: i64 = if world.state().exists() {
            world.read(&format!("SELECT count(*) FROM {table}"))
        } else {
            0
        };
        assert_eq!(rows, 0, "{table}");
    }
    assert!(world.stand_in.as_ref().unwrap().started().is_empty());
}

#[test]
fn up_refuses_with_the_error_of_a_factory_that_fails_without_this_shells_variable() {
    let world = World::where_no_service_can_start();
    for args in [DRY_RUN, &FIRST_UP] {
        let said = world.refuses(toy::NEEDS_THE_WORKER, &world.script(), args);
        let why = format!("error: {} is not set", toy::VARIANT_WORKER_ENV);
        assert!(said.contains(&why), "{args:?}: {said}");
    }
}

#[test]
fn a_command_at_does_not_take_or_cannot_read_is_not_said_to_be_refused() {
    let world = World::where_no_service_can_start();
    for (planned, why) in [
        (&["status"][..], "status is not a command at takes"),
        (DRY_RUN, "up --lanes 1 --dry-run is not a command at takes"),
        (&["up", "--lans", "1"], "up --lans 1 cannot be run"),
        (&["--by", "someone", "up"], "give --by before the --"),
    ] {
        let args = [&["at", "8h", "--"], planned].concat();
        let said = world.refuses(LEAVES_IT_OUT, &world.script(), &args);
        assert!(said.contains(why), "{args:?}: {said}");
        assert!(!said.contains("would be refused"), "{args:?}: {said}");
        let times = said.matches("nothing is planned").count();
        assert_eq!(times, 1, "{args:?}: {said}");
    }
}
