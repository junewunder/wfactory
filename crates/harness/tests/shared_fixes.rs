#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Output;

use jiff::{SignedDuration, Timestamp};
use rusqlite::params;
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
        std::fs::create_dir(world.state()).unwrap();
        git(world.dir.path(), &["init", "-q", "-b", "main", "repo"]);
        write(&world.repo(), TOOLS, SEED);
        commit(&world.repo(), "seed");
        world.main_is_fetched();
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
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
        let issue = Outside::new(title, title, "issue");
        let claim = Tracker::new(&mut self.store())
            .claim_outside("lane", SignedDuration::from_mins(5), at(LONG_AGO), &[issue])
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

    fn ran(&self, args: &[&str]) -> Output {
        wfactory()
            .args(["friction", "shared"])
            .args(args)
            .current_dir(self.repo())
            .env("WF_STATE_DIR", self.state())
            .env("WF_GITHUB_FILE", self.dir.path().join("github.json"))
            .output()
            .unwrap()
    }

    fn said(&self, args: &[&str]) -> String {
        let ran = self.ran(args);
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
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
