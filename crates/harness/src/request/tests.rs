use goals::Listing;
use wf::{Timestamp, Value, json};

use super::{Attached, OWNERS_WORDS, Request, attach, command};
use crate::READY;
use crate::repo_issues::RepoIssues;
use crate::repo_issues::fake::Fake;

const REPO: &str = "o/r";
const WHY: &str = "Visitors leave before they find the door.";
const WORDS: &str = "\n  so like,  the door should be *obvious*   \n\n\n## not a section\n```sh\nopen --door  \n```\n\ttabbed, caf\u{e9}\r\nand a last line with spaces   \n\n";

impl Fake {
    fn issues<T>(&self, asks: impl FnOnce(&RepoIssues<'_>) -> T) -> T {
        asks(&RepoIssues {
            gh: &self.gh(),
            root: self.root(),
            repo: REPO,
        })
    }

    fn files_request(&self, why: &str, words: &str) -> Result<String, String> {
        let request = Request {
            title: "Make the door obvious",
            why,
            words,
        };
        self.issues(|issues| request.file(issues))
            .map(|filed| filed.named())
            .map_err(|error| format!("{error:#}"))
    }

    fn attaches(&self, issue: u64, goal: u64) -> Result<Attached, String> {
        self.issues(|issues| attach(issues, issue, goal))
            .map_err(|error| format!("{error:#}"))
    }
}

fn issue(number: u64) -> Value {
    json!({
        "id": 9000 + number,
        "node_id": format!("I_{number}"),
        "number": number,
        "title": "An issue",
        "body": "Text.",
        "labels": [],
        "by": "keeper"
    })
}

#[test]
fn a_request_is_filed_byte_for_byte_under_its_reason_and_without_a_label() {
    let fake = Fake::new();
    assert_eq!(
        fake.files_request(WHY, WORDS).unwrap(),
        "Make the door obvious (#100)"
    );
    let made = &fake.held("issues")[0];
    let body = made["body"].as_str().unwrap();
    let (_, kept) = body.split_once(&format!("{OWNERS_WORDS}\n\n")).unwrap();
    assert_eq!(
        kept, WORDS,
        "Keep the owner's words as given: trim, wrap and summarise nothing"
    );
    let listing = Listing::ask(&fake.gh(), fake.root(), REPO, 10, Timestamp::UNIX_EPOCH).unwrap();
    assert_eq!(
        listing.issues[0].reason.as_deref(),
        Some(WHY),
        "Put the reason first: a goal's reason is read from the body's first paragraph"
    );
    assert_eq!(made["labels"], json!([]));
    assert!(
        !fake.writes().concat().iter().any(|arg| arg.contains(READY)),
        "Only the owner admits work, so no call may carry {READY}"
    );
}

#[test]
fn an_empty_request_or_a_reason_that_is_not_one_paragraph_files_nothing_and_names_why() {
    let fake = Fake::new();
    for (why, words) in [
        (WHY, ""),
        (WHY, " \n\t\n"),
        ("", WORDS),
        (" \n", WORDS),
        ("One reason.\n\nAnother.", WORDS),
        ("One reason\nover two lines.", WORDS),
        ("One reason.\n", WORDS),
        ("## Why", WORDS),
    ] {
        let refused = fake.files_request(why, words).unwrap_err();
        assert!(refused.contains("--why"), "{why:?} {words:?}: {refused}");
    }
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[test]
fn the_command_names_why_when_it_is_missing_and_takes_no_request_when_it_attaches() {
    let parse = |args: &[&str]| {
        command()
            .try_get_matches_from([&["request"], args].concat())
            .map(drop)
            .map_err(|error| error.to_string())
    };
    let missing = parse(&["--title", "Door"]).unwrap_err();
    assert!(missing.contains("--why"), "{missing}");
    parse(&["--title", "Door", "--why", WHY]).unwrap();
    parse(&["--attach", "8", "--to", "3"]).unwrap();
    for wrong in [
        &["--attach", "8"][..],
        &["--to", "3", "--title", "Door", "--why", WHY],
        &["--attach", "8", "--to", "3", "--why", WHY],
    ] {
        parse(wrong).unwrap_err();
    }
}

#[test]
fn attaching_twice_adds_one_native_link() {
    let fake = Fake::new();
    fake.holds("issues", &json!([issue(3), issue(8)]));
    assert_eq!(fake.attaches(8, 3), Ok(Attached::Now));
    assert_eq!(fake.attaches(8, 3), Ok(Attached::Already));
    assert_eq!(
        fake.links_written(),
        [(
            String::from("repos/o/r/issues/3/sub_issues"),
            String::from("sub_issue_id=9008")
        )]
    );
    assert_eq!(fake.writes().len(), 1, "Attaching edits no issue");
}

#[test]
fn a_pull_request_a_missing_issue_and_the_goal_itself_are_not_attached() {
    let fake = Fake::new();
    let mut pull_request = issue(8);
    pull_request["pull_request"] = json!({"url": "https://github.test/o/r/pull/8"});
    fake.holds("issues", &json!([issue(3), pull_request]));
    for (number, why) in [(8, "pull request"), (9, "404"), (3, "itself")] {
        let refused = fake.attaches(number, 3).unwrap_err();
        assert!(refused.contains(why), "{refused}");
    }
    assert!(fake.writes().is_empty(), "{:?}", fake.writes());
}
