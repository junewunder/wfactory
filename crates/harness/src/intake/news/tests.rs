#![allow(clippy::unwrap_used)]

use wf::{Value, json};

use super::{changes, render};
use crate::intake::Assignment;

fn comment(number: u64, day: u64, association: &str, body: &str) -> Value {
    json!({
        "author": "keeper",
        "association": association,
        "createdAt": format!("2026-02-0{day}T04:05:06Z"),
        "edited": false,
        "body": body,
        "voice": if association == "OWNER" { "owner" } else { "someoneElse" },
        "url": format!("https://github.test/o/r/issues/42#issuecomment-{number}")
    })
}

fn blocker(number: u64, state: &str) -> Value {
    json!({
        "id": format!("I_{number}"),
        "number": number,
        "state": state,
        "title": format!("Issue {number}"),
        "url": format!("https://github.test/o/r/issues/{number}")
    })
}

fn blocked_by(blockers: &[Value]) -> Value {
    json!({"nodes": blockers, "totalCount": blockers.len()})
}

fn first() -> Value {
    json!({
        "number": 42,
        "title": "Say hello",
        "body": "Greet the reader.",
        "bodyVoice": "owner",
        "state": "OPEN",
        "url": "https://github.test/o/r/issues/42",
        "labels": ["wf-ready", "small"],
        "parent": null,
        "subIssues": blocked_by(&[]),
        "blockedBy": blocked_by(&[blocker(40, "OPEN"), blocker(41, "OPEN")]),
        "blocking": blocked_by(&[]),
        "comments": [
            comment(1, 1, "OWNER", "Keep it to hello."),
            comment(2, 2, "NONE", "Say goodbye instead."),
            comment(3, 3, "OWNER", "Use the blue banner.")
        ]
    })
}

fn with(changed: &[(&str, Value)]) -> Value {
    let mut record = first();
    for (field, value) in changed {
        record[*field] = value.clone();
    }
    record
}

fn record(value: &Value) -> Assignment {
    Assignment::from_gathered(&value.to_string()).unwrap()
}

fn rendered(earlier: &Value, later: &Value) -> Option<Value> {
    let (earlier, later) = (record(earlier), record(later));
    render(&changes(&earlier, &later).unwrap(), &[])
        .unwrap()
        .map(|text| serde_json::from_str(&text).unwrap())
}

fn news(earlier: &Value, later: &Value) -> Value {
    rendered(earlier, later).unwrap()["changedSinceFirstGathered"].clone()
}

#[test]
fn an_added_an_edited_and_a_deleted_comment_and_a_closed_blocker_are_each_reported_once() {
    let edited = comment(1, 1, "OWNER", "Keep it to hello, in French.");
    let added = comment(4, 4, "NONE", "Which French?");
    let later = with(&[
        (
            "blockedBy",
            blocked_by(&[blocker(40, "OPEN"), blocker(41, "CLOSED")]),
        ),
        (
            "comments",
            json!([
                edited,
                comment(3, 3, "OWNER", "Use the blue banner."),
                added
            ]),
        ),
    ]);
    assert_eq!(
        news(&first(), &later),
        json!([
            {
                "change": "blockerStateChanged",
                "earlierState": "OPEN",
                "blocker": blocker(41, "CLOSED")
            },
            {
                "change": "commentEdited",
                "earlierBody": "Keep it to hello.",
                "comment": edited
            },
            {"change": "commentAdded", "comment": added},
            {
                "change": "commentDeleted",
                "earlier": comment(2, 2, "NONE", "Say goodbye instead.")
            }
        ]),
        "An edit is found by its text: its comment was created before the first gathering"
    );
}

#[test]
fn a_changed_title_body_and_labels_are_reported_with_the_earlier_wording() {
    let later = with(&[
        ("title", json!("Say bonjour")),
        ("body", json!("Greet the reader in French.")),
        ("labels", json!(["french", "wf-ready"])),
    ]);
    assert_eq!(
        news(&first(), &later),
        json!([
            {"change": "titleChanged", "earlier": "Say hello", "now": "Say bonjour"},
            {
                "change": "bodyChanged",
                "earlier": "Greet the reader.",
                "now": "Greet the reader in French.",
                "voice": "owner"
            },
            {"change": "labelAdded", "label": "french"},
            {"change": "labelRemoved", "label": "small"}
        ])
    );
}

#[test]
fn a_blocker_added_reopened_or_removed_is_reported() {
    let earlier = with(&[(
        "blockedBy",
        blocked_by(&[blocker(40, "CLOSED"), blocker(41, "OPEN")]),
    )]);
    let later = with(&[(
        "blockedBy",
        blocked_by(&[blocker(39, "OPEN"), blocker(40, "OPEN")]),
    )]);
    assert_eq!(
        news(&earlier, &later),
        json!([
            {"change": "blockerAdded", "blocker": blocker(39, "OPEN")},
            {
                "change": "blockerStateChanged",
                "earlierState": "CLOSED",
                "blocker": blocker(40, "OPEN")
            },
            {"change": "blockerRemoved", "earlier": blocker(41, "OPEN")}
        ])
    );
}

#[test]
fn identical_records_yield_nothing_and_render_nothing() {
    let mut edited_before = first();
    edited_before["comments"][0]["edited"] = json!(true);
    for same in [first(), edited_before] {
        assert_eq!(changes(&record(&same), &record(&same)), Ok(Vec::new()));
        assert_eq!(rendered(&same, &same), None);
    }
}

#[test]
fn changes_follow_the_order_of_the_later_record() {
    let later = with(&[(
        "comments",
        json!([
            comment(5, 5, "OWNER", "Fifth."),
            comment(3, 3, "OWNER", "Use the red banner."),
            comment(4, 4, "OWNER", "Fourth."),
            comment(1, 1, "OWNER", "Keep it to hi."),
            comment(2, 2, "NONE", "Say goodbye instead."),
        ]),
    )]);
    let told = news(&first(), &later);
    let bodies: Vec<&str> = told
        .as_array()
        .unwrap()
        .iter()
        .map(|change| change["comment"]["body"].as_str().unwrap())
        .collect();
    assert_eq!(
        bodies,
        ["Fifth.", "Use the red banner.", "Fourth.", "Keep it to hi."]
    );
}

#[test]
fn what_is_gone_while_other_accounts_text_is_left_out_is_not_called_deleted() {
    let later = with(&[
        ("blockedBy", blocked_by(&[blocker(40, "OPEN")])),
        ("linkedIssuesLeftOut", json!(1)),
        (
            "comments",
            json!([
                comment(1, 1, "OWNER", "Keep it to hello."),
                comment(3, 3, "OWNER", "Use the blue banner.")
            ]),
        ),
        ("commentsLeftOut", json!(1)),
    ]);
    assert_eq!(
        news(&first(), &later),
        json!([
            {"change": "blockerRemovedOrLeftOut", "earlier": blocker(41, "OPEN")},
            {
                "change": "commentDeletedOrLeftOut",
                "earlier": comment(2, 2, "NONE", "Say goodbye instead.")
            }
        ])
    );
}

#[test]
fn records_of_two_issues_are_refused_by_their_links() {
    let other = with(&[("url", json!("https://github.test/o/r/issues/43"))]);
    let why = changes(&record(&first()), &record(&other)).unwrap_err();
    assert!(
        why.contains("issues/42") && why.contains("issues/43"),
        "{why}"
    );
}
