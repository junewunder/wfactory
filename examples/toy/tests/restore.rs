#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use store::Store;
use test_services::{OwnedServices, command_in_world, own_services, until};
use tracker::{Tracker, UnitId};

const STUCK: UnitId = UnitId(1);
const CLAIMED: UnitId = UnitId(2);
const QUEUED: UnitId = UnitId(3);

struct World {
    services: Vec<OwnedServices>,
    dir: tempfile::TempDir,
    old: PathBuf,
}

struct KilledWhenDropped(Child);

impl Drop for KilledWhenDropped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn runtime_service_dir() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("a systemd user session");
    PathBuf::from(runtime).join("systemd").join("user")
}

fn read<T: rusqlite::types::FromSql>(repo: &Path, query: &str) -> T {
    rusqlite::Connection::open(repo.join(".wf/state.db"))
        .unwrap()
        .query_row(query, [], |row| row.get(0))
        .unwrap()
}

fn state_of(repo: &Path, unit: UnitId) -> String {
    read(repo, &format!("SELECT state FROM unit WHERE id = {unit}"))
}

fn tail_of(repo: &Path) -> String {
    let id: String = read(repo, "SELECT value FROM meta WHERE key = 'store_id'");
    let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
    hex[hex.len() - 8..].to_owned()
}

fn names_in(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

impl World {
    fn new(functions: &[&str]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display();
        let old = toy::seed(&dir.path().join("world"), functions)
            .unwrap()
            .repo;
        os::write_program(
            dir.path().join("worker.sh"),
            format!(
                r#"#!/bin/bash
set -eu
root="{root}"
if [ ! -e "$root/begun" ]; then
  git -c user.name=toy -c user.email=toy@localhost commit -q --allow-empty -m 'begun before the backup'
  touch "$root/begun"
fi
{waits}
if git log --format=%s | grep -q 'begun before the backup'; then touch "$root/went-on"; fi
printf 'def clamp(value, low, high):\n    return max(low, min(high, value))\n' > src/toy/clamp.py
eval "$WF_SUBMIT --outcome done --report 'wrote clamp'"
"#,
                waits = test_services::wait_in_sh!(until r#"[ -e "$root/release" ]"#, "the test to release the worker"),
            ),
        )
        .unwrap();
        let mut world = World {
            services: Vec::new(),
            dir,
            old,
        };
        let old = world.old.clone();
        world.json(&old, &["schedule", "run", toy::FILE_UNWRITTEN]);
        world.owns_the_services_of(&old);
        world
    }

    fn owns_the_services_of(&mut self, repo: &Path) {
        let tail = tail_of(repo);
        let keeper = format!("wf-keeper-{tail}.service");
        let services = runtime_service_dir();
        self.services.push(own_services(
            &[keeper.clone(), format!("wf-{tail}-*")],
            &[
                services.join(&keeper),
                services.join("default.target.wants").join(&keeper),
            ],
        ));
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn toy(&self, repo: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_toy"), self.dir.path());
        command
            .arg("--json")
            .args(args)
            .current_dir(repo)
            .env("WF_SERVICE_DIR", runtime_service_dir())
            .env("WF_USAGE_FILE", self.file("usage.json"))
            .env("WF_GITHUB_FILE", self.file("github.json"))
            .env(toy::POLL_MS_ENV, "100")
            .env(toy::IDLE_MS_ENV, "250")
            .env("TOY_WORKER", self.file("worker.sh"))
            .env_remove(toy::SCOPES_ENV)
            .env_remove(toy::REQUIRES_ENV)
            .env_remove(toy::KEEPER_PATH_ENV);
        command
    }

    fn json(&self, repo: &Path, args: &[&str]) -> Value {
        let ran = self.toy(repo, args).output().unwrap();
        assert!(ran.status.success(), "toy {args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap_or(Value::Null)
    }

    fn backs_up(&self) -> PathBuf {
        let into = self.file("backups");
        let made = self.json(&self.old, &["backup", &into.to_string_lossy()]);
        PathBuf::from(made["path"].as_str().unwrap())
    }

    fn another_checkout(&self) -> PathBuf {
        let checkout = self.file("elsewhere/renamed");
        let cloned = Command::new("git")
            .args(["clone", "-q"])
            .args([&self.file("world/origin.git"), &checkout])
            .status()
            .unwrap();
        assert!(cloned.success());
        checkout
    }
}

#[test]
fn a_lane_goes_on_from_the_branch_of_a_unit_claimed_in_a_folder_that_is_gone() {
    let mut world = World::new(&["slugify", "clamp", "chunks"]);
    let mut store = Store::open(&world.old.join(".wf/state.db"), uuid::Uuid::nil()).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let now: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let claim = tracker
        .claim("lane-9", SignedDuration::from_mins(5), now)
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, STUCK);
    tracker
        .escalate(STUCK, claim.attempt, "needs a person", now)
        .unwrap();
    drop(store);
    let lane = KilledWhenDropped(
        world
            .toy(&world.old, &["lane", "--name", "lane-1", "--once"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    until("the session commits to its branch", || {
        world.file("begun").exists()
    });

    let backup = world.backs_up();
    drop(lane);
    world.services.clear();
    let old = world.old.clone();
    until("nothing writes to the old folder", || {
        std::fs::remove_dir_all(&old).is_ok() && !old.exists()
    });
    let checkout = world.another_checkout();
    let restored = world.json(&checkout, &["restore", &backup.to_string_lossy()]);
    world.owns_the_services_of(&checkout);
    assert_eq!(restored["handed_back"][0]["unit"], CLAIMED.0, "{restored}");
    for (unit, state) in [(STUCK, "stuck"), (CLAIMED, "queued"), (QUEUED, "queued")] {
        assert_eq!(state_of(&checkout, unit), state);
    }
    assert_eq!(
        names_in(&checkout.join(".wf"))
            .iter()
            .filter(|path| path.is_dir())
            .count(),
        0,
        "a restore leaves nothing of its own behind"
    );

    std::fs::write(world.file("release"), "").unwrap();
    world.json(&checkout, &["lane", "--name", "lane-1", "--once"]);
    assert!(world.file("went-on").exists());
    assert_eq!(state_of(&checkout, CLAIMED), "ready_to_land");
    world.json(&checkout, &["lander", "--once"]);
    assert_eq!(state_of(&checkout, CLAIMED), "done");
    world.json(&checkout, &["status"]);
    assert!(!old.exists(), "a command made a path of the old folder");
}

#[test]
fn a_moved_copy_runs_beside_the_original_on_one_account() {
    let mut world = World::new(&["clamp"]);
    let old = world.old.clone();
    let original = world.json(&old, &["up", "--lanes", "1"]);
    until("the original works its unit", || {
        world.file("begun").exists()
    });
    let backup = world.backs_up();
    let checkout = world.another_checkout();
    let backup = backup.to_string_lossy();

    let refused = world
        .toy(&checkout, &["restore", &backup])
        .output()
        .unwrap();
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        !refused.status.success() && said.contains("--moved"),
        "{said}"
    );

    let restored = world.json(&checkout, &["restore", "--moved", &backup]);
    assert_eq!(restored["new_id"], true);
    world.owns_the_services_of(&checkout);
    let copy = world.json(&checkout, &["up", "--lanes", "1"]);
    assert_ne!(copy["keeper"], original["keeper"]);
    let works = |repo: &Path| {
        let running: i64 = read(
            repo,
            "SELECT count(*) FROM job WHERE tag LIKE 't1.a%.s%' AND state = 'running'",
        );
        running == 1
    };
    until("the copy works its own claim", || works(&checkout));
    assert!(works(&old), "the original goes on");
    for keeper in [&copy["keeper"], &original["keeper"]] {
        let active = Command::new("systemctl")
            .args(["--user", "is-active", "-q", keeper.as_str().unwrap()])
            .status()
            .unwrap();
        assert!(active.success(), "{keeper}");
    }
}
