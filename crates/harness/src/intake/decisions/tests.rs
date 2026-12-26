#![allow(clippy::unwrap_used)]

use wf::{UnitId, Value, json};

use super::{APPROVER_SPOKE, EARLIER_PROPOSALS, NOT_THE_WORKERS};
use crate::intake::tests::{from_raw, raw_answer};
use crate::intake::{Assignment, marked};

const ISSUE: &str = "https://github.test/o/r/issues/42";
const RESERVES: &str = "Greet.\r\n\r\n## The owner's call\n\n- Hello, which I recommend.\n- A \"wave\" 👋.\n\n## Done when\n\n- It greets.  \n";
const PASSAGE: &str = "## The owner's call\n\n- Hello, which I recommend.\n- A \"wave\" 👋.";
const APPROVERS_WORDS: &str = "  Just \"hi\".\r\n\r\n> No wave \\n 👋\t\n\n";
const LONG_PROPOSAL: &str = "Wave, bow, then recover from every missed greeting automatically.";

fn comment(day: u64, login: &str, body: &str) -> Value {
    json!({
        "id": format!("IC_{day}"),
        "author": {"login": login},
        "authorAssociation": "MEMBER",
        "body": body,
        "createdAt": at(day),
        "includesCreatedEdit": false,
        "url": link(day)
    })
}

fn at(day: u64) -> String {
    format!("2026-02-{day:02}T04:05:06Z")
}

fn link(day: u64) -> String {
    format!("{ISSUE}#issuecomment-{day}")
}

fn gathered(body: &str, comments: &[Value]) -> (Assignment, String) {
    let mut answer = raw_answer(&["wf-ready"]);
    answer["body"] = json!(body);
    answer["comments"] = json!(comments);
    let record = from_raw(&answer).unwrap();
    let text = record.to_json().unwrap();
    (record, text)
}

fn section(text: &str) -> Value {
    serde_json::from_str::<Value>(text).unwrap()["reservedDecisions"].take()
}

fn assert_the_record_below_is_as_gathered(record: &Assignment, text: &str) {
    let plain = serde_json::to_string(record).unwrap();
    let below = plain.strip_prefix('{').unwrap();
    assert!(text.starts_with(r#"{"reservedDecisions":["#), "{text}");
    assert!(text.ends_with(&format!("],{below}")), "{text}");
    assert_eq!(&Assignment::from_gathered(text).unwrap(), record);
}

#[test]
fn the_approvers_later_words_stand_before_the_body_byte_for_byte() {
    let proposal = marked(LONG_PROPOSAL, UnitId(7));
    let (record, text) = gathered(
        RESERVES,
        &[
            comment(2, "keeper", &proposal),
            comment(3, "keeper", APPROVERS_WORDS),
            comment(4, "reader", "A wave is still nicer."),
        ],
    );
    assert_the_record_below_is_as_gathered(&record, &text);
    assert_eq!(record.body, RESERVES);
    assert_eq!(record.comments[0].body, proposal);
    assert_eq!(
        section(&text),
        json!([{
            "reservation": {"quote": PASSAGE, "url": ISSUE},
            "scope": format!("this issue only: {ISSUE}"),
            "state": "approverSpokeLater",
            "meaning": APPROVER_SPOKE,
            "approversLaterWords": [{"author": "keeper", "body": APPROVERS_WORDS, "url": link(3), "createdAt": at(3)}],
            "earlierProposals": {"meaning": EARLIER_PROPOSALS, "texts": [ISSUE, link(2)]}
        }])
    );
}

#[test]
fn an_unanswered_decision_names_no_choice_and_says_it_is_not_the_workers() {
    let (record, text) = gathered(
        RESERVES,
        &[
            comment(2, "reader", "I would take hello."),
            comment(3, "keeper", &marked(LONG_PROPOSAL, UnitId(7))),
        ],
    );
    assert_the_record_below_is_as_gathered(&record, &text);
    assert_eq!(
        section(&text),
        json!([{
            "reservation": {"quote": PASSAGE, "url": ISSUE},
            "scope": format!("this issue only: {ISSUE}"),
            "state": "unanswered",
            "meaning": NOT_THE_WORKERS
        }])
    );
}

#[test]
fn an_issue_that_reserves_nothing_is_written_as_before() {
    let (record, text) = gathered("Greet.", &[comment(2, "keeper", APPROVERS_WORDS)]);
    assert_eq!(text, serde_json::to_string(&record).unwrap());
    assert!(text.starts_with(r#"{"number":42,"title":"#), "{text}");
}

#[test]
fn a_proposal_is_earlier_than_the_approvers_latest_words_by_its_time_not_its_place() {
    let (_, text) = gathered(
        "Greet.",
        &[
            comment(7, "reader", "Bow too."),
            comment(6, "keeper", "Only hi."),
            comment(5, "reader", LONG_PROPOSAL),
            comment(4, "keeper", "What would a wave cost?"),
            comment(3, "reader", "Waving needs the owner."),
            comment(2, "keeper", "Keep it short."),
        ],
    );
    let decisions = section(&text);
    assert_eq!(decisions.as_array().unwrap().len(), 1);
    assert_eq!(decisions[0]["reservation"]["url"], json!(link(3)));
    assert_eq!(
        decisions[0]["approversLaterWords"],
        json!([
            {"author": "keeper", "body": "Only hi.", "url": link(6), "createdAt": at(6)},
            {"author": "keeper", "body": "What would a wave cost?", "url": link(4), "createdAt": at(4)}
        ])
    );
    assert_eq!(
        decisions[0]["earlierProposals"]["texts"],
        json!([ISSUE, link(5), link(3)])
    );
}

#[test]
fn each_reserved_decision_is_told_apart_with_its_own_later_words() {
    let (_, text) = gathered(
        "The owner decides the colour.\n\nGreet.",
        &[
            comment(2, "keeper", "Blue."),
            comment(3, "reader", "Waving needs the owner."),
        ],
    );
    let decisions = section(&text);
    let told: Vec<(&Value, &Value)> = decisions
        .as_array()
        .unwrap()
        .iter()
        .map(|it| (&it["reservation"]["quote"], &it["state"]))
        .collect();
    assert_eq!(
        told,
        [
            (
                &json!("The owner decides the colour."),
                &json!("approverSpokeLater")
            ),
            (&json!("Waving needs the owner."), &json!("unanswered")),
        ]
    );
}
