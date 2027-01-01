use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use lane::Gh;
use tracker::Tracker;

use super::Factory;
use super::remote_branches::{BranchesShown, REMOTE_BRANCHES_FUNCTION};
use crate::commands::open_store;
use crate::hand::Hand;
use crate::output::{Output, Render};
use crate::schedule::Runs;

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.state_dir()).unwrap();
        os::write_program(world.dir.path().join("gh"), "#!/bin/sh\necho '[]'\n").unwrap();
        world.git(&["init", "-q", "--bare", "-b", "main", "origin.git"]);
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        world.git(&["remote", "add", "origin", "./origin.git"]);
        world.git(&["push", "-q", "origin", "main"]);
        world
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.dir.path())
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn gh(&self) -> Gh {
        Gh {
            program: self.dir.path().join("gh"),
            ..Gh::on(lane::VirtualClock::new(now()))
        }
    }

    fn landed(&self, title: &str) -> String {
        let mut store = open_store(&self.state_dir(), now()).unwrap();
        let id = Tracker::new(&mut store)
            .add(title, "", "unit", now())
            .unwrap();
        let head = self.git(&["rev-parse", "main"]);
        let sql = store.sql().unwrap();
        sql.execute_batch(&format!(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES
               ({id}, 1, 0, '{}', '{{}}', 0),
               ({id}, 1, 1, '{}', '{{\"commit\":\"{head}\"}}', 0);
             UPDATE effect SET result = '{{\"pushed\":\"to\",\"head\":\"{head}\"}}', ended_at = 1
               WHERE unit = {id};
             UPDATE unit SET state = 'done', attempt = 1 WHERE id = {id};",
            lane::PULL_REQUEST_PUSH_STEP,
            tracker::PULL_REQUEST_LANDED_STEP,
        ))
        .unwrap();
        let branch = tracker::branch_of(sql, id).unwrap();
        self.git(&["push", "-q", "origin", &format!("main:refs/heads/{branch}")]);
        branch
    }

    fn on_the_remote(&self) -> Vec<String> {
        let ours = format!("refs/heads/{}*", tracker::BRANCH_PREFIX);
        self.git(&["ls-remote", "origin", &ours])
            .lines()
            .map(|line| line.rsplit_once("refs/heads/").unwrap().1.to_owned())
            .collect()
    }

    fn asked(&self, yes: bool) -> BranchesShown {
        Factory::new("f")
            .gh(self.gh())
            .remote_branches_in(self.dir.path(), yes, &self.state_dir())
            .unwrap()
    }
}

#[test]
fn the_command_lists_what_can_go_and_what_stays_and_deletes_only_with_yes() {
    let world = World::new();
    let goes = world.landed("greet the world");
    let stays = world.landed("greet the moon");
    world.git(&["commit", "-q", "--allow-empty", "-m", "a person's"]);
    world.git(&["push", "-q", "origin", &format!("main:refs/heads/{stays}")]);
    let elsewhere = format!("{}elsewhere", tracker::BRANCH_PREFIX);
    world.git(&[
        "push",
        "-q",
        "origin",
        &format!("main:refs/heads/{elsewhere}"),
    ]);

    let listed = world.asked(false).human();
    for says in [
        "1 branch of done units on origin can go, with --yes\n",
        "greet the world",
        "1 branch of done units kept:",
        "someone else pushed to it",
        "left alone: 1 branch under wf/",
    ] {
        assert!(listed.contains(says), "{says:?} is not in {listed}");
    }
    assert_eq!(world.on_the_remote().len(), 3, "a list deletes nothing");

    let deleted = world.asked(true);
    let shown = serde_json::to_value(&deleted).unwrap();
    assert_eq!(shown["branches"][0]["branch"], goes.as_str());
    assert_eq!(shown["branches"][0]["deleted"], true);
    assert_eq!(shown["branches"][1]["branch"], stays.as_str());
    assert_eq!(shown["branches"][1]["deleted"], false);
    assert_eq!(shown["failed"], serde_json::Value::Null);
    assert!(deleted.human().starts_with("deleted 1 branch from origin"));
    assert_eq!(
        world.on_the_remote(),
        [elsewhere, stays],
        "only the landed branch went"
    );
}

#[test]
fn lanes_delete_landed_branches_only_in_a_factory_that_asks_for_it() {
    let world = World::new();
    world.landed("greet the world");
    let plain = Factory::new("f");
    assert!(plain.scheduled.is_empty());
    let asks = plain.deletes_landed_remote_branches_every(SignedDuration::from_hours(1));
    let [function] = asks.scheduled.as_slice() else {
        panic!("one function is scheduled");
    };
    assert_eq!(function.name, REMOTE_BRANCHES_FUNCTION);
    let Runs::Own(run) = function.run else {
        panic!("a lane runs it as any scheduled function");
    };
    let mut store = open_store(&world.state_dir(), now()).unwrap();
    let mut hand = Hand {
        store: &mut store,
        state_dir: &world.state_dir(),
        clock: &now,
        root: Some(world.dir.path().to_path_buf()),
        gh: world.gh(),
        scopes: None,
        owner_checks: Vec::new(),
        checks_by_eye: Vec::new(),
        deciding_files: None,
        issue_queues: Vec::new(),
        starts: Default::default(),
        default_branch: asks.default_branch(),
        memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
        slot_limits: Default::default(),
        runs_checks_with: None,
        offers: crate::mcp::ToolsOffered::default(),
        answer_by: None,
        guards: Vec::new(),
        owner_jobs: Vec::new(),
        default_worker: None,
        stack_gates: Vec::new(),
        out: Output::of(false),
    };
    let origin = world.dir.path().join("origin.git");
    let away = world.dir.path().join("away.git");
    std::fs::rename(&origin, &away).unwrap();
    run(&mut hand).expect_err("the round fails while the remote is away");
    std::fs::rename(&away, &origin).unwrap();
    assert_eq!(world.on_the_remote().len(), 1);
    run(&mut hand).unwrap();
    assert!(world.on_the_remote().is_empty());
}
