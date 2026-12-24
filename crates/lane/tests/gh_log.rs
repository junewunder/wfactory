#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;

use lane::{Clock, Gh, IssueQueue, Issues, WordsFrom};
use support::{Fields, Harness};

const LONGEST_EVENT: usize = 1000;
const NODE_ID: &str = "PRRC_kwDOVfc0h88AAAABrp9gEw_and_then_some";

struct World {
    harness: Harness,
    gh: Gh,
}

impl World {
    fn new() -> World {
        let harness = Harness::new();
        let issues: Vec<_> = numbers()
            .map(|number| {
                serde_json::json!({
                    "number": number, "title": "t", "body": "b", "state": "OPEN", "url": "u",
                    "labels": [], "assignees": [], "createdAt": "2026-12-01T00:00:00Z",
                })
            })
            .collect();
        let dir = harness.dir.path();
        let issues = serde_json::to_string(&issues).unwrap();
        std::fs::write(dir.join("listed"), issues).unwrap();
        let program = dir.join("gh-that-answers");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncase \"$1 $2\" in\n'issue list') cat '{}/listed' ;;\n'api graphql') echo '{{\"data\":{{\"viewer\":{{\"login\":\"keeper\",\"__typename\":\"User\"}},\"nodes\":[]}}}}' ;;\nesac\n",
                dir.display()
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            words_from: WordsFrom::SignedInAccount,
            ..Gh::on(harness.clock.clone())
        };
        gh.backoff.file = Some(dir.join("github.json"));
        World { harness, gh }
    }

    fn logged(&self, asks: impl FnOnce(&Gh)) -> Vec<Fields> {
        let (_, log) = support::captured(|| asks(&self.gh));
        let mut events = log.named("gh.run");
        assert!(!events.is_empty(), "no call to gh was logged");
        for event in &mut events {
            event.remove("message");
            let bytes = serde_json::to_string(event).unwrap().len();
            assert!(bytes <= LONGEST_EVENT, "{bytes} bytes: {event:?}");
        }
        events
    }

    fn logged_args(&self, args: &[&str]) -> String {
        let mut events = self.logged(|gh| {
            gh.ran(self.harness.dir.path(), args).unwrap();
        });
        assert_eq!(events.len(), 1);
        events.remove(0).remove("args").unwrap()
    }
}

fn numbers() -> impl Iterator<Item = u64> {
    100_001..=100_100
}

#[test]
fn the_longest_query_is_logged_by_its_name_and_every_issue_it_asks_for() {
    let world = World::new();
    let queue = IssueQueue {
        kind: "issue",
        label: "ready",
        repository: |_| Ok(String::from("o/r")),
        prerequisites: None,
        holds: None,
    };
    let events = world.logged(|gh| {
        let issues = Issues::new(gh, world.harness.dir.path(), "o/r");
        let now = world.harness.clock.now();
        assert!(queue.listing(&issues, &world.harness.store(), now).is_err());
    });
    let asked: Vec<_> = events
        .iter()
        .filter(|event| event["args"].starts_with("api graphql"))
        .collect();
    assert_eq!(asked.len(), 1, "{events:?}");
    let args = &asked[0]["args"];
    let after = args
        .strip_prefix("api graphql -f query=IssueRecords (")
        .unwrap_or_else(|| panic!("{args}"));
    let (bytes, variables) = after.split_once(" bytes) ").unwrap();
    assert!(bytes.parse::<usize>().unwrap() > 30_000, "{args}");
    assert!(variables.starts_with("-f owner=o -f name=r"), "{args}");
    let every_issue: Vec<String> = numbers().map(|number| number.to_string()).collect();
    assert_eq!(
        asked[0]["about"],
        format!("issue {}", every_issue.join(" "))
    );
}

#[test]
fn a_query_over_many_comments_says_its_pull_requests_and_how_many_ids_it_leaves_out() {
    let world = World::new();
    let ids: Vec<String> = (100..350).map(|n| format!("{NODE_ID}_{n}")).collect();
    let texts = || {
        ids.iter()
            .enumerate()
            .map(|(at, id)| (if at < 100 { 12 } else { 13 }, id.as_str()))
    };
    let dir = world.harness.dir.path();
    let events = world.logged(|gh| {
        gh.trusted_among(dir, "pr", texts()).unwrap();
    });
    let about: Vec<&str> = events.iter().map(|event| event["about"].as_str()).collect();
    assert_eq!(about, ["pr 12", "pr 13", "pr 13"]);
    for event in &events {
        let args = &event["args"];
        assert!(args.starts_with("api graphql -f query=Writers ("), "{args}");
        assert!(args.contains(&format!("-f ids[]={NODE_ID}_")), "{args}");
        assert!(
            args.contains(" (and ") && args.ends_with(" bytes)"),
            "{args}"
        );
        assert!(!args.contains("viewer"), "{args}");
    }
}

#[test]
fn a_query_given_after_its_variables_or_without_a_name_still_leaves_its_text_out() {
    let world = World::new();
    let variables: Vec<String> = (0..100).map(|n| format!("ids[]={NODE_ID}{n}")).collect();
    let mut args = vec!["api", "graphql"];
    args.extend(variables.iter().flat_map(|id| ["-F", id.as_str()]));
    args.extend(["-f", "query=mutation Close($ids:[ID!]!){close}"]);
    let logged = world.logged_args(&args);
    assert!(logged.contains(" query=Close (34 bytes) (and "), "{logged}");

    let unnamed = format!("{}={{viewer{{login}}}}", "query");
    let attached = format!("--raw-field={unnamed}");
    for (given, expected) in [
        (
            vec!["-f", &unnamed],
            "api graphql -f query=(no name, 15 bytes)",
        ),
        (
            vec![&attached],
            "api graphql --raw-field=query=(no name, 15 bytes)",
        ),
    ] {
        let logged = world.logged_args(&[vec!["api", "graphql"], given].concat());
        assert_eq!(logged, expected);
    }
}

#[test]
fn a_title_and_a_body_are_logged_as_their_sizes_and_the_rest_of_its_call_as_it_is() {
    let world = World::new();
    let long = "a title ".repeat(40);
    let titled = format!("title={long}");
    let cases: BTreeMap<&str, Vec<&str>> = BTreeMap::from([
        (
            "issue comment 12 --repo o/r --body (7 bytes)",
            vec![
                "issue", "comment", "12", "--repo", "o/r", "--body", "said \"x",
            ],
        ),
        (
            "issue close 12 --comment (4 bytes)",
            vec!["issue", "close", "12", "--comment", "done"],
        ),
        (
            "pr review 12 --comment --body (4 bytes)",
            vec!["pr", "review", "12", "--comment", "--body", "fine"],
        ),
        (
            "pr edit 12 --title (1 bytes) --body=(4 bytes)",
            vec!["pr", "edit", "12", "--title", "t", "--body=text"],
        ),
        (
            "api -X POST repos/o/r/issues -f title=(320 bytes) -f body=(4 bytes) -f labels[]=ready",
            vec![
                "api",
                "-X",
                "POST",
                "repos/o/r/issues",
                "-f",
                &titled,
                "-f",
                "body=a=\nb",
                "-f",
                "labels[]=ready",
            ],
        ),
        (
            "api repos/o/r/issues --raw-field=title=(5 bytes)",
            vec!["api", "repos/o/r/issues", "--raw-field=title=short"],
        ),
        (
            "pr create --title=(5 bytes) --base main",
            vec!["pr", "create", "--title=short", "--base", "main"],
        ),
    ]);
    for (expected, args) in cases {
        assert_eq!(world.logged_args(&args), expected);
    }
}

#[test]
fn a_short_command_is_logged_as_it_was() {
    let world = World::new();
    let dir = world.harness.dir.path();
    let expected = |args: &str| {
        let event = [
            ("args", args.to_owned()),
            ("code", String::from("0")),
            ("dir", dir.display().to_string()),
        ];
        BTreeMap::from(event.map(|(name, value)| (name.to_owned(), value)))
    };
    let viewed = world.logged(|gh| {
        gh.ran(dir, &["pr", "view", "12", "--json", "state"])
            .unwrap();
    });
    assert_eq!(viewed, [expected("pr view 12 --json state")]);
    let signed_in = world.logged(|gh| {
        gh.holds_sign_in(dir, "github.com", &BTreeMap::new())
            .unwrap();
    });
    assert_eq!(signed_in, [expected("auth token --hostname github.com")]);
}

#[test]
fn a_listing_status_still_shows_is_asked_for_again_before_a_lane_takes_from_it() {
    let world = World::new();
    let dir = world.harness.dir.path();
    let queue = IssueQueue {
        kind: "issue",
        label: "ready",
        repository: |_| Ok(String::from("o/r")),
        prerequisites: None,
        holds: None,
    };
    let lists_in = |asks: &dyn Fn(&Issues)| {
        let (_, log) = support::captured(|| asks(&Issues::new(&world.gh, dir, "o/r")));
        log.named("gh.run")
            .iter()
            .filter(|event| event["args"].starts_with("issue list"))
            .count()
    };
    let shows = |issues: &Issues| {
        queue
            .listed_to_show(issues, lane::HELD_ELSEWHERE_RELOOK)
            .unwrap();
    };
    let lane_lists = |issues: &Issues| {
        let now = world.harness.clock.now();
        let _ = queue.listing(issues, &world.harness.store(), now);
    };
    assert!(lists_in(&shows) > 0);
    world
        .harness
        .clock
        .advance(jiff::SignedDuration::from_mins(2));
    assert_eq!(
        lists_in(&shows),
        0,
        "status reuses a listing two minutes old"
    );
    assert!(
        lists_in(&lane_lists) > 0,
        "a lane may not take from a listing over a minute old"
    );
}
