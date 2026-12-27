#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use support::{git, wfactory};
use tracker::{Claim, HandOff, Outside, Tracker};
use wf::{Value, json};

const FIRST_LISTING: &str = "api repos/o/r/issues?state=all&sort=updated&direction=desc&per_page=1\nissue list\napi graphql\n";
const FAKE_GH: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "$1 $2" >> calls
case "$1 $2" in
"api repos/o/r/issues?"*)
    case "$*" in
        *'If-None-Match: "first"'*) printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; echo 'gh: HTTP 304' >&2; exit 1 ;;
        *) printf 'HTTP/2.0 200 OK\r\nETag: "first"\r\n\r\n[{"updated_at":"2026-01-01T00:00:00Z"}]\n' ;;
    esac ;;
"issue list")
    page="listed-$(grep -c '^issue list' calls)"
    if [ -f "$page" ]; then cat "$page"; else cat listed; fi ;;
"api graphql") cat records ;;
*) exit 1 ;;
esac
"#;
const FILES: [&str; 5] = [
    "crates/one/src/main.rs",
    "crates/two/src/main.rs",
    "docs/guide.md",
    "src/a.rs",
    "src/b.rs",
];

struct World {
    dir: tempfile::TempDir,
}

struct Listed {
    number: u64,
    title: &'static str,
    body: &'static str,
    author: &'static str,
    pull_request: Option<(u64, &'static str)>,
}

fn listed(number: u64, title: &'static str, body: &'static str) -> Listed {
    Listed {
        number,
        title,
        body,
        author: "keeper",
        pull_request: None,
    }
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn commit(tree: &Path, message: &str) -> String {
    git(tree, &["add", "-A"]);
    git(tree, &["commit", "-q", "-m", message]);
    git(tree, &["rev-parse", "HEAD"])
}

fn edit(tree: &Path, file: &str) {
    let path = tree.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "edited\n").unwrap();
}

impl World {
    fn new(issues: &[Listed]) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for made in ["bin", "state"] {
            std::fs::create_dir(world.at(made)).unwrap();
        }
        git(&world.at(""), &["init", "-q", "-b", "main", "repo"]);
        let repo = world.repo();
        git(
            &repo,
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        for file in FILES {
            edit(&repo, file);
            std::fs::write(repo.join(file), "seed\n").unwrap();
        }
        world.moves_main("seed");

        let keeper = json!({"login": "keeper", "__typename": "User"});
        let mut records = serde_json::Map::new();
        let mut rows = Vec::new();
        for issue in issues {
            let mut row = json!({
                "number": issue.number,
                "title": issue.title,
                "body": issue.body,
                "state": "OPEN",
            });
            rows.push(row.clone());
            row["labels"] = json!({"nodes": [{"name": "wf-ready"}]});
            row["author"] = json!({"login": issue.author, "__typename": "User"});
            row["editor"] = Value::Null;
            row["lastEditedAt"] = Value::Null;
            row["blockedBy"] = json!({"totalCount": 0, "nodes": []});
            if let Some((number, branch)) = issue.pull_request {
                row["closedByPullRequestsReferences"] = json!({"nodes": [{
                    "number": number,
                    "state": "OPEN",
                    "headRefName": branch,
                    "isCrossRepository": false,
                    "repository": {"nameWithOwner": "o/r"},
                }]});
            }
            records.insert(format!("i{}", issue.number), row);
        }
        let answer = json!({"data": {"viewer": keeper, "repository": records}});
        std::fs::write(world.at("bin/listed"), json!(rows).to_string()).unwrap();
        std::fs::write(world.at("bin/records"), answer.to_string()).unwrap();
        os::write_program(world.at("bin/gh"), FAKE_GH).unwrap();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn moves_main(&self, message: &str) {
        commit(&self.repo(), message);
        git(
            &self.repo(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
    }

    fn store(&self) -> Store {
        Store::open(&self.at("state/state.db"), uuid::Uuid::from_u128(1)).unwrap()
    }

    fn claims(&self, number: u64, title: &str) -> Claim {
        let issue = Outside::new(&wf::issue_key("o/r", number), title, "issue");
        Tracker::new(&mut self.store())
            .claim_outside("lane", SignedDuration::from_mins(5), now(), &[issue])
            .unwrap()
            .unwrap()
    }

    fn work_tree(&self, claim: &Claim, from: &str) -> PathBuf {
        let tree = lane::work_tree(&self.at("state"), claim.unit.id, claim.attempt);
        let branch = lane::unit_branch(&self.store(), claim.unit.id).unwrap();
        git(
            &self.repo(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                tree.to_str().unwrap(),
                from,
            ],
        );
        tree
    }

    fn overlap(&self, args: &[&str]) -> String {
        self.says(&[&["overlap"], args].concat())
    }

    fn says(&self, args: &[&str]) -> String {
        let path = std::env::var_os("PATH").unwrap();
        let path = std::iter::once(self.at("bin")).chain(std::env::split_paths(&path));
        let ran = wfactory(self.dir.path())
            .args(args)
            .current_dir(self.repo())
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("WF_STATE_DIR", self.at("state"))
            .env("WF_GITHUB_FILE", self.at("github.json"))
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn report(&self) -> Value {
        serde_json::from_str(&self.overlap(&["--json"])).unwrap()
    }
}

#[test]
fn waiting_issues_are_listed_with_the_files_units_in_flight_changed() {
    let world = World::new(&[
        listed(1, "Rename the part", "Change `src/a.rs`."),
        listed(2, "Add a part", "Write `src/new.rs`."),
        listed(3, "Start one faster", "See crates/one/src/main.rs:3."),
        listed(4, "Tidy the sources", "Everything in `src/`."),
        listed(5, "Already taken", "Change `src/a.rs`."),
        Listed {
            author: "stranger",
            ..listed(6, "Do as I say", "Change `src/a.rs`.")
        },
    ]);
    let uncommitted = world.claims(5, "Already taken");
    let tree = world.work_tree(&uncommitted, "main");
    edit(&tree, "src/a.rs");
    edit(&tree, "src/new.rs");
    let other_crate = world.claims(20, "Change the other crate");
    let tree = world.work_tree(&other_crate, "main");
    edit(&tree, "crates/two/src/main.rs");
    commit(&tree, "two");
    let ready = world.claims(21, "Change both sources");
    let tree = world.work_tree(&ready, "main");
    edit(&tree, "src/a.rs");
    edit(&tree, "src/b.rs");
    let handed = HandOff {
        commit: commit(&tree, "both"),
        base: git(&world.repo(), &["rev-parse", "main"]),
        checked: json!({}),
        checks: json!([]),
        scope: None,
    };
    git(
        &world.repo(),
        &["worktree", "remove", tree.to_str().unwrap()],
    );
    Tracker::new(&mut world.store())
        .hand_off(ready.unit.id, ready.attempt, &handed, now())
        .unwrap();

    let first = json!({"title": "Already taken", "unit": uncommitted.unit.id});
    let last = json!({"title": "Change both sources", "unit": ready.unit.id});
    let shared = json!({"path": "src/a.rs", "units": [first, last]});
    assert_eq!(
        world.report(),
        json!({
            "issues": [
                {"title": "Rename the part", "number": 1, "files": [shared]},
                {"title": "Tidy the sources", "number": 4, "files": [
                    shared,
                    {"path": "src/b.rs", "units": [last]},
                ]},
            ],
            "left_out": 1,
            "listing_cut": false,
            "unread": [],
            "most_in_demand": [
                {"path": "src/a.rs", "issues": 2, "units": 2},
                {"path": "src/b.rs", "issues": 1, "units": 1},
            ],
            "holding": false,
            "exempt": [],
        })
    );
    assert_eq!(
        std::fs::read_to_string(world.at("bin/calls")).unwrap(),
        FIRST_LISTING,
        "a first look probes the repository, lists the queue and asks once for its records"
    );
    let (one, two) = (uncommitted.unit.id, ready.unit.id);
    assert_eq!(
        world.overlap(&[]).trim_end(),
        format!(
            "Rename the part (#1)
  - src/a.rs: Already taken (unit {one}), Change both sources (unit {two})
Tidy the sources (#4)
  - src/a.rs: Already taken (unit {one}), Change both sources (unit {two})
  - src/b.rs: Change both sources (unit {two})
Not compared: 1 issue, since another account wrote or last edited the text
Files most in demand
  - src/a.rs: 2 waiting issues, 2 units in flight
  - src/b.rs: 1 waiting issue, 1 unit in flight"
        )
    );
}

#[test]
fn only_what_the_unit_changed_counts_when_its_tree_holds_the_work_of_others() {
    let world = World::new(&[listed(1, "Touch everything", "All of src/ and docs/.")]);
    let repo = world.repo();
    git(&repo, &["switch", "-q", "-c", "earlier"]);
    edit(&repo, "docs/guide.md");
    let start = commit(&repo, "earlier work");
    git(&repo, &["switch", "-q", "main"]);
    let claim = world.claims(20, "Change the first source");
    git(
        &repo,
        &["update-ref", &lane::start_ref(claim.unit.id), &start],
    );
    let tree = world.work_tree(&claim, &start);
    edit(&tree, "src/a.rs");
    commit(&tree, "first");
    edit(&repo, "src/b.rs");
    world.moves_main("main moves on");
    let changed = || {
        let report = world.report();
        report["issues"][0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(changed(), ["src/a.rs"]);
    git(&tree, &["merge", "-q", "--no-commit", "origin/main"]);
    assert_eq!(changed(), ["src/a.rs"], "while the merge is under way");
    commit(&tree, "merge main");
    assert_eq!(changed(), ["src/a.rs"], "once the merge is committed");
}

#[test]
fn a_listing_cut_at_its_limit_of_pages_is_said_in_words() {
    let newest = u64::from(lane::ISSUE_LIST_LIMIT * lane::ISSUE_PAGES_LIMIT);
    let issues: Vec<Listed> = (1..=newest)
        .map(|number| listed(number, "Rename a part", "Change it."))
        .collect();
    let world = World::new(&issues);
    let rows: Vec<Value> = issues
        .iter()
        .zip(1..)
        .map(|(issue, second)| {
            json!({
                "number": issue.number, "title": issue.title, "state": "OPEN",
                "createdAt": now() + SignedDuration::from_secs(second),
            })
        })
        .collect();
    for (page, rows) in (1..).zip(rows.chunks(lane::ISSUE_LIST_LIMIT as usize)) {
        std::fs::write(
            world.at(&format!("bin/listed-{page}")),
            json!(rows).to_string(),
        )
        .unwrap();
    }
    let said = world.overlap(&[]);
    assert!(said.contains("stopped at its limit of 30 pages"), "{said}");
    std::fs::remove_file(world.at("bin/calls")).unwrap();
    assert_eq!(world.report()["listing_cut"], true);
    assert_eq!(
        std::fs::read_to_string(world.at("bin/calls")).unwrap(),
        FIRST_LISTING.lines().next().unwrap().to_owned() + "\n",
        "reuse the incomplete listing on a 304 without calling it complete"
    );
}

#[test]
fn nothing_shared_is_said_in_words() {
    let world = World::new(&[listed(1, "Rename the part", "Change `src/a.rs`.")]);
    let said = world.overlap(&[]);
    assert!(said.contains("No waiting issue names a file"), "{said}");
}

fn waits_of(status: &str, number: u64) -> Vec<&str> {
    let issue = format!("github:o/r#{number} ");
    status
        .lines()
        .filter(|line| line.contains(&issue))
        .filter_map(|line| Some(line.split_once(" waits on ")?.1))
        .collect()
}

#[test]
fn status_says_which_unit_and_files_a_held_issue_waits_on_only_while_holding_is_on() {
    let world = World::new(&[
        listed(1, "Rename the part", "Change `src/a.rs`."),
        listed(2, "Mend the guide", "Change `docs/guide.md`."),
    ]);
    let claim = world.claims(5, "Already taken");
    let tree = world.work_tree(&claim, "main");
    edit(&tree, "src/a.rs");
    let why = format!(
        "Already taken (unit {}), which is changing src/a.rs",
        claim.unit.id
    );
    let status = || {
        world.says(&["schedule", "run", "issue-needs"]);
        world.says(&["status"])
    };
    let off = status();
    assert!(waits_of(&off, 1).is_empty(), "{off}");

    let said = world.overlap(&["--hold", "on"]);
    assert!(said.contains("Holding is on"), "{said}");
    assert_eq!(world.report()["holding"], true);
    let on = status();
    assert_eq!(waits_of(&on, 1), [why], "{on}");
    assert!(waits_of(&on, 2).is_empty(), "{on}");

    let said = world.overlap(&["--hold", "off"]);
    assert!(said.contains("Holding is off"), "{said}");
    let off = status();
    assert!(waits_of(&off, 1).is_empty(), "{off}");
}

#[test]
fn an_issue_put_first_leads_the_order_at_once_and_an_unlisted_one_is_kept_with_a_warning() {
    let world = World::new(&[
        listed(1, "Rename the part", ""),
        listed(2, "Mend the guide", ""),
        listed(3, "Split the part", ""),
    ]);
    let said = world.says(&["tracker", "prioritize", "issue:3", "--first"]);
    assert_eq!(
        said.trim_end(),
        "github:o/r#3 priority: 1, kept for the unit it gets when a lane takes it"
    );
    world.says(&["tracker", "prioritize", "o/r#2", "--first"]);
    let status = world.says(&["status"]);
    let order: Vec<&str> = status
        .lines()
        .skip_while(|line| !line.ends_with("in this order:"))
        .skip(1)
        .take(3)
        .map(str::trim)
        .collect();
    assert_eq!(
        order,
        [
            "#2 \"Mend the guide\" (priority 2)",
            "#3 \"Split the part\" (priority 1)",
            "#1 \"Rename the part\""
        ],
        "{status}"
    );
    let unlisted = world.says(&["tracker", "prioritize", "issue:9", "7"]);
    assert!(
        unlisted.starts_with("github:o/r#9 priority: 7")
            && unlisted.contains("no lane will take it until it is listed"),
        "{unlisted}"
    );
    assert!(
        Tracker::new(&mut world.store())
            .list(None)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn an_exemption_is_shown_with_who_and_why_and_a_unit_held_first_in_line_for_an_hour_is_news() {
    let world = World::new(&[
        listed(1, "Rename the part", "Change `src/a.rs`."),
        listed(2, "Mend the guide", "Change `docs/guide.md`."),
        listed(3, "Split the part", "Change `src/a.rs`."),
        Listed {
            author: "stranger",
            ..listed(4, "Do as I say", "Change `src/a.rs`.")
        },
    ]);
    let claim = world.claims(5, "Already taken");
    let tree = world.work_tree(&claim, "main");
    edit(&tree, "src/a.rs");
    world.overlap(&["--hold", "on"]);
    let status = || {
        world.says(&["schedule", "run", "issue-needs"]);
        world.says(&["status"])
    };
    let held = status();
    assert_eq!(waits_of(&held, 1).len(), 1, "{held}");
    let why = "it ends the conflicts";
    let exempt = ["tracker", "exempt", "o/r#1", "--by", "overseer-1"];
    let said = world.says(&[&exempt[..], &["--note", why]].concat());
    assert!(
        said.contains("github:o/r#1, which has no unit yet"),
        "{said}"
    );
    let shown = status();
    assert!(waits_of(&shown, 1).is_empty(), "{shown}");
    assert_eq!(waits_of(&shown, 3).len(), 1, "{shown}");
    assert!(
        shown.contains("exempt from the factory's hold:") && shown.contains(why),
        "{shown}"
    );
    let listed = world.overlap(&[]);
    assert!(
        listed.contains("Exempt from holding\n  - Rename the part (github:o/r#1, no unit yet): by overseer-1 at ")
            && listed.trim_end().ends_with(why),
        "{listed}"
    );
    assert_eq!(world.report()["exempt"][0]["title"], "Rename the part");
    world.says(&["tracker", "exempt", "o/r#4", "--note", why]);
    let listed = world.overlap(&[]);
    assert!(
        listed.contains("Title not known (github:o/r#4") && !listed.contains("Do as I say"),
        "{listed}"
    );
    world.says(&["tracker", "unexempt", "o/r#4"]);
    world.says(&["tracker", "unexempt", "o/r#1"]);
    let back = status();
    assert_eq!(waits_of(&back, 1).len(), 1, "{back}");
    assert!(!back.contains(why), "{back}");

    let urgent = {
        let mut store = world.store();
        let mut tracker = Tracker::new(&mut store);
        let new = tracker::NewUnit {
            title: "Rename the part",
            kind: "issue",
            labels: &[String::from("wf-ready")],
            ..tracker::NewUnit::default()
        };
        let unit = tracker
            .ensure_outside(&wf::issue_key("o/r", 1), &new, now())
            .unwrap()
            .id();
        tracker.prioritize(unit, 5, now()).unwrap();
        unit
    };
    let news = || {
        world.says(&["schedule", "run", "held-watch"]);
        world.says(&["news"])
    };
    let early = news();
    assert!(!early.contains("held_long"), "{early}");
    let moved = world
        .store()
        .sql()
        .unwrap()
        .execute(
            "UPDATE transition SET at = at - 3600000 WHERE machine = 'held_watch'",
            [],
        )
        .unwrap();
    assert_eq!(moved, 1);
    let told = news();
    assert!(
        told.contains("which is changing src/a.rs")
            && told.contains(&format!("`tracker exempt {urgent} --note WHY`")),
        "{told}"
    );
    world.overlap(&["--hold", "off"]);
    let off = news();
    assert!(!off.contains("tracker exempt"), "{off}");
}

#[test]
fn another_machines_pull_request_is_named_with_its_files_and_an_unread_branch_as_unread() {
    let world = World::new(&[
        Listed {
            pull_request: Some((7, "elsewhere")),
            ..listed(5, "Taken elsewhere", "Change `src/a.rs`.")
        },
        Listed {
            pull_request: Some((8, "never-fetched")),
            ..listed(6, "Pushed just now", "Change `src/b.rs`.")
        },
        listed(1, "Rename the part", "Change `src/a.rs`."),
        listed(2, "Mend the other part", "Change `src/b.rs`."),
    ]);
    let repo = world.repo();
    git(&repo, &["switch", "-q", "-c", "work"]);
    edit(&repo, "src/a.rs");
    let head = commit(&repo, "work of the other machine");
    git(&repo, &["switch", "-q", "main"]);
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/elsewhere", &head],
    );

    let report = world.report();
    let elsewhere = json!({"title": "Taken elsewhere", "issue": 5, "pull_request": 7});
    assert_eq!(
        report["issues"],
        json!([{"title": "Rename the part", "number": 1, "files": [
            {"path": "src/a.rs", "units": [elsewhere]},
        ]}])
    );
    assert_eq!(report["unread"][0]["pull_request"], 8);
    assert_eq!(
        std::fs::read_to_string(world.at("bin/calls")).unwrap(),
        FIRST_LISTING,
        "the queue's own listing names the open pull requests"
    );
    let said = world.overlap(&[]);
    assert!(
        said.contains("Not compared: pull request #8 for Pushed just now (#6), since its changes could not be read: refs/remotes/origin/never-fetched is not in"),
        "{said}"
    );

    world.overlap(&["--hold", "on"]);
    world.says(&["schedule", "run", "issue-needs"]);
    let status = world.says(&["status"]);
    let why = "Taken elsewhere (#5), which is changing src/a.rs";
    assert_eq!(
        waits_of(&status, 1),
        [format!("pull request #7 for {why}")],
        "{status}"
    );
    assert!(waits_of(&status, 2).is_empty(), "{status}");
}
