#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use jiff::Timestamp;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const CHECK: &str = "has_notes";
const RUNS: [&str; 3] = ["sh", "-c", "cat notes.txt && grep -q two notes.txt"];
const TODAY: &str = "2026-02-01T12:00:00Z";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new(steps: &str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.root().join("plans")).unwrap();
        std::fs::create_dir(world.programs()).unwrap();
        world.github_is_down();
        world.git(&["init", "-q", "-b", "main"]);
        std::fs::write(world.root().join(".gitignore"), ".wf\n").unwrap();
        world.plan(steps);
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn programs(&self) -> PathBuf {
        self.dir.path().join("programs")
    }

    fn plan(&self, steps: &str) {
        let text = format!("goal = \"The lamp can be dimmed\"\n{steps}");
        std::fs::write(self.root().join("plans/lamp.toml"), text).unwrap();
    }

    fn gh(&self, script: &str) {
        os::write_program(self.programs().join("gh"), format!("#!/bin/sh\n{script}\n")).unwrap();
    }

    fn github_is_down(&self) {
        self.gh("echo 'error connecting to api.github.com' >&2; exit 1");
    }

    fn github_answers(&self, answers: &[(u64, Value)]) {
        let cases: Vec<String> = answers
            .iter()
            .map(|(number, answer)| format!("*/issues/{number}) echo '{answer}';;"))
            .collect();
        self.gh(&format!(
            "case \"$*\" in\n{}\n*) echo 'gh: Not Found (HTTP 404)' >&2; exit 1;;\nesac",
            cases.join("\n")
        ));
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn lands(&self, notes: &str) -> String {
        std::fs::write(self.root().join("notes.txt"), notes).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", notes]);
        self.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn in_world(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        let path = std::env::var("PATH").unwrap();
        command
            .current_dir(self.root())
            .env("PATH", format!("{}:{path}", self.programs().display()))
            .env(lane::GITHUB_FILE_ENV, self.dir.path().join("github.json"))
            .env("TOOL_FACTORY_PLANS", "1");
        for name in [
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
        ] {
            command.env_remove(name);
        }
        command
    }

    fn factory(&self, args: &[&str]) -> Output {
        self.in_world(FACTORY).args(args).output().unwrap()
    }

    fn shown(&self) -> (Value, String) {
        let json = self.factory(&["--json", "plan", "show", "lamp"]);
        assert!(json.status.success(), "{json:?}");
        let human = self.factory(&["plan", "show", "lamp"]);
        (
            serde_json::from_slice(&json.stdout).unwrap(),
            String::from_utf8(human.stdout).unwrap(),
        )
    }

    fn stands(&self) -> Vec<String> {
        let steps = self.shown().0["steps"].as_array().unwrap().clone();
        steps
            .iter()
            .map(|step| step["stands"].as_str().unwrap().to_owned())
            .collect()
    }

    fn starts(&self) -> Vec<u64> {
        let steps = self.shown().0["steps"].as_array().unwrap().clone();
        steps
            .iter()
            .filter(|step| step["can_start"] == true)
            .map(|step| step["number"].as_u64().unwrap())
            .collect()
    }

    fn judged(&self, commit: &str, verdict: &str, at: Timestamp) {
        let state = self.root().join(".wf/state.db");
        if !state.exists() {
            let made = self.factory(&["plan", "show", "lamp"]);
            assert!(made.status.success(), "{made:?}");
        }
        let db = Connection::open(state).unwrap();
        db.execute(
            "INSERT OR IGNORE INTO unit (id, title, state, attempt, created_at) VALUES (1, 'a unit', 'ready', 1, 0)",
            [],
        )
        .unwrap();
        let input = json!({"name": CHECK, "command": RUNS, "commit": commit});
        db.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (1, 1, (SELECT count(*) FROM effect), 'check', ?1, 0)",
            params![input.to_string()],
        )
        .unwrap();
        db.execute(
            "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
            params![
                json!({"check": CHECK, "verdict": verdict}).to_string(),
                at.as_millisecond(),
                db.last_insert_rowid()
            ],
        )
        .unwrap();
    }
}

fn days_ago(days: i64) -> Timestamp {
    let today: Timestamp = TODAY.parse().unwrap();
    Timestamp::from_millisecond(today.as_millisecond() - days * DAY_MS).unwrap()
}

fn on(commit: &str, at: Timestamp) -> String {
    format!("{}, judged at {at}", &commit[..12])
}

#[test]
fn a_step_whose_check_passed_last_week_and_fails_at_the_tip_is_not_done_since_it_broke() {
    let world = World::new("[[step]]\ntitle = \"Dim it\"\ndone_when = { check = \"has_notes\" }\n");
    let passed = world.lands("one two");
    let passed_at = days_ago(7);
    world.judged(&passed, "pass", passed_at);
    let plan = std::fs::read(world.root().join("plans/lamp.toml")).unwrap();
    assert_eq!(world.stands(), ["done"]);

    let broke = world.lands("one");
    let broke_at = days_ago(3);
    world.judged(&broke, "fail", broke_at);
    world.lands("one, unjudged");
    let tip = world.lands("one, still");
    world.judged(&tip, "fail", days_ago(0));
    let (json, human) = world.shown();
    let step = &json["steps"][0];
    assert_eq!(step["stands"], "not_done", "{human}");
    assert_eq!(step["can_start"], true);
    assert_eq!(step["since"], json!(broke_at));
    assert_eq!(
        step["why"],
        format!(
            "has_notes fails since {}; it last passed on {}",
            on(&broke, broke_at),
            on(&passed, passed_at)
        )
    );
    assert!(human.contains("1. Dim it: not done\n"), "{human}");

    let mended = world.lands("two again");
    world.judged(&mended, "pass", days_ago(0));
    assert_eq!(world.stands(), ["done"]);
    assert_eq!(
        std::fs::read(world.root().join("plans/lamp.toml")).unwrap(),
        plan
    );
}

#[test]
fn a_failure_on_a_branch_that_was_merged_later_does_not_date_the_step() {
    let world = World::new("[[step]]\ntitle = \"Dim it\"\ndone_when = { check = \"has_notes\" }\n");
    let passed = world.lands("one two");
    world.judged(&passed, "pass", days_ago(7));
    world.git(&["checkout", "-q", "-b", "work"]);
    std::fs::write(world.root().join("other.txt"), "other").unwrap();
    world.git(&["add", "-A"]);
    world.git(&["commit", "-q", "-m", "work"]);
    let on_the_branch = world.git(&["rev-parse", "HEAD"]);
    world.judged(&on_the_branch, "fail", days_ago(5));
    world.git(&["checkout", "-q", "main"]);
    world.lands("two, on main");
    world.git(&["merge", "-q", "--no-ff", "-m", "merge", "work"]);
    let tip = world.lands("one");
    let at = days_ago(1);
    world.judged(&tip, "fail", at);
    let why = world.shown().0["steps"][0]["why"].clone();
    assert!(
        why.as_str().unwrap().starts_with(&format!(
            "has_notes fails since {}; it last passed on {}",
            on(&tip, at),
            &passed[..12]
        )),
        "{why}"
    );
}

#[test]
fn a_check_that_never_ran_at_the_tip_is_not_checked_and_the_command_shown_runs_it() {
    let world = World::new(
        "[[step]]\ntitle = \"Dim it\"\ndone_when = { check = \"has_notes\" }\n[[step]]\ntitle = \"Sell it\"\nneeds = [\"Dim it\"]\nby_hand = {}\n",
    );
    let before = world.lands("one two");
    let at = days_ago(7);
    world.judged(&before, "pass", at);
    let tip = world.lands("two and three");
    let (json, human) = world.shown();
    let step = &json["steps"][0];
    assert_eq!(step["stands"], "not_checked");
    assert_eq!(
        step["why"],
        format!(
            "has_notes has no verdict on {}; its last verdict is a pass on {}",
            &tip[..12],
            on(&before, at)
        )
    );
    let run = step["run"].as_str().unwrap();
    assert!(human.contains(&format!("run: {run}\n")), "{human}");
    assert!(human.contains("It waits for step 1."), "{human}");
    assert_eq!(world.starts(), [0; 0]);

    let ran = world.in_world("sh").args(["-c", run]).output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(world.stands(), ["done", "not_done"]);
    assert_eq!(world.starts(), [2]);
}

#[test]
fn when_github_does_not_answer_its_steps_are_not_known_and_what_needs_them_is_not_offered() {
    let steps = |last: &str| {
        format!(
            "[[step]]\ntitle = \"a\"\ndone_when = {{ closed = 1 }}
[[step]]\ntitle = \"b\"\ndone_when = {{ merged = 2 }}
[[step]]\ntitle = \"c\"\nneeds = [\"b\"]\ndone_when = {{ path = \"lamp.txt\" }}
[[step]]\ntitle = \"d\"\n{last}\n"
        )
    };
    let world = World::new(&steps("by_hand = {}"));
    world.lands("one");
    assert_eq!(
        world.stands(),
        ["not_known", "not_known", "not_done", "not_done"]
    );
    assert_eq!(world.starts(), [4]);
    let human = world.shown().1;
    assert!(
        human.contains("1. a: not known\n   GitHub did not say how #1 stands: ")
            && human
                .contains("3. c: not done\n   lamp.txt does not exist.\n   It waits for step 2."),
        "{human}"
    );

    let merged = json!({"state": "closed", "pull_request": {"merged_at": "2026-01-02T03:04:05Z"}});
    let dropped = json!({"state": "closed", "pull_request": {"merged_at": null}});
    let open = json!({"state": "open"});
    world.github_answers(&[(1, open.clone()), (2, dropped)]);
    assert_eq!(world.stands()[..2], ["not_done", "not_done"]);
    assert_eq!(world.starts(), [1, 2, 4]);
    assert!(
        world
            .shown()
            .1
            .contains("#2 was closed without being merged")
    );
    world.github_answers(&[(1, open.clone()), (2, open)]);
    assert!(
        world
            .shown()
            .1
            .contains("#2 is an issue, which is never merged")
    );
    world.github_answers(&[(2, merged)]);
    assert_eq!(world.stands()[..2], ["not_known", "done"]);
    assert_eq!(world.starts(), [3, 4]);

    world.plan(&steps("by_hand = { who = \"ada\", when = 2026-01-31 }"));
    let human = world.shown().1;
    assert!(
        human.contains("4. d: done\n   ada said so on 2026-01-31."),
        "{human}"
    );
}

#[test]
fn a_path_counts_once_it_is_on_the_default_branch_and_no_longer_once_it_is_gone() {
    let world = World::new("[[step]]\ntitle = \"a\"\ndone_when = { path = \"src/lamp\" }\n");
    world.lands("one");
    let lamp: &Path = &world.root().join("src/lamp");
    std::fs::create_dir_all(lamp).unwrap();
    std::fs::write(lamp.join("dim.txt"), "dim").unwrap();
    assert_eq!(world.stands(), ["not_done"]);
    world.lands("two");
    assert_eq!(world.stands(), ["done"]);
    assert!(world.shown().1.ends_with("Every step is done.\n"));
    std::fs::remove_dir_all(lamp).unwrap();
    world.lands("three");
    assert_eq!(world.stands(), ["not_done"]);
}

#[test]
fn plan_check_names_the_mistakes_of_each_file_and_show_refuses_such_a_plan() {
    let world = World::new("[[step]]\ntitle = \"a\"\n");
    world.lands("one");
    std::fs::write(
        world.root().join("plans/good.toml"),
        "goal = \"g\"\n[[step]]\ntitle = \"a\"\nby_hand = {}\n",
    )
    .unwrap();
    let said = |args: &[&str]| {
        let ran = world.factory(args);
        let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
        (ran.status.code(), text(ran.stdout), text(ran.stderr))
    };
    let mistake = "plans/lamp.toml: step 1, \"a\": nothing says when it is done";
    let (code, out, _) = said(&["plan", "check"]);
    assert_eq!(code, Some(1));
    assert!(
        out.starts_with("plans/good.toml: no mistakes\n") && out.contains(mistake),
        "{out}"
    );
    assert_eq!(said(&["plan", "check", "good"]).0, Some(0));
    let (code, _, error) = said(&["plan", "show", "lamp"]);
    assert_eq!(code, Some(1));
    assert!(error.contains(mistake), "{error}");
    let (code, _, error) = said(&["plan", "show", "lump"]);
    assert_eq!(code, Some(1));
    assert!(
        error.contains("there is no plans/lump.toml: the plans are good, lamp"),
        "{error}"
    );
    assert_eq!(said(&["plan", "check", "../lamp"]).0, Some(1));
}
