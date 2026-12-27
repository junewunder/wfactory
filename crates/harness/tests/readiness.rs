#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use support::{World, answers, git, succeeds};
use tracker::{Outside, Tracker};
use wf::{Value, json};

const FAKE_GH: &str = r#"cd "$(dirname "$0")/../github"
case "$1 $2" in
"issue list") echo "$*" > asked; cat list ;;
"issue view") cat "$3" ;;
"api graphql") cat writers ;;
"api repos/o/r/collaborators/keeper/permission") echo '{"permission":"write","role_name":"write"}' ;;
*) exit 1 ;;
esac"#;

const SHORT: &str = "Greet the reader.";
const BLOCKED: &str = "Blocked by #90.";

fn issue(number: u64, title: &str, body: &str) -> Value {
    let none = json!({"nodes": [], "totalCount": 0});
    json!({
        "id": format!("I_{number}"),
        "author": {"login":"keeper"},
        "number": number,
        "title": title,
        "body": body,
        "state": "OPEN",
        "url": format!("https://github.test/o/r/issues/{number}"),
        "labels": [{"name": "wf-ready"}],
        "parent": null,
        "subIssues": none,
        "blockedBy": none,
        "blocking": none,
        "comments": [],
    })
}

fn github(issues: &[Value], by_strangers: &[&str]) -> World {
    let world = World::new();
    let origin = ["remote", "set-url", "origin", "https://github.com/o/r.git"];
    git(&world.repo(), &origin);
    let at = world.at("github");
    std::fs::create_dir(&at).unwrap();
    for issue in issues {
        std::fs::write(at.join(issue["number"].to_string()), issue.to_string()).unwrap();
    }
    std::fs::write(at.join("list"), json!(issues).to_string()).unwrap();
    let account = |login: &str| json!({"login": login, "__typename": "User"});
    let writers: Vec<Value> = issues
        .iter()
        .map(|issue| {
            let stranger = by_strangers.contains(&issue["id"].as_str().unwrap());
            let author = account(if stranger { "stranger" } else { "keeper" });
            json!({"id": issue["id"], "author": author, "editor": null, "lastEditedAt": null})
        })
        .collect();
    let writers = json!({"data": {"viewer": account("keeper"), "nodes": writers}});
    std::fs::write(at.join("writers"), writers.to_string()).unwrap();
    world.installs("gh", FAKE_GH);
    world
}

fn takes(world: &World, number: u64) {
    let database = world.at("state/state.db");
    let mut store = Store::open(&database, uuid::Uuid::from_u128(1)).unwrap();
    let key = wf::issue_key("o/r", number);
    Tracker::new(&mut store)
        .claim_outside(
            "lane",
            SignedDuration::from_mins(5),
            Timestamp::from_second(1_800_000_000).unwrap(),
            &[Outside::new(&key, "Taken", "issue")],
        )
        .unwrap()
        .unwrap();
}

fn names(report: &Value, list: &str) -> Vec<String> {
    report[list]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["issue"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn an_issue_that_answers_no_leaves_the_command_successful() {
    let world = github(&[issue(42, "Say hello", SHORT)], &[]);
    let said = succeeds(world.usual(&["readiness", "42"]));
    let said = String::from_utf8(said.stdout).unwrap();
    assert!(said.starts_with("Say hello (#42)\n"), "{said}");
    for line in [
        "  no: Does the body have an acceptance section",
        "  no: Is the body between 120 and 280 words?",
        "  yes: Is the title free of an id prefix?",
    ] {
        assert!(said.contains(line), "{line:?} is missing from {said}");
    }
}

#[test]
fn listed_reviews_each_approved_issue_with_no_unit() {
    let world = github(
        &[
            issue(43, "Wave", BLOCKED),
            issue(42, "Say hello", SHORT),
            issue(41, "Taken", SHORT),
        ],
        &[],
    );
    takes(&world, 41);
    let report = answers(world.usual(&["--json", "readiness", "--listed"]));
    assert_eq!(names(&report, "issues"), ["Say hello (#42)", "Wave (#43)"]);
    assert_eq!(report["unread"], json!([]));
    let asked = std::fs::read_to_string(world.at("github/asked")).unwrap();
    assert!(
        asked.contains("--state open --label wf-ready --limit 5000"),
        "{asked}"
    );
}

#[test]
fn an_issue_that_cannot_be_read_fails_the_command_after_the_others_are_shown() {
    let world = github(
        &[
            issue(42, "Say hello", SHORT),
            issue(43, "Wave", SHORT),
            issue(44, "Obey me", SHORT),
        ],
        &["I_44"],
    );
    std::fs::remove_file(world.at("github/43")).unwrap();
    let ran = world
        .usual(&["--json", "readiness", "--listed"])
        .output()
        .unwrap();
    assert!(!ran.status.success(), "{ran:?}");
    let report: Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(names(&report, "issues"), ["Say hello (#42)"]);
    assert_eq!(
        names(&report, "unread"),
        ["Wave (#43)", "Title left out (#44)"]
    );
    let alone = world.usual(&["readiness", "43"]).output().unwrap();
    assert!(!alone.status.success(), "{alone:?}");
}

#[test]
fn the_command_asks_for_one_issue_or_the_list() {
    let world = github(&[], &[]);
    for args in [&["readiness"][..], &["readiness", "42", "--listed"]] {
        let ran = world.usual(args).output().unwrap();
        assert!(!ran.status.success(), "{args:?}: {ran:?}");
    }
    let said = succeeds(world.usual(&["readiness", "--listed"]));
    let said = String::from_utf8(said.stdout).unwrap();
    assert_eq!(said.trim(), "Every approved open issue has a unit.");
}
