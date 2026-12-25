use std::path::Path;
use std::process::Command;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::{Drafts, Repo};
use test_services::MadeOnce;
use tracker::{Acting, NewUnit, Tracker, Unit, UnitId};

use crate::cli::Cli;
use crate::commands::{FactoryKnows, execute, open_store};
use crate::output::Output;

const REPORT: &str = "Greets everyone twice.";

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(lane_author())
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn lane_author() -> [&'static str; 6] {
    [
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@localhost",
        "-c",
        "commit.gpgsign=false",
    ]
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        static SEEDED: MadeOnce = MadeOnce::new();
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let at = world.dir.path();
        std::fs::create_dir(at.join("state")).unwrap();
        SEEDED
            .put_in(at, |at| {
                git(at, &["init", "-q", "--bare", "-b", "main", "origin"]);
                git(at, &["clone", "-q", "origin", "repo"]);
                World::commit_in(&at.join("repo"), "seed.txt", "seed");
            })
            .unwrap();
        world
    }

    fn repo(&self) -> std::path::PathBuf {
        self.dir.path().join("repo")
    }

    fn commit(&self, file: &str, content: &str) -> String {
        World::commit_in(&self.repo(), file, content)
    }

    fn commit_in(repo: &Path, file: &str, content: &str) -> String {
        std::fs::write(repo.join(file), content).unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", &format!("write {content}")]);
        git(repo, &["push", "-q", "origin", "HEAD:main"]);
        git(repo, &["rev-parse", "HEAD"])
    }

    fn landed(&self, title: &str, file: &str, content: &str) -> UnitId {
        self.landed_from(None, title, file, content)
    }

    fn landed_from(
        &self,
        starts_from: Option<&str>,
        title: &str,
        file: &str,
        content: &str,
    ) -> UnitId {
        let onto = git(&self.repo(), &["rev-parse", "HEAD"]);
        let commit = self.commit(file, content);
        let mut store = open_store(&self.dir.path().join("state"), now()).unwrap();
        let mut tracker = Tracker::new(&mut store);
        let new = NewUnit {
            title,
            kind: "unit",
            starts_from,
            ..NewUnit::default()
        };
        let id = tracker.add_unit(&new, now()).unwrap();
        let ttl = SignedDuration::from_mins(5);
        tracker.claim("lane-1", ttl, now()).unwrap().unwrap();
        tracker.finish(id, 1, "", now()).unwrap();
        let sql = rusqlite::Connection::open(self.dir.path().join("state/state.db")).unwrap();
        for (seq, kind, input, result) in [
            (
                0,
                "session",
                serde_json::json!({}),
                serde_json::json!({"said": "done", "commit": commit, "report": REPORT}),
            ),
            (
                1,
                "push",
                serde_json::json!({"commit": commit, "onto": onto}),
                serde_json::json!({"push": "landed", "already": false}),
            ),
        ] {
            sql.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, 1, ?2, ?3, ?4, 0)",
                rusqlite::params![id.0, seq, kind, input.to_string()],
            )
            .unwrap();
            sql.execute(
                "UPDATE effect SET result = ?1, ended_at = 0 WHERE id = last_insert_rowid()",
                [result.to_string()],
            )
            .unwrap();
        }
        id
    }

    fn undo(&self, id: UnitId, undoes_with: Option<&str>) {
        let id = id.to_string();
        let cli = Cli::try_parse_from(["wf", "tracker", "undo", &id, "--why", "too loud"]).unwrap();
        let drafts = Drafts {
            gh: lane::Gh::on(lane::VirtualClock::new(now())),
            repo: Repo::new(self.repo()),
            git_limit: lane::DEFAULT_GIT_LIMIT,
        };
        let knows = FactoryKnows {
            branch: Some("origin/main"),
            drafts: Some(&drafts),
            undoes_with,
            ..FactoryKnows::default()
        };
        let state_dir = self.dir.path().join("state");
        let out = Output::of(true);
        let exit = execute(
            &cli.command,
            &state_dir,
            &now,
            0,
            &knows,
            &Acting::default(),
            out,
        )
        .unwrap();
        assert_eq!(exit, std::process::ExitCode::SUCCESS);
    }

    fn undone_by(&self, id: UnitId) -> Option<Unit> {
        let mut store = open_store(&self.dir.path().join("state"), now()).unwrap();
        Tracker::new(&mut store).undone_by(id).unwrap()
    }

    fn units(&self) -> usize {
        let mut store = open_store(&self.dir.path().join("state"), now()).unwrap();
        Tracker::new(&mut store).list(None).unwrap().len()
    }

    fn at(&self, rev: &str) -> String {
        git(&self.repo(), &["rev-parse", rev])
    }
}

#[test]
fn a_factory_that_names_no_kind_gets_the_revert_on_its_ref_and_no_unit() {
    let world = World::new();
    let before = world.at("HEAD^{tree}");
    let id = world.landed("Greet everyone", "greeting.txt", "hello");
    world.undo(id, None);
    assert_eq!(world.units(), 1);
    assert_eq!(
        world.at(&format!("{}^{{tree}}", lane::undo_ref(id))),
        before
    );
    assert_eq!(world.at("origin/main"), world.at("HEAD"), "no branch moved");
}

#[test]
fn a_clean_undo_starts_from_the_revert_and_a_conflicting_one_from_the_branch_told_what_to_take_out()
{
    let world = World::new();
    let first = world.landed("Greet everyone", "greeting.txt", "hello");
    let second = world.landed("Greet louder", "greeting.txt", "HELLO");
    world.undo(second, Some("undo"));
    let clean = world.undone_by(second).unwrap();
    assert_eq!(clean.kind, "undo");
    assert_eq!(clean.starts_from, Some(world.at(&lane::undo_ref(second))));
    assert_eq!(
        clean.starts_from,
        Some(world.at(&lane::start_ref(clean.id)))
    );
    world.undo(first, Some("undo"));
    let by_hand = world.undone_by(first).unwrap();
    assert_eq!(by_hand.starts_from, None);
    for told in [
        "too loud",
        "\"Greet everyone\"",
        "write hello",
        REPORT,
        "The files that conflict:\n- greeting.txt",
        "unit 2 \"Greet louder\"",
    ] {
        assert!(by_hand.body.contains(told), "{told} in {}", by_hand.body);
    }
    let units = world.units();
    world.undo(first, Some("undo"));
    assert_eq!(world.units(), units, "the first undo stands");
}

#[test]
fn a_unit_that_landed_mixed_with_another_ones_work_is_undone_by_hand_and_told_what_is_unclear() {
    let world = World::new();
    let base = world.at("HEAD");
    git(&world.repo(), &["checkout", "-q", "-b", "candidate"]);
    std::fs::write(world.repo().join("lower.txt"), "lower").unwrap();
    git(&world.repo(), &["add", "-A"]);
    git(&world.repo(), &["commit", "-q", "-m", "write lower"]);
    let candidate = world.at("HEAD");
    git(&world.repo(), &["checkout", "-q", "-"]);
    let state = world.dir.path().join("state");
    let mut store = open_store(&state, now()).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let lower = tracker.add("Lower", "", "unit", now()).unwrap();
    let ttl = SignedDuration::from_mins(5);
    tracker.claim("lane-1", ttl, now()).unwrap().unwrap();
    let hand_off = tracker::HandOff {
        commit: candidate.clone(),
        base,
        checked: serde_json::json!({}),
        checks: serde_json::json!([]),
        scope: None,
    };
    tracker.hand_off(lower, 1, &hand_off, now()).unwrap();
    let upper = world.landed_from(Some(&candidate), "Upper", "upper.txt", "lower and upper");
    world.undo(upper, Some("undo"));
    let by_hand = world.undone_by(upper).unwrap();
    assert_eq!(by_hand.starts_from, None);
    for told in [
        "wf is not sure which commits are unit 2's own",
        "The commits wf is sure are its own:\n- ",
        "write lower and upper",
        "The commits wf is not sure of, and why:\n- ",
        "write lower: unit 1 recorded it",
    ] {
        assert!(by_hand.body.contains(told), "{told} in {}", by_hand.body);
    }
}

#[test]
fn undo_asks_for_a_reason() {
    for words in [
        &["wf", "tracker", "undo", "1"][..],
        &["wf", "tracker", "undo", "1", "--note", ""],
    ] {
        let refused = Cli::try_parse_from(words).unwrap_err().to_string();
        assert!(refused.contains("--note"), "{refused}");
    }
}
