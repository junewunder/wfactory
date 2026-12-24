#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, params};
use store::Store;
use support::{git, wfactory};
use tracker::{Claim, HandOff, Outside, Tracker};
use wf::{Value, json};

const TOOLS: &str = "src/tools.rs";
const SEED: &str = "pub const VERSION: u32 = 40;\n\npub fn old() {}\n";
const HELPER: &str = "pub fn wait_for(path: &Path) {
    while !path.exists() {
        pause();
    }
}
";
const LOOK: [&str; 3] = ["schedule", "run", "shared-fixes"];
const LONG_AGO: i64 = 1_000_000_000;
const NOT_LONG_AGO: i64 = 4_000_000_000;

struct World {
    dir: tempfile::TempDir,
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn commit(tree: &Path, message: &str) -> String {
    git(tree, &["add", "-A"]);
    git(tree, &["commit", "-q", "-m", message]);
    git(tree, &["rev-parse", "HEAD"])
}

fn write(tree: &Path, file: &str, text: &str) {
    let path = tree.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        git(world.dir.path(), &["init", "-q", "-b", "main", "repo"]);
        std::fs::create_dir(world.state()).unwrap();
        let ignored = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.gitignore");
        std::fs::copy(ignored, world.repo().join(".gitignore")).unwrap();
        write(&world.repo(), TOOLS, SEED);
        commit(&world.repo(), "seed");
        world.main_is_fetched();
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn state(&self) -> PathBuf {
        self.repo().join(".wf")
    }

    fn main_is_fetched(&self) {
        git(
            &self.repo(),
            &["update-ref", "refs/remotes/origin/main", "main"],
        );
    }

    fn store(&self) -> Store {
        Store::open(&self.state().join("state.db"), uuid::Uuid::from_u128(1)).unwrap()
    }

    fn starts(&self, title: &str) -> (Claim, PathBuf) {
        self.starts_at(title, LONG_AGO)
    }

    fn starts_at(&self, title: &str, second: i64) -> (Claim, PathBuf) {
        let issue = Outside::new(title, title, "issue");
        let claim = Tracker::new(&mut self.store())
            .claim_outside("lane", SignedDuration::from_mins(5), at(second), &[issue])
            .unwrap()
            .unwrap();
        let tree = lane::work_tree(&self.state(), claim.unit.id, claim.attempt);
        let branch = lane::unit_branch(&self.store(), claim.unit.id).unwrap();
        let path = tree.to_str().unwrap();
        git(
            &self.repo(),
            &["worktree", "add", "-q", "-b", &branch, path, "origin/main"],
        );
        (claim, tree)
    }

    fn loses_its_tree(&self, tree: &Path) {
        git(
            &self.repo(),
            &["worktree", "remove", "--force", tree.to_str().unwrap()],
        );
    }

    fn lands(&self, claim: &Claim, tree: &Path, merged: &[&str], finished: i64) -> String {
        let branch = lane::unit_branch(&self.store(), claim.unit.id).unwrap();
        self.loses_its_tree(tree);
        let mut merge = vec!["merge", "-q"];
        merge.extend(merged);
        merge.push(&branch);
        git(&self.repo(), &merge);
        let landed = match merged.contains(&"--squash") {
            true => commit(&self.repo(), "squashed"),
            false => git(&self.repo(), &["rev-parse", "HEAD"]),
        };
        self.main_is_fetched();
        git(&self.repo(), &["branch", "-q", "-D", &branch]);
        self.landed_as(claim, &landed, finished);
        landed
    }

    fn landed_as(&self, claim: &Claim, landed: &str, finished: i64) {
        let mut store = self.store();
        let conn = store.sql().unwrap();
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 1, ?3, ?4, 0)",
            params![
                claim.unit.id.0,
                claim.attempt,
                tracker::PULL_REQUEST_LANDED_STEP,
                json!({"number": 7, "commit": landed}).to_string()
            ],
        )
        .unwrap();
        conn.execute(
            "UPDATE effect SET result = 'null', ended_at = 1 WHERE unit = ?1",
            [claim.unit.id.0],
        )
        .unwrap();
        Tracker::new(&mut store)
            .finish(claim.unit.id, claim.attempt, "landed", at(finished))
            .unwrap();
    }

    fn wf(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("WF_STATE_DIR", self.state())
            .env("WF_GITHUB_FILE", self.dir.path().join("github.json"));
        command
    }

    fn says(&self, args: &[&str]) -> String {
        let ran = self.wf(args).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn said(&self, args: &[&str]) -> String {
        self.says(&[&["friction", "shared"], args].concat())
    }

    fn looks(&self) {
        self.says(&LOOK);
    }

    fn news(&self, args: &[&str]) -> Vec<Value> {
        let said = self.says(&[&["friction", "news", "--json"], args].concat());
        let news: Value = serde_json::from_str(&said).unwrap();
        news["seen"].as_array().unwrap().clone()
    }

    fn first_seen_events(&self) -> Vec<Value> {
        Connection::open(wf::log_path(&self.state()))
            .unwrap()
            .prepare("SELECT fields FROM event WHERE name = 'friction.first_seen' ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|fields| serde_json::from_str(&fields.unwrap()).unwrap())
            .collect()
    }

    fn git_commands_of(&self, args: &[&str]) -> usize {
        let trace = self.dir.path().join("git-trace");
        let ran = self.wf(args).env("GIT_TRACE", &trace).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        let traced = std::fs::read_to_string(&trace).unwrap_or_default();
        let _ = std::fs::remove_file(&trace);
        traced.matches("trace: built-in: git ").count()
    }

    fn report(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.said(&[args, &["--json"]].concat())).unwrap()
    }

    fn sharers(&self, args: &[&str]) -> Vec<Vec<String>> {
        self.report(args)["shared"]
            .as_array()
            .unwrap()
            .iter()
            .map(|fix| {
                let units = fix["units"].as_array().unwrap().iter();
                units
                    .map(|unit| unit["title"].as_str().unwrap().to_owned())
                    .collect()
            })
            .collect()
    }
}

fn titles(units: &Value) -> Vec<&str> {
    let units = units.as_array().unwrap().iter();
    units.map(|unit| unit["title"].as_str().unwrap()).collect()
}

fn with_helper(own: &str) -> String {
    format!("{SEED}\n{HELPER}\npub fn {own}() {{}}\n")
}

#[test]
fn a_helper_three_units_each_add_is_one_record_that_names_them_and_nothing_is_written() {
    let world = World::new();
    let (committed, tree) = world.starts("Speed up the build");
    write(&tree, TOOLS, &with_helper("speed"));
    commit(&tree, "speed");
    let (uncommitted, dirty) = world.starts("Trim the log");
    write(&dirty, TOOLS, &with_helper("trim"));
    write(&dirty, "src/new.rs", HELPER);
    let (ready, tree) = world.starts("Fix the login");
    write(&tree, TOOLS, &with_helper("login"));
    write(&tree, "src/new.rs", HELPER);
    let handed = HandOff {
        commit: commit(&tree, "login"),
        base: git(&world.repo(), &["rev-parse", "main"]),
        checked: json!({}),
        checks: json!([]),
        scope: None,
    };
    world.loses_its_tree(&tree);
    Tracker::new(&mut world.store())
        .hand_off(ready.unit.id, ready.attempt, &handed, at(LONG_AGO))
        .unwrap();

    let index = git(&dirty, &["rev-parse", "--absolute-git-dir"]);
    let stands = || {
        (
            git(&world.repo(), &["for-each-ref"]),
            git(&world.repo(), &["count-objects", "-v"]),
            std::fs::read(Path::new(&index).join("index")).unwrap(),
            std::fs::read_to_string(dirty.join(TOOLS)).unwrap(),
        )
    };
    let before = stands();
    let report = world.report(&[]);
    let said = world.said(&[]);
    assert_eq!(stands(), before);

    let named = |claim: &Claim| json!({"title": claim.unit.title, "unit": claim.unit.id});
    let lines: Vec<&str> = HELPER.lines().collect();
    let name = &report["shared"][0]["name"];
    let in_the_new_file = &report["shared"][1]["name"];
    assert_eq!(
        report,
        json!({
            "units_compared": 3,
            "shared": [
                {
                    "title": lines[0],
                    "name": name,
                    "kind": "shared-fix",
                    "path": TOOLS,
                    "lines": lines,
                    "units": [named(&committed), named(&uncommitted), named(&ready)],
                },
                {
                    "title": lines[0],
                    "name": in_the_new_file,
                    "kind": "shared-fix",
                    "path": "src/new.rs",
                    "lines": lines,
                    "units": [named(&uncommitted), named(&ready)],
                },
            ],
            "unread": [],
        })
    );
    assert_ne!(name, in_the_new_file);
    let (one, two, three) = (committed.unit.id, uncommitted.unit.id, ready.unit.id);
    let first = format!(
        "units compared: 3

pub fn wait_for(path: &Path) {{ ({})
  file: src/tools.rs
  units: Speed up the build (unit {one}), Trim the log (unit {two}), Fix the login (unit {three})
  lines: 5
    pub fn wait_for(path: &Path) {{
        while !path.exists() {{
            pause();
        }}
    }}

",
        name.as_str().unwrap()
    );
    assert!(said.starts_with(&first), "{said}");
}

#[test]
fn a_constant_two_units_set_to_the_same_value_beside_different_blocks_is_no_record() {
    let world = World::new();
    for (title, own) in [("Add a table", "table"), ("Add an index", "index")] {
        let (_, tree) = world.starts(title);
        let own = format!(
            "pub const VERSION: u32 = 41;\n\npub fn {own}() {{\n    make(\"{own}\");\n}}\n\npub fn old() {{}}\n"
        );
        write(&tree, TOOLS, &own);
    }
    let said = world.said(&[]);
    assert_eq!(
        said.trim_end(),
        "units compared: 2\n\nno two of them add the same run of lines"
    );
}

#[test]
fn a_fix_another_unit_landed_first_still_counts_for_the_unit_that_then_merged_it() {
    for landed_by in [&["--no-ff"][..], &["--squash"]] {
        let world = World::new();
        let (first, first_tree) = world.starts("Land it first");
        write(&first_tree, TOOLS, &with_helper("first"));
        commit(&first_tree, "first");
        let (_, second_tree) = world.starts("Carry it too");
        write(&second_tree, TOOLS, &with_helper("second"));
        commit(&second_tree, "second");
        let (_, third_tree) = world.starts("Only merge it");
        write(&third_tree, "src/third.rs", "pub fn third() {}\n");
        commit(&third_tree, "third");

        world.lands(&first, &first_tree, landed_by, NOT_LONG_AGO);
        git(&third_tree, &["merge", "-q", "--no-edit", "origin/main"]);
        let both = [["Land it first", "Carry it too"]];
        assert_eq!(world.sharers(&["--since", "2h"]), both);

        let merge = ["merge", "-q", "-X", "theirs", "--no-commit", "origin/main"];
        git(&second_tree, &merge);
        assert_eq!(world.sharers(&["--since", "2h"]), both, "while it merges");
        commit(&second_tree, "merge main");
        assert_eq!(world.sharers(&["--since", "2h"]), both, "once merged");
        assert!(world.sharers(&[]).is_empty(), "only one is in flight");
    }
}

#[test]
fn a_unit_that_finished_before_the_period_or_started_from_the_fix_does_not_carry_it() {
    let world = World::new();
    let (early, early_tree) = world.starts("Land it long ago");
    write(&early_tree, TOOLS, &with_helper("early"));
    commit(&early_tree, "early");
    let (_, base_tree) = world.starts("Carry it");
    write(&base_tree, TOOLS, &with_helper("base"));
    let start = commit(&base_tree, "base");
    let (stacked, stacked_tree) = world.starts("Build on the one that carries it");
    git(&stacked_tree, &["reset", "-q", "--hard", &start]);
    let start_ref = lane::start_ref(stacked.unit.id);
    git(&world.repo(), &["update-ref", &start_ref, &start]);
    write(&stacked_tree, "src/own.rs", "pub fn own() {}\n");
    world.lands(&early, &early_tree, &["--no-ff"], LONG_AGO);
    assert!(world.sharers(&["--since", "2h"]).is_empty());
}

#[test]
fn a_landed_commit_this_checkout_lacks_is_named_with_what_to_run() {
    let world = World::new();
    let (claim, tree) = world.starts("Land it elsewhere");
    world.loses_its_tree(&tree);
    let missing = "0123456789012345678901234567890123456789";
    world.landed_as(&claim, missing, NOT_LONG_AGO);
    let said = world.said(&["--since", "2h"]);
    assert!(
        said.contains("Not compared: Land it elsewhere (unit 1)")
            && said.contains(missing)
            && said.contains("run git fetch origin"),
        "{said}"
    );
}

#[test]
fn a_shared_fix_is_logged_once_and_only_the_units_claimed_later_started_after_it() {
    let world = World::new();
    let (first, tree) = world.starts("Speed up the build");
    write(&tree, TOOLS, &with_helper("speed"));
    let (second, tree) = world.starts("Trim the log");
    write(&tree, TOOLS, &with_helper("trim"));
    let (_, early) = world.starts("Fix the login");
    world.looks();
    let events = world.first_seen_events();
    let seen = world.news(&[]);
    world.looks();
    assert_eq!(world.news(&[]), seen, "a second look changes nothing");

    let name = &world.report(&[])["shared"][0]["name"];
    let units = json!([first.unit.id, second.unit.id]).to_string();
    assert_eq!(
        events,
        [json!({"friction": name, "path": TOOLS, "units": units})]
    );
    assert_eq!(seen.len(), 1);
    assert_eq!((&seen[0]["name"], &seen[0]["path"]), (name, &json!(TOOLS)));
    let first_seen: Timestamp = seen[0]["first_seen"].as_str().unwrap().parse().unwrap();
    assert!(at(LONG_AGO) < first_seen && first_seen < at(NOT_LONG_AGO));

    write(&early, TOOLS, &with_helper("login"));
    let (_, late) = world.starts_at("Add a search", NOT_LONG_AGO);
    write(&late, TOOLS, &with_helper("search"));
    let (_, other) = world.starts_at("Do something else", NOT_LONG_AGO);
    write(&other, "src/other.rs", HELPER);
    world.looks();
    world.looks();
    assert_eq!(world.first_seen_events(), events);
    let seen = world.news(&["--since", "2h"]);
    assert_eq!(seen.len(), 1);
    let fix = &seen[0];
    assert_eq!(
        titles(&fix["units"]),
        ["Speed up the build", "Trim the log"]
    );
    assert_eq!(titles(&fix["started_after"]), ["Add a search"]);
    assert_eq!(
        titles(&fix["started_before_and_joined_later"]),
        ["Fix the login"]
    );
    let said = world.says(&["friction", "news"]);
    assert!(
        said.contains("  units then: Speed up the build (unit 1), Trim the log (unit 2)\n")
            && said.contains("  started after that: Add a search (unit 4), claimed 2096-")
            && said.contains("seen with it later: Fix the login (unit 3), claimed 2001-"),
        "{said}"
    );
}

#[test]
fn a_unit_alone_in_flight_that_adds_a_fix_seen_before_is_listed_as_started_after_it() {
    let world = World::new();
    for (title, own) in [("Speed up the build", "speed"), ("Trim the log", "trim")] {
        let (_, tree) = world.starts(title);
        write(&tree, TOOLS, &with_helper(own));
    }
    world.looks();
    for unit in [1, 2] {
        Tracker::new(&mut world.store())
            .finish(wf::UnitId(unit), 1, "done", at(LONG_AGO))
            .unwrap();
    }
    let (_, late) = world.starts_at("Add a search", NOT_LONG_AGO);
    let indented = HELPER.replace("    ", "\t").replace(";\n", ";\n\n");
    write(
        &late,
        TOOLS,
        &format!("{indented}\npub fn search() {{}}\n{SEED}"),
    );
    world.looks();
    assert_eq!(
        titles(&world.news(&[])[0]["started_after"]),
        ["Add a search"]
    );
    assert_eq!(world.first_seen_events().len(), 1);
}

#[test]
fn a_look_with_no_unit_in_flight_runs_no_git_command_and_succeeds() {
    let world = World::new();
    wf::add_unit(&world.state(), "Wait in the queue", "", "issue").unwrap();
    let without_a_look = world.git_commands_of(&["schedule", "run", "requeue-passing-faults"]);
    assert_eq!(world.git_commands_of(&LOOK), without_a_look);
    let said = world.says(&["friction", "news"]);
    assert_eq!(
        said.trim_end(),
        "no shared fix was first seen in this period"
    );
    world.starts("Speed up the build");
    assert!(world.git_commands_of(&LOOK) > without_a_look);
}

#[test]
fn what_was_seen_is_kept_where_git_does_not_track_it_and_only_the_period_is_listed() {
    let world = World::new();
    for (title, own) in [("Speed up the build", "speed"), ("Trim the log", "trim")] {
        let (_, tree) = world.starts(title);
        write(&tree, TOOLS, &with_helper(own));
    }
    world.looks();
    let kept = world.state().join("friction/sightings.json");
    let mut sightings: Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    assert_eq!(git(&world.repo(), &["status", "--porcelain"]), "");

    sightings[0]["first_seen"] = json!("2001-01-01T00:00:00Z");
    std::fs::write(&kept, sightings.to_string()).unwrap();
    assert_eq!(world.news(&["--since", "7d"]), Vec::<Value>::new());
    assert_eq!(world.news(&[]).len(), 1);

    std::fs::write(&kept, "{").unwrap();
    let ran = world.wf(&["friction", "news"]).output().unwrap();
    let why = String::from_utf8(ran.stderr).unwrap();
    assert!(
        !ran.status.success() && why.contains("sightings.json") && why.contains("move it away"),
        "{why}"
    );
}
