use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use os::{Build, End, How, JobName, Observed, Unreachable};
use rusqlite::{Connection, OpenFlags};
use test_services::{Call, MadeOnce, Scripted};
use tracker::{HandOff, LanderTakes, Runs, Tracker, UnitId};

use super::Factory;
use super::up::tests::Sleeps;
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::open_store;
use crate::move_back::{BackLine, NOTHING_KEPT, SET_ASIDE_DIR};
use crate::output::Render;
use crate::way_back::newest;

const OLDER: &str = "run_stack_lander";
const LANE: &str = "wf-toy-lane-1";
const LANDER: &str = "wf-toy-lander";
const SESSION: &str = "wf-toy-t3-session";
const BUILD_A: &[u8] = b"build a";
const TTL: SignedDuration = SignedDuration::from_mins(30);
const RUNNING: Observed = Observed::Running {
    pid: 7,
    memory_in_use: None,
};

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn killed() -> Observed {
    Observed::Ended(End {
        how: How::Signaled { signal: 15 },
        ended_at: None,
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn makes_a_checkout(root: &Path) {
    static MADE: MadeOnce = MadeOnce::new();
    MADE.put_in(root, |root| {
        git(root, &["init", "-q", "--bare", "origin.git"]);
        git(root, &["init", "-q"]);
        git(root, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(root, &["remote", "add", "origin", "./origin.git"]);
        git(root, &["push", "-q", "origin", "main"]);
    })
    .unwrap();
}

fn is_on(state: &Path, build: &[u8]) {
    let mut store = open_store(state, now()).unwrap();
    let mut runs = Runs::new(&mut store);
    let run = runs.open_run().unwrap().unwrap();
    let hex = Build::of(build);
    runs.move_to_build(&run, &hex, now).unwrap();
    let folder = state.join("run").join(hex.hex());
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("toy"), build).unwrap();
}

fn up(factory: &Factory, os: &Scripted, root: &Path, state: &Path) {
    up_whose_keeper_never_starts(factory, os, root, state);
    let mut store = open_store(state, now()).unwrap();
    let mut runs = Runs::new(&mut store);
    let run = runs.open_run().unwrap().unwrap();
    runs.move_to_build(&run, &Build::running().unwrap(), now)
        .unwrap();
}

fn up_whose_keeper_never_starts(factory: &Factory, os: &Scripted, root: &Path, state: &Path) {
    let cli = FactoryCli::try_parse_from(["toy", "up"]).unwrap();
    let FactoryCommand::Up(args) = cli.command else {
        panic!("up parses as up");
    };
    let clock = Sleeps {
        now: std::cell::Cell::new(now()),
        on_sleep: &|_| {},
    };
    factory
        .up_on(
            os,
            (root, Path::new("/bin/toy")),
            &args,
            &tracker::Acting::default(),
            state,
            &clock,
        )
        .unwrap();
}

pub fn moves_to_this_build(state: &Path) {
    let root = state.parent().unwrap();
    makes_a_checkout(root);
    is_on(state, BUILD_A);
    up(
        &Factory::new("f"),
        &Scripted::new().with_the_real_running_image(),
        root,
        state,
    );
}

struct World {
    dir: tempfile::TempDir,
    os: Arc<Scripted>,
    older: i64,
}

#[derive(Debug, PartialEq, Eq)]
struct Row {
    id: i64,
    state: String,
    attempt: i64,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            os: Arc::new(Scripted::new().with_the_real_running_image()),
            older: 0,
        };
        std::fs::create_dir_all(world.state()).unwrap();
        std::fs::create_dir_all(world.gh().join("pr")).unwrap();
        std::fs::write(world.gh().join("calls"), "").unwrap();
        world.github_is_at(now());
        makes_a_checkout(world.root());
        world
    }

    fn on_build_a_with(units: &[&str]) -> World {
        let world = World::new();
        let mut store = open_store(&world.state(), now()).unwrap();
        for title in units {
            Tracker::new(&mut store)
                .add(title, "", "unit", now())
                .unwrap();
        }
        let lanes = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        Runs::new(&mut store).up(&lanes, now()).unwrap();
        drop(store);
        is_on(&world.state(), BUILD_A);
        world
    }

    fn whose_build_a_cannot_read_this_schema(self) -> World {
        self.whose_build_a_stopped_at(store::newest_migration_but_one())
    }

    fn whose_build_a_stopped_at(mut self, migration: &str) -> World {
        store::rewrite_as_of(&self.live(), migration).unwrap();
        self.older = self.schema();
        Connection::open(self.live())
            .unwrap()
            .execute("UPDATE run SET build_schema = ?1", [self.older])
            .unwrap();
        assert!(self.older < store::SCHEMA_VERSION);
        self
    }

    fn moves_to_build_b(&self) {
        up(&self.factory(), &self.os, self.root(), &self.state());
        for (name, tag) in [(LANE, "run1.m1.n2"), (LANDER, "run1.m0.n2")] {
            self.job(name, tag);
        }
        self.os.set(&self.keeper(), RUNNING);
        self.os.on_stop(|_| Some(killed()));
    }

    fn moved_with_work_done_since() -> World {
        static ONE_MIGRATION_BACK: MadeOnce = MadeOnce::new();
        World::moved_from(store::newest_migration_but_one(), &ONE_MIGRATION_BACK)
    }

    fn moved_over_many_migrations_with_work_done_since() -> World {
        static MANY_MIGRATIONS_BACK: MadeOnce = MadeOnce::new();
        World::moved_from(OLDER, &MANY_MIGRATIONS_BACK)
    }

    fn moved_from(migration: &str, with_four_units: &MadeOnce) -> World {
        let mut world = World {
            dir: tempfile::tempdir().unwrap(),
            os: Arc::new(Scripted::new().with_the_real_running_image()),
            older: 0,
        };
        with_four_units
            .put_in(world.root(), |root| {
                let made = World::on_build_a_with(&["lands", "opens", "runs", "waits"])
                    .whose_build_a_stopped_at(migration);
                for entry in std::fs::read_dir(made.root()).unwrap() {
                    let entry = entry.unwrap();
                    std::fs::rename(entry.path(), root.join(entry.file_name())).unwrap();
                }
            })
            .unwrap();
        world.older = world.schema();
        world.moves_to_build_b();
        world.lands(1);
        world.opens_a_pull_request(2);
        world.runs_a_session(3);
        world
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn state(&self) -> PathBuf {
        self.root().join("state")
    }

    fn live(&self) -> PathBuf {
        self.state().join(crate::commands::DATABASE_FILE)
    }

    fn gh(&self) -> PathBuf {
        self.root().join("gh")
    }

    fn factory(&self) -> Factory {
        let program = self.root().join("fake-gh");
        if !program.exists() {
            test_github::install(&program, &self.gh(), &self.root().join("origin.git")).unwrap();
        }
        Factory::new("toy")
            .env("PATH", "/no-worker-here")
            .gh(lane::Gh {
                program,
                ..lane::Gh::on(lane::VirtualClock::new(now()))
            })
    }

    fn keeper(&self) -> JobName {
        crate::up::keeper_name(&open_store(&self.state(), now()).unwrap()).unwrap()
    }

    fn job(&self, name: &str, tag: &str) {
        let spec = serde_json::json!({
            "runner": "systemd", "command": ["toy"], "dir": "/", "output": "/dev/null",
            "memory_max": null, "stop_timeout": "PT1S", "env_names": [],
        });
        self.write(&format!(
            "INSERT INTO job (name, tag, state, spec, launched_at) VALUES ('{name}', '{tag}', 'running', '{spec}', 0)"
        ));
        self.os.set(&JobName::new(name).unwrap(), RUNNING);
    }

    fn write(&self, sql: &str) {
        Connection::open(self.live())
            .unwrap()
            .execute(sql, [])
            .unwrap();
    }

    fn read<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        Connection::open_with_flags(self.live(), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn schema(&self) -> i64 {
        self.read("SELECT user_version FROM pragma_user_version")
    }

    fn claims(&self, id: i64) -> u32 {
        let mut store = open_store(&self.state(), now()).unwrap();
        let claim = Tracker::new(&mut store)
            .claim("lane-1", TTL, now())
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, UnitId(id));
        claim.attempt
    }

    fn branch(&self, id: i64) -> String {
        self.read(&format!("SELECT name FROM branch WHERE unit = {id}"))
    }

    fn commits_on(&self, branch: &str) -> String {
        git(self.root(), &["checkout", "-q", "-B", branch, "main"]);
        let file = branch.replace('/', "-");
        std::fs::write(self.root().join(&file), branch).unwrap();
        git(self.root(), &["add", &file]);
        git(self.root(), &["commit", "-q", "-m", branch]);
        let commit = git(self.root(), &["rev-parse", "HEAD"]);
        git(self.root(), &["checkout", "-q", "main"]);
        commit
    }

    fn hands_off(&self, id: i64) -> String {
        let attempt = self.claims(id);
        let commit = self.commits_on(&self.branch(id));
        let mut store = open_store(&self.state(), now()).unwrap();
        let hand_off = HandOff {
            commit: commit.clone(),
            base: git(self.root(), &["rev-parse", "main"]),
            checked: serde_json::json!({}),
            checks: serde_json::json!([]),
            scope: None,
        };
        Tracker::new(&mut store)
            .hand_off(UnitId(id), attempt, &hand_off, now())
            .unwrap();
        commit
    }

    fn records_landing(&self, commit: &str) {
        let mut store = open_store(&self.state(), now()).unwrap();
        let mut tracker = Tracker::new(&mut store);
        let taken = tracker
            .take(now(), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        tracker
            .land(taken.unit.id, taken.candidate.id, commit, now())
            .unwrap();
    }

    fn lands(&self, id: i64) -> String {
        let commit = self.hands_off(id);
        git(
            self.root(),
            &["push", "-q", "origin", &format!("{commit}:main")],
        );
        self.records_landing(&commit);
        commit
    }

    fn opens_a_pull_request(&self, id: i64) {
        let attempt = self.claims(id);
        let branch = self.branch(id);
        self.commits_on(&branch);
        git(self.root(), &["push", "-q", "origin", &branch]);
        self.gh_runs(&[
            "pr", "create", "--head", &branch, "--title", "t", "--body", "b",
        ]);
        self.write(&format!(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES ({id}, {attempt}, 1, 'pull_request', '{{}}', 0)"
        ));
    }

    fn github_is_at(&self, at: Timestamp) {
        std::fs::write(self.gh().join("now"), at.to_string()).unwrap();
    }

    fn an_earlier_unit_landed_from_the_branch_of(&self, id: i64) {
        let branch = self.branch(id);
        self.github_is_at(now() - SignedDuration::from_hours(1));
        self.commits_on(&branch);
        git(self.root(), &["push", "-q", "origin", &branch]);
        self.gh_runs(&[
            "pr", "create", "--head", &branch, "--title", "t", "--body", "b",
        ]);
        self.gh_runs(&["pr", "merge", "1", "--squash"]);
        git(self.root(), &["push", "-q", "origin", "--delete", &branch]);
        self.github_is_at(now());
    }

    fn gh_runs(&self, args: &[&str]) {
        self.factory();
        let ran = std::process::Command::new(self.root().join("fake-gh"))
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(ran.status.success(), "gh {args:?}: {ran:?}");
    }

    fn runs_a_session(&self, id: i64) {
        let attempt = self.claims(id);
        self.commits_on(&self.branch(id));
        self.job(SESSION, &format!("t{id}.a{attempt}.s1"));
    }

    fn goes_back(&self, dry_run: bool) -> Result<BackLine, String> {
        let clock = Sleeps {
            now: std::cell::Cell::new(now()),
            on_sleep: &|_| {},
        };
        self.factory()
            .back_on(
                &*self.os,
                self.root().to_owned(),
                &tracker::Acting::default(),
                &self.state(),
                (&clock, dry_run),
            )
            .map_err(|error| format!("{error:#}"))
    }

    fn is_cut_off(&self) {
        let ran = std::panic::catch_unwind(AssertUnwindSafe(|| self.goes_back(false)));
        assert!(ran.is_err(), "the scripted system kills up --back: {ran:?}");
    }

    fn rows(&self) -> Vec<Row> {
        Connection::open_with_flags(self.live(), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .prepare("SELECT id, state, attempt FROM unit ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok(Row {
                    id: row.get(0)?,
                    state: row.get(1)?,
                    attempt: row.get(2)?,
                })
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn states(&self) -> Vec<String> {
        self.rows().into_iter().map(|row| row.state).collect()
    }

    fn installed(&self) -> Option<Build> {
        self.os.calls().iter().rev().find_map(|call| match call {
            Call::InstallService(service) => {
                Some(Build::of_file(Path::new(&service.command[0])).unwrap())
            }
            _ => None,
        })
    }

    fn installed_names_its_environment(&self) -> bool {
        os::Os::service_env(&*self.os, &self.keeper_installed())
            .unwrap()
            .unwrap()
            .contains_key(crate::up::ENVIRONMENT_ENV)
    }

    fn keeper_installed(&self) -> JobName {
        self.os
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                Call::InstallService(service) => Some(service.name),
                _ => None,
            })
            .unwrap()
    }

    fn runs(&self, name: &str) -> bool {
        os::Os::observe(&*self.os, &JobName::new(name).unwrap()) == RUNNING
    }

    fn is_wholly_on_build_b(&self, before: &[Row]) {
        assert_eq!(self.schema(), store::SCHEMA_VERSION);
        assert_eq!(self.rows(), before);
        assert_eq!(self.installed(), Some(Build::running().unwrap()));
        assert_eq!(
            self.read::<String>("SELECT build FROM run"),
            Build::running().unwrap().hex()
        );
        assert!(newest(&self.state()).unwrap().is_some());
    }

    fn is_wholly_back_on_build_a(&self) {
        assert_eq!(self.schema(), self.older);
        assert_eq!(self.states(), ["done", "queued", "queued", "queued"]);
        assert_eq!(self.installed(), Some(Build::of(BUILD_A)));
        assert_eq!(
            self.read::<String>("SELECT build FROM run"),
            Build::of(BUILD_A).hex()
        );
        assert_eq!(newest(&self.state()).unwrap(), None);
        for name in [LANE, LANDER, SESSION] {
            assert!(!self.runs(name), "{name} of build b is left running");
        }
        let restarted = Call::StartService {
            name: JobName::new(self.read::<String>(
                "SELECT 'wf-keeper-' || substr(replace(value, '-', ''), -8) FROM meta WHERE key = 'store_id'",
            ))
            .unwrap(),
            restart: true,
        };
        assert_eq!(
            self.os
                .calls()
                .iter()
                .rev()
                .find(|call| matches!(call, Call::StartService { .. })),
            Some(&restarted)
        );
        assert_eq!(
            self.read::<String>("SELECT group_concat(integrity_check) FROM pragma_integrity_check"),
            "ok"
        );
        assert_eq!(
            self.read::<i64>("SELECT count(*) FROM pragma_foreign_key_check"),
            0
        );
    }
}

fn shape(path: &Path) -> Vec<(String, String)> {
    Connection::open(path)
        .unwrap()
        .prepare("SELECT name, coalesce(sql, '') FROM sqlite_schema ORDER BY name")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn a_run_moved_back_keeps_what_landed_resumes_the_rest_and_leaves_none_of_the_new_build_running() {
    let world = World::moved_over_many_migrations_with_work_done_since();
    let line = world.goes_back(false).unwrap();
    world.is_wholly_back_on_build_a();
    let said = line.human();
    for part in [
        "unit 1 \"lands\": queued in the kept store, done now, done after going back",
        "unit 2 \"opens\": queued in the kept store, claimed now, queued after going back",
        "https://github.test/o/r/pull/1 stays its pull request",
        "unit 3 \"runs\": queued in the kept store, claimed now, queued after going back",
        "is set aside in",
        "which this wf build does not open: run status and every other command with",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains("unit 4"), "{said}");

    let fresh = world.root().join("fresh.db");
    store::create_as_of(&fresh, uuid::Uuid::nil(), OLDER).unwrap();
    assert_eq!(
        shape(&world.live()),
        shape(&fresh),
        "build a wrote this shape"
    );

    let set_aside: Vec<PathBuf> = std::fs::read_dir(world.state().join(SET_ASIDE_DIR))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(set_aside, [line.set_aside.unwrap()]);
    let aside = Connection::open(&set_aside[0]).unwrap();
    let kept: (i64, String) = aside
        .query_row(
            "SELECT (SELECT user_version FROM pragma_user_version), state FROM unit WHERE id = 3",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(kept, (store::SCHEMA_VERSION, String::from("claimed")));
}

#[test]
fn a_kept_build_is_given_the_name_of_its_environment_only_if_it_knows_it_is_no_setting() {
    let knows = World::on_build_a_with(&[]);
    let knows_not = World::on_build_a_with(&[]).whose_build_a_stopped_at(OLDER);
    for (world, named) in [(knows, true), (knows_not, false)] {
        world.moves_to_build_b();
        assert!(world.installed_names_its_environment());
        world.goes_back(false).unwrap();
        assert_eq!(world.installed(), Some(Build::of(BUILD_A)));
        assert_eq!(world.installed_names_its_environment(), named);
    }
}

#[test]
fn lanes_claim_and_finish_after_a_move_back_and_no_landed_unit_is_claimed_again() {
    let world = World::on_build_a_with(&["lands", "opens", "runs", "waits"]);
    world.moves_to_build_b();
    world.lands(1);
    world.opens_a_pull_request(2);
    world.runs_a_session(3);
    let tip = git(&world.root().join("origin.git"), &["rev-parse", "main"]);
    world.goes_back(false).unwrap();
    let mut store = open_store(&world.state(), now()).unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker.add("comes later", "", "unit", now()).unwrap();
    let mut worked = Vec::new();
    while let Ok(claim) = tracker.claim("lane-1", TTL, now()).unwrap() {
        worked.push((claim.unit.id.0, claim.attempt));
        tracker
            .finish(claim.unit.id, claim.attempt, "", now())
            .unwrap();
    }
    assert_eq!(worked, [(2, 2), (3, 2), (4, 1), (5, 1)]);
    assert_eq!(
        git(&world.root().join("origin.git"), &["rev-parse", "main"]),
        tip
    );
    assert_eq!(std::fs::read_dir(world.gh().join("pr")).unwrap().count(), 1);
}

#[test]
fn a_run_moved_back_before_its_new_keeper_came_lets_the_lanes_of_its_build_claim() {
    let world = World::on_build_a_with(&["waits"]);
    up_whose_keeper_never_starts(&world.factory(), &world.os, world.root(), &world.state());
    let moving_to = "SELECT moving_to FROM run";
    assert_eq!(
        world.read::<Option<String>>(moving_to),
        Some(Build::running().unwrap().hex().to_owned())
    );
    world.goes_back(false).unwrap();
    assert_eq!(world.read::<Option<String>>(moving_to), None);
    let mut store = open_store(&world.state(), now()).unwrap();
    let mut on_build_a = Tracker::new(&mut store).working_on(Some(Build::of(BUILD_A)));
    let claim = on_build_a.claim("lane-1", TTL, now()).unwrap().unwrap();
    assert_eq!(claim.unit.id, UnitId(1));
}

#[test]
fn a_dry_run_lists_each_unit_that_would_change_and_changes_nothing() {
    let world = World::moved_with_work_done_since();
    let (before, calls) = (world.rows(), world.os.stops());
    let line = world.goes_back(true).unwrap();
    world.is_wholly_on_build_b(&before);
    assert_eq!(world.os.stops(), calls);
    assert!(world.runs(SESSION) && world.runs(LANE));
    assert!(!world.state().join(SET_ASIDE_DIR).exists());
    let then: Vec<(i64, &str)> = line
        .units
        .iter()
        .map(|unit| (unit.unit, unit.then.as_str()))
        .collect();
    assert_eq!(then, [(1, "done"), (2, "queued"), (3, "queued")]);
    assert_eq!(world.goes_back(false).unwrap().units, line.units);
}

#[test]
fn with_nothing_kept_it_changes_nothing_and_says_so() {
    let world = World::on_build_a_with(&["waits"]);
    let before = world.rows();
    let calls = world.os.calls().len();
    assert_eq!(world.goes_back(false).unwrap_err(), NOTHING_KEPT);
    assert_eq!(world.rows(), before);
    let made: Vec<Call> = world.os.calls().split_off(calls);
    assert!(
        !made.iter().any(|call| matches!(
            call,
            Call::Stop(_) | Call::StartService { .. } | Call::InstallService(_)
        )),
        "{made:?}"
    );
    let moved = World::moved_with_work_done_since();
    moved.goes_back(false).unwrap();
    assert_eq!(moved.goes_back(false).unwrap_err(), NOTHING_KEPT);
    moved.is_wholly_back_on_build_a();
}

#[test]
fn cut_off_while_it_stops_the_new_build_the_run_is_still_on_it_and_the_same_command_moves_it() {
    let world = World::moved_with_work_done_since();
    let before = world.rows();
    world.os.on_stop(|name| {
        assert_ne!(name.as_str(), SESSION, "cut off");
        Some(killed())
    });
    world.is_cut_off();
    world.is_wholly_on_build_b(&before);
    world.os.on_stop(|_| Some(killed()));
    world.goes_back(false).unwrap();
    world.is_wholly_back_on_build_a();
}

#[test]
fn cut_off_once_the_store_is_shut_no_command_opens_it_and_the_same_command_finishes() {
    let world = World::moved_with_work_done_since();
    store::shut(&world.live()).unwrap();
    let refused = open_store(&world.state(), now()).map(drop).unwrap_err();
    let refused = format!("{refused:#}");
    assert!(refused.contains("run up --back again"), "{refused}");
    world.goes_back(false).unwrap();
    world.is_wholly_back_on_build_a();
}

#[test]
fn cut_off_between_the_keeper_and_the_store_the_same_command_finishes() {
    let world = World::moved_with_work_done_since();
    world.os.refuse_service_once_installed(|call| {
        assert!(!matches!(call, Call::InstallService(_)), "cut off");
        None
    });
    world.is_cut_off();
    assert_eq!(world.installed(), Some(Build::of(BUILD_A)));
    assert!(
        world.schema() < 0,
        "no lane of either build opens the store"
    );
    world.os.refuse_service_once_installed(|_| None);
    world.goes_back(false).unwrap();
    world.is_wholly_back_on_build_a();
}

#[test]
fn cut_off_before_the_kept_keeper_starts_the_same_command_starts_it() {
    let world = World::moved_with_work_done_since();
    world.os.refuse_service_once_installed(|call| {
        assert!(!matches!(call, Call::StartService { .. }), "cut off");
        None
    });
    world.is_cut_off();
    assert!(newest(&world.state()).unwrap().is_some());
    world.os.refuse_service_once_installed(|_| None);
    world.goes_back(false).unwrap();
    world.is_wholly_back_on_build_a();
}

#[test]
fn a_keeper_that_cannot_be_installed_leaves_the_move_to_be_finished_by_the_same_command() {
    let world = World::moved_with_work_done_since();
    world.os.refuse_service_once_installed(|call| {
        matches!(call, Call::InstallService(_)).then(|| Unreachable {
            runner: os::SERVICE_MANAGER,
            why: String::from("systemctl timed out"),
        })
    });
    let refused = world.goes_back(false).unwrap_err();
    assert!(
        refused.contains("run it again to finish") && refused.contains("systemctl timed out"),
        "{refused}"
    );
    world.os.refuse_service_once_installed(|_| None);
    world.goes_back(false).unwrap();
    world.is_wholly_back_on_build_a();
}

#[test]
fn a_session_that_will_not_stop_leaves_the_run_on_the_new_build_with_its_keeper_started_again() {
    let world = World::moved_with_work_done_since();
    let before = world.rows();
    world
        .os
        .on_stop(|name| (name.as_str() != SESSION).then(killed));
    let refused = world.goes_back(false).unwrap_err();
    assert!(
        refused.contains("up --back moved nothing") && refused.contains(SESSION),
        "{refused}"
    );
    world.is_wholly_on_build_b(&before);
    let started_again = Call::StartService {
        name: world.keeper(),
        restart: false,
    };
    assert_eq!(world.os.calls().last(), Some(&started_again));
}

#[test]
fn a_unit_the_new_build_called_done_without_landing_it_is_handed_to_the_owner() {
    let world = World::on_build_a_with(&["lands"]);
    world.moves_to_build_b();
    let commit = world.hands_off(1);
    world.records_landing(&commit);
    let line = world.goes_back(false).unwrap();
    assert_eq!(world.states(), ["stuck"]);
    assert!(
        line.units[0].why.contains("is not on the branch"),
        "{}",
        line.units[0].why
    );
}

#[test]
fn a_unit_edited_since_the_move_keeps_its_old_text_and_notes_when_its_landing_proves_untrue() {
    let world = World::on_build_a_with(&["lands"]);
    let unit = UnitId(1);
    let act = |act: &dyn Fn(&mut Tracker<'_>)| {
        act(&mut Tracker::new(
            &mut open_store(&world.state(), now()).unwrap(),
        ));
    };
    act(&|tracker| {
        tracker.park(unit, "not yet", now()).unwrap();
    });
    world.moves_to_build_b();
    act(&|tracker| {
        tracker.unpark(unit, "", now()).unwrap();
        tracker.note(unit, "mind the proxy", now()).unwrap();
        let new = tracker::NewText {
            title: Some("lands twice"),
            body: Some("Twice."),
        };
        tracker.edit(unit, &new, "miscounted", now()).unwrap();
    });
    let commit = world.hands_off(1);
    world.records_landing(&commit);
    world.goes_back(false).unwrap();

    assert_eq!(world.states(), ["parked"]);
    act(&|tracker| {
        let (stands, moves) = tracker.show(unit).unwrap();
        assert_eq!(
            (stands.title.as_str(), stands.body.as_str()),
            ("lands twice", "Twice.")
        );
        let told: Vec<_> = moves
            .iter()
            .map(|moved| {
                format!(
                    "{} {} {}: {}",
                    moved.from, moved.event, moved.to, moved.note
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                "queued park parked: not yet",
                "parked note parked: mind the proxy",
                "parked edit parked: miscounted",
            ]
        );
        let was = moves[2].was.as_ref().unwrap();
        assert_eq!(
            (was.title.as_deref(), was.body.as_deref()),
            (Some("lands"), Some(""))
        );
    });
}

#[test]
fn a_pull_request_merged_while_the_store_still_waited_for_it_is_done() {
    let world = World::on_build_a_with(&["opens"]);
    world.moves_to_build_b();
    world.opens_a_pull_request(1);
    world.gh_runs(&["pr", "merge", "1", "--squash"]);
    let line = world.goes_back(false).unwrap();
    assert_eq!(world.states(), ["done"]);
    assert!(
        line.units[0].why.contains("pull/1"),
        "{}",
        line.units[0].why
    );
}

#[test]
fn a_unit_on_the_branch_of_one_that_landed_earlier_is_resumed_and_not_called_done() {
    for opens in [true, false] {
        let world = World::on_build_a_with(&["reopened"]);
        world.moves_to_build_b();
        world.an_earlier_unit_landed_from_the_branch_of(1);
        let goes_on_from = if opens {
            world.opens_a_pull_request(1);
            String::from("/pull/2 stays its pull request")
        } else {
            world.runs_a_session(1);
            world.write(&format!(
                "INSERT INTO fence (unit, repo, issue, claim, at) VALUES (1, 'o/r', 12, '{}', 0)",
                "0".repeat(40)
            ));
            git(world.root(), &["rev-parse", &world.branch(1)])
        };
        let line = world.goes_back(false).unwrap();
        assert_eq!(world.states(), ["queued"]);
        assert!(
            line.units[0].why.contains(&goes_on_from),
            "{}",
            line.units[0].why
        );
    }
}

#[test]
fn a_unit_whose_pull_request_the_owner_closed_is_set_aside_and_its_fence_lets_go_of_it() {
    let world = World::on_build_a_with(&["unwanted"]);
    world.moves_to_build_b();
    world.opens_a_pull_request(1);
    world.write(&format!(
        "INSERT INTO fence (unit, repo, issue, claim, pull_request, url, at) VALUES (1, 'o/r', 12, '{}', 1, 'https://github.test/o/r/pull/1', 0)",
        "0".repeat(40)
    ));
    world.gh_runs(&["pr", "close", "1"]);
    let line = world.goes_back(false).unwrap();
    assert_eq!(world.states(), ["parked"]);
    assert_eq!(line.units[0].then, "parked");
    assert!(
        line.units[0]
            .why
            .contains("/pull/1, its pull request, was closed without being merged"),
        "{}",
        line.units[0].why
    );
    assert_eq!(
        world.read::<Option<i64>>("SELECT pull_request FROM fence"),
        None
    );
}

#[test]
fn a_unit_an_owners_session_holds_stays_claimed_and_its_jobs_run_on() {
    let world = World::on_build_a_with(&["mine"]);
    world.moves_to_build_b();
    world.runs_a_session(1);
    world.write("UPDATE unit SET holder = 't3-thread-owner' WHERE id = 1");
    assert!(lane::held_by_a_session("t3-thread-owner"));
    world.goes_back(false).unwrap();
    assert_eq!(world.states(), ["claimed"]);
    assert!(world.runs(SESSION));
    assert!(!world.runs(LANE));
}

#[test]
fn a_unit_filed_and_a_question_asked_since_the_move_are_still_there_after_it() {
    let world = World::on_build_a_with(&["old"]).whose_build_a_cannot_read_this_schema();
    world.moves_to_build_b();
    let mut store = open_store(&world.state(), now()).unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker.add("new", "", "unit", now()).unwrap();
    let question = tracker::NewQuestion {
        title: "Keep the old API?",
        detail: "",
        name: Some("keep-api"),
        options: &[],
        default: None,
        asked_by: None,
        blocks: &[],
        default_after: None,
    };
    tracker.add_question(&question, now()).unwrap();
    drop(store);
    world.goes_back(false).unwrap();
    assert_eq!(world.states(), ["queued", "queued"]);
    assert_eq!(
        world.read::<String>("SELECT title FROM question"),
        "Keep the old API?"
    );
    assert_eq!(world.schema(), world.older);
}
