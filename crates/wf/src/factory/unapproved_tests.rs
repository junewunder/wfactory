use std::collections::BTreeSet;
use std::path::PathBuf;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::{Gh, IssueQueue, WordsFrom};
use serde_json::{Value, json};
use tracker::{NewUnit, Runs, Tracker, Up};

use super::Factory;
use super::unapproved::UnapprovedShown;
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::{DATABASE_FILE, open_store};
use crate::output::Render;

const QUEUE: IssueQueue = IssueQueue {
    repository: |_| Ok(String::from("o/r")),
    label: "ready",
    kind: "issue",
    prerequisites: None,
    holds: None,
};
const APPROVES: &str = "gh issue edit NUMBER --repo o/r --add-label ready";

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn filed(number: u64, minute: i64, labels: &[&str]) -> Value {
    json!({
        "number": number, "title": format!("issue {number}"), "body": "",
        "createdAt": at(minute).to_string(),
        "labels": {"nodes": labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()},
        "author": {"login": "keeper", "__typename": "User"}, "editor": null, "lastEditedAt": null,
        "blockedBy": {"totalCount": 0, "nodes": []}
    })
}

fn blocker(repo: &str, number: u64, state: &str) -> Value {
    json!({"number": number, "state": state, "repository": {"nameWithOwner": repo}})
}

struct Given {
    dir: tempfile::TempDir,
}

impl Given {
    fn pages(pages: &[Vec<Value>]) -> Given {
        let given = Given {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(given.state_dir()).unwrap();
        for (at, issues) in pages.iter().enumerate() {
            let next = at + 1;
            given.page(at, issues, (next < pages.len()).then_some(next));
        }
        os::write_program(
            given.dir.path().join("gh"),
            format!(
                "#!/bin/sh\ncd '{}'\necho \"$*\" >> calls\npage=0\nfor word; do case $word in after=*) page=${{word#after=}};; esac; done\ncase \"$1 $2\" in\n'api graphql') cat every_page 2>/dev/null || cat \"page-$page\";;\n'issue view') cat \"view-$3\";;\n*) echo \"asked $*\" >&2; exit 1;;\nesac\n",
                given.dir.path().display()
            ),
        )
        .unwrap();
        given
    }

    fn page(&self, at: usize, issues: &[Value], next: Option<usize>) {
        self.answers(&format!("page-{at}"), issues, next);
    }

    fn answers(&self, file: &str, issues: &[Value], next: Option<usize>) {
        let cursor = next.map(|next| next.to_string());
        let answer = json!({"data": {
            "viewer": {"login": "keeper", "__typename": "User"},
            "repository": {"issues": {
                "pageInfo": {"hasNextPage": next.is_some(), "endCursor": cursor},
                "nodes": issues
            }}
        }});
        std::fs::write(self.dir.path().join(file), answer.to_string()).unwrap();
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn store(&self) -> store::Store {
        open_store(&self.state_dir(), at(0)).unwrap()
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default()
    }

    fn factory(&self) -> Factory {
        let mut gh = Gh {
            program: self.dir.path().join("gh"),
            words_from: WordsFrom::SignedInAccount,
            ..Gh::on(lane::VirtualClock::new(at(0)))
        };
        gh.backoff.file = Some(self.dir.path().join("github.json"));
        Factory::new("f").gh(gh)
    }

    fn asked(&self, factory: &Factory, words: &[&str]) -> anyhow::Result<UnapprovedShown> {
        let cli = FactoryCli::try_parse_from(["f", "unapproved"].iter().chain(words))?;
        let FactoryCommand::Unapproved(args) = &cli.command else {
            panic!("{words:?} asks for something else");
        };
        factory.unapproved_in(self.dir.path(), args, &self.state_dir(), at(100))
    }

    fn shown(&self, words: &[&str]) -> UnapprovedShown {
        let factory = self.factory().issue_lane("issues", QUEUE);
        self.asked(&factory, words).unwrap()
    }
}

fn numbers(shown: &UnapprovedShown) -> Vec<u64> {
    let issues = shown.repositories.iter().flat_map(|of| &of.issues);
    issues.map(|issue| issue.number).collect()
}

fn line_of(shown: &UnapprovedShown, number: u64) -> String {
    let text = shown.human();
    let starts = format!("#{number} ");
    let line = text.lines().find(|line| line.starts_with(&starts));
    line.unwrap_or_else(|| panic!("#{number} is not in {text}"))
        .to_owned()
}

#[test]
fn issues_without_the_label_are_listed_newest_first_over_every_page_with_the_command_last() {
    let given = Given::pages(&[
        vec![filed(9, 90, &[]), filed(8, 80, &["ready", "bug"])],
        vec![filed(7, 70, &["bug", "proposed"]), filed(3, 30, &[])],
    ]);
    let shown = given.shown(&[]);
    assert_eq!(numbers(&shown), [9, 7, 3]);
    let text = shown.human();
    assert_eq!(text.lines().last(), Some(APPROVES));
    assert!(text.starts_with("o/r: 3 open issues without the label ready\n"));
    assert!(!text.contains("incomplete"), "{text}");
    assert!(line_of(&shown, 7).contains("bug, proposed"), "{text}");
    assert!(line_of(&shown, 9).ends_with("issue 9"), "{text}");
    assert!(
        given.calls().contains("states:OPEN"),
        "ask for open issues only: {}",
        given.calls()
    );
    let said = serde_json::to_value(&shown).unwrap();
    assert_eq!(said["repositories"][0]["approve_with"], json!([APPROVES]));
    assert_eq!(said["repositories"][0]["complete"], true);
    assert_eq!(
        said["repositories"][0]["issues"][0]["filed_at"],
        at(90).to_string()
    );
}

#[test]
fn since_tells_an_issue_filed_before_the_run_from_one_filed_after_it_and_reads_no_further() {
    let given = Given::pages(&[
        vec![filed(9, 90, &[]), filed(6, 60, &[])],
        vec![filed(5, 50, &[]), filed(4, 49, &[])],
        vec![filed(3, 30, &[])],
    ]);
    let refused = given
        .asked(
            &given.factory().issue_lane("issues", QUEUE),
            &["--since", "run"],
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("no run is open"), "{refused}");
    let one_lane = Up {
        lanes: Some(1),
        ..Up::default()
    };
    let began = at(50) + SignedDuration::from_millis(400);
    Runs::new(&mut given.store()).up(&one_lane, began).unwrap();
    let shown = given.shown(&["--since", "run"]);
    assert_eq!(
        numbers(&shown),
        [9, 6, 5],
        "GitHub names whole seconds, so one filed in the second the run began counts"
    );
    assert!(shown.repositories[0].complete);
    assert!(!given.calls().contains("after=2"), "{}", given.calls());
    let time = at(60).to_string();
    assert_eq!(numbers(&given.shown(&["--since", &time])), [9, 6]);
    assert_eq!(numbers(&given.shown(&["--since", "15m"])), [9]);
    assert_eq!(numbers(&given.shown(&[])), [9, 6, 5, 4, 3]);
}

#[test]
fn part_of_the_list_is_called_incomplete_whatever_cut_it_short() {
    let given = Given::pages(&[vec![filed(9, 90, &[])]]);
    given.page(0, &[filed(9, 90, &[])], Some(1));
    let next_page_fails = given.shown(&[]);

    given.answers("every_page", &[filed(9, 90, &["ready"])], Some(1));
    let before = given.calls().lines().count();
    let too_many = given.shown(&[]);
    let asked = given.calls().lines().count() - before;
    assert_eq!(asked, lane::ISSUE_PAGES_LIMIT as usize);

    given.answers("every_page", &[filed(9, 90, &[]), Value::Null], None);
    let one_withheld = given.shown(&[]);

    for (shown, listed, why) in [
        (&next_page_fails, vec![9], "were not read"),
        (&too_many, vec![], "at most 3000 open issues"),
        (&one_withheld, vec![9], "left out 1"),
    ] {
        assert_eq!(numbers(shown), listed);
        assert!(!shown.repositories[0].complete);
        let text = shown.human();
        let line = text.lines().find(|line| line.starts_with("incomplete"));
        assert!(line.is_some_and(|line| line.contains(why)), "{text}");
        let said = serde_json::to_value(shown).unwrap();
        assert_eq!(said["repositories"][0]["complete"], false);
        assert!(said["repositories"][0]["incomplete_because"].is_string());
    }
}

#[test]
fn a_first_page_that_cannot_be_read_is_an_error_and_not_an_empty_list() {
    let given = Given::pages(&[]);
    let factory = given.factory().issue_lane("issues", QUEUE);
    assert!(given.asked(&factory, &[]).is_err());
}

#[test]
fn only_an_open_blocker_blocks_and_one_that_cannot_be_read_is_said() {
    let mut linked = filed(9, 90, &[]);
    linked["blockedBy"] = json!({"totalCount": 3, "nodes": [
        blocker("o/r", 2, "OPEN"), blocker("o/r", 1, "CLOSED"), blocker("o/other", 5, "OPEN")
    ]});
    let mut hidden = filed(8, 80, &[]);
    hidden["blockedBy"] = json!({"totalCount": 1, "nodes": [null]});
    let mut named = filed(7, 70, &[]);
    named["body"] = json!("9 40 41 42");
    let given = Given::pages(&[vec![linked, hidden, named, filed(6, 60, &[])]]);
    for (number, state) in [(40, "OPEN"), (41, "CLOSED")] {
        let answer = json!({"state": state, "stateReason": null});
        std::fs::write(
            given.dir.path().join(format!("view-{number}")),
            answer.to_string(),
        )
        .unwrap();
    }
    let queue = IssueQueue {
        prerequisites: Some(|body| {
            let words = body.split_whitespace();
            words
                .filter_map(|word| word.parse().ok())
                .collect::<BTreeSet<u64>>()
        }),
        ..QUEUE
    };
    let factory = given.factory().issue_lane("issues", queue);
    let shown = given.asked(&factory, &[]).unwrap();
    for (number, says) in [
        (9, "blocked by #2, o/other#5  "),
        (8, "  not every blocker could be read  "),
        (7, "blocked by #9, #40; not every blocker could be read"),
        (6, "  not blocked  "),
    ] {
        let line = line_of(&shown, number);
        assert!(line.contains(says), "{line}");
    }
}

#[test]
fn a_unit_the_store_once_had_is_named_and_neither_the_store_nor_github_is_changed() {
    let given = Given::pages(&[vec![filed(9, 90, &[]), filed(8, 80, &[])]]);
    assert!(line_of(&given.shown(&[]), 9).contains("no unit yet"));
    assert!(
        !given.state_dir().join(DATABASE_FILE).exists(),
        "looking makes no store"
    );
    let mut store = given.store();
    let new = NewUnit {
        title: "issue 9",
        kind: "issue",
        ..NewUnit::default()
    };
    let key = lane::issue_key("o/r", 9);
    let mut tracker = Tracker::new(&mut store);
    let unit = tracker.ensure(&key, &new, at(91)).unwrap().id();
    tracker.drop_unit(unit, "not wanted", at(92)).unwrap();
    let contents = |store: &store::Store| -> (i64, i64) {
        let sql = store.sql().unwrap();
        let version = |pragma| sql.query_row(pragma, [], |row| row.get(0)).unwrap();
        (
            version("PRAGMA data_version"),
            version("PRAGMA user_version"),
        )
    };
    let before = contents(&store);
    let shown = given.shown(&[]);
    let had = format!("had unit {} (dropped)", unit.0);
    assert!(line_of(&shown, 9).contains(&had), "{}", shown.human());
    assert!(line_of(&shown, 8).contains("no unit yet"));
    assert_eq!(contents(&store), before, "another connection wrote");
    let calls = given.calls();
    assert!(
        calls
            .lines()
            .all(|call| call.starts_with("api graphql -f query=query ")),
        "{calls}"
    );
}

#[test]
fn a_title_another_account_wrote_is_left_out() {
    let mut strangers = filed(9, 90, &[]);
    strangers["author"]["login"] = json!("stranger");
    let given = Given::pages(&[vec![strangers, filed(8, 80, &[])]]);
    let shown = given.shown(&[]);
    assert!(line_of(&shown, 9).ends_with(lane::TITLE_LEFT_OUT));
    assert!(line_of(&shown, 8).ends_with("issue 8"));
}

#[test]
fn a_label_of_any_issue_lane_of_the_repository_approves_and_none_at_all_is_refused() {
    let given = Given::pages(&[vec![
        filed(9, 90, &["ready"]),
        filed(8, 80, &["for docs"]),
        filed(7, 70, &[]),
    ]]);
    let docs = IssueQueue {
        label: "for docs",
        ..QUEUE
    };
    let both = given
        .factory()
        .issue_lane("issues", QUEUE)
        .issue_lane("docs", docs);
    let shown = given.asked(&both, &[]).unwrap();
    assert_eq!(numbers(&shown), [7]);
    let text = shown.human();
    let commands: Vec<&str> = text.lines().rev().take(2).collect();
    assert_eq!(
        commands,
        [
            APPROVES,
            "gh issue edit NUMBER --repo o/r --add-label 'for docs'"
        ]
    );
    let refused = given.asked(&given.factory(), &[]).unwrap_err().to_string();
    assert!(refused.contains("Factory::issue_lane"), "{refused}");
}

#[test]
fn a_time_that_is_none_is_refused_with_what_since_takes() {
    let given = Given::pages(&[]);
    let refused = given
        .asked(&given.factory(), &["--since", "lately"])
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("such as 8h, or run for the open run's start"),
        "{refused}"
    );
}
