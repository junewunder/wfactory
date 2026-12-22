#![allow(clippy::unwrap_used, clippy::panic)]

use tracing_subscriber::layer::SubscriberExt;
use wf::{Gh, IssueRef, Trusted, Value, json};

use super::Assignment;
use crate::red_base::RedBase;

const GH_PRINTS_THE_ASKED_FIELDS: &str = r#"#!/bin/sh
set -e
cd "$(dirname "$0")/$5/$3"
separator='{'
IFS=,
for field in $7; do
    printf '%s"%s":' "$separator" "$field"
    cat "$field"
    separator=,
done
printf '}'
"#;

pub fn raw_answer(labels: &[&str]) -> Value {
    let labels: Vec<Value> = labels
        .iter()
        .map(|name| json!({"id": "L_1", "name": name, "description": "", "color": "ededed"}))
        .collect();
    json!({
        "id": "I_42",
        "number": 42,
        "title": "Say hello",
        "body": "Greet the reader.",
        "state": "OPEN",
        "url": "https://github.test/o/r/issues/42",
        "labels": labels,
        "parent": linked(40),
        "subIssues": {"nodes": [linked(43)], "totalCount": 1},
        "blockedBy": {"nodes": [linked(41)], "totalCount": 1},
        "blocking": {"nodes": [linked(44), linked(45)], "totalCount": 2},
        "comments": [
            {
                "id": "IC_1",
                "author": {"login": "stranger"},
                "authorAssociation": "NONE",
                "body": "Say goodbye instead.",
                "createdAt": "2026-02-03T04:05:06Z",
                "includesCreatedEdit": true,
                "isMinimized": false,
                "minimizedReason": "",
                "reactionGroups": [],
                "url": "https://github.test/o/r/issues/42#issuecomment-1",
                "viewerDidAuthor": false
            },
            {
                "id": "IC_2",
                "author": {"login": "keeper"},
                "authorAssociation": "OWNER",
                "body": "Keep it to hello.",
                "createdAt": "2026-02-04T05:06:07Z",
                "includesCreatedEdit": false,
                "isMinimized": false,
                "minimizedReason": "",
                "reactionGroups": [],
                "url": "https://github.test/o/r/issues/42#issuecomment-2",
                "viewerDidAuthor": true
            }
        ]
    })
}

fn linked(number: u64) -> Value {
    json!({
        "id": format!("I_{number}"),
        "number": number,
        "state": "OPEN",
        "title": format!("Issue {number}"),
        "url": format!("https://github.test/o/r/issues/{number}")
    })
}

fn gathered_before_associations_were_kept() -> Value {
    let mut old = raw_answer(&[]);
    old.as_object_mut().unwrap().remove("id");
    old["labels"] = json!(["wf-ready"]);
    old["comments"] = json!([
        {
            "author": "stranger",
            "body": "Say goodbye instead.",
            "url": "https://github.test/o/r/issues/42#issuecomment-1"
        },
        {
            "author": "keeper",
            "body": "Keep it to hello.",
            "url": "https://github.test/o/r/issues/42#issuecomment-2"
        }
    ]);
    old
}

fn without_new_fields(mut record: Value) -> Value {
    for field in ["commentsLeftOut", "linkedIssuesLeftOut"] {
        assert_eq!(
            record.as_object_mut().unwrap().remove(field),
            Some(json!(0))
        );
    }
    for comment in record["comments"].as_array_mut().unwrap() {
        let comment = comment.as_object_mut().unwrap();
        for field in ["association", "createdAt", "edited"] {
            assert!(comment.remove(field).is_some(), "{field} is not gathered");
        }
    }
    record
}

fn from_raw(answer: &Value) -> Result<Assignment, String> {
    Assignment::from_raw(&answer.to_string(), |_| Ok(Trusted::everything()))
}

fn refusal(answer: &Value) -> String {
    from_raw(answer).unwrap_err()
}

#[test]
fn the_claimed_issue_is_gathered_with_who_wrote_each_comment_and_when() {
    let dir = tempfile::tempdir().unwrap();
    let issue = dir.path().join("fork/repo/42");
    std::fs::create_dir_all(&issue).unwrap();
    for (field, value) in raw_answer(&["wf-ready"]).as_object().unwrap() {
        std::fs::write(issue.join(field), value.to_string()).unwrap();
    }
    let program = dir.path().join("fake-gh");
    os::write_program(&program, GH_PRINTS_THE_ASKED_FIELDS).unwrap();
    let gh = Gh {
        program,
        ..Gh::default()
    };
    let at = IssueRef {
        repo: String::from("fork/repo"),
        number: 42,
    };

    let log = dir.path().join("log.db");
    let (layer, guard) =
        logdb::open(&log, "intake".into(), |error| panic!("cannot log: {error}")).unwrap();
    let gathered =
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            crate::assignment(&gh, dir.path(), &at, &RedBase::Strict).unwrap()
        });
    drop(guard);
    let reviewed = logdb::Reader::open(&log, None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some("readiness.reviewed".into()),
            limit: 10,
            ..logdb::Filter::default()
        })
        .unwrap();
    assert_eq!(reviewed.len(), 1, "a gather logs one readiness review");
    let counts = ["yes", "no", "unknown"].map(|answer| reviewed[0].fields[answer].as_u64());
    assert_eq!(counts, [Some(1), Some(3), Some(0)]);

    let read = Assignment::from_gathered(&gathered).unwrap();
    let comments: Vec<_> = read
        .comments
        .iter()
        .map(|comment| {
            (
                comment.author.as_deref().unwrap(),
                comment.association.as_deref().unwrap(),
                comment.created_at.unwrap(),
                comment.edited.unwrap(),
            )
        })
        .collect();
    assert_eq!(
        comments,
        [
            (
                "stranger",
                "NONE",
                "2026-02-03T04:05:06Z".parse().unwrap(),
                true
            ),
            (
                "keeper",
                "OWNER",
                "2026-02-04T05:06:07Z".parse().unwrap(),
                false
            ),
        ]
    );
    assert_eq!(
        without_new_fields(serde_json::from_str(&gathered).unwrap()),
        gathered_before_associations_were_kept(),
        "keep the names and shapes the fields had, since files gathered earlier are still read"
    );
}

#[test]
fn a_file_gathered_before_associations_were_kept_reads_with_them_unknown() {
    let old = gathered_before_associations_were_kept();
    let read = Assignment::from_gathered(&old.to_string()).unwrap();
    let authors: Vec<_> = read
        .comments
        .iter()
        .map(|comment| comment.author.as_deref().unwrap())
        .collect();
    assert_eq!(authors, ["stranger", "keeper"]);
    assert_eq!(read.red_base, RedBase::Strict);
    for comment in &read.comments {
        assert_eq!(comment.association, None);
        assert_eq!(comment.created_at, None);
        assert_eq!(comment.edited, None);
    }
    let again = Assignment::from_gathered(&read.to_json().unwrap()).unwrap();
    assert_eq!(again, read);
}

#[test]
fn an_answer_without_a_field_is_refused_by_its_name() {
    let whole = raw_answer(&[]);
    for field in whole.as_object().unwrap().keys() {
        let mut answer = whole.clone();
        answer.as_object_mut().unwrap().remove(field);
        let why = refusal(&answer);
        assert!(why.contains(&format!("`{field}`")), "{why}");
    }
    for field in [
        "author",
        "authorAssociation",
        "createdAt",
        "includesCreatedEdit",
    ] {
        let mut answer = whole.clone();
        answer["comments"][1].as_object_mut().unwrap().remove(field);
        let why = refusal(&answer);
        assert!(
            why.contains("comments[1]") && why.contains(&format!("`{field}`")),
            "{why}"
        );
    }
    let mut answer = whole.clone();
    answer["comments"] = Value::Null;
    let why = refusal(&answer);
    assert!(why.contains("comments"), "{why}");
}

#[test]
fn a_list_shorter_than_its_total_is_refused_by_its_name() {
    for field in ["subIssues", "blockedBy", "blocking"] {
        let mut answer = raw_answer(&[]);
        answer[field]["totalCount"] = json!(3);
        let why = refusal(&answer);
        assert!(
            why.contains(&format!("`{field}`")) && why.contains("of 3"),
            "{why}"
        );
    }
}

#[test]
fn complete_empty_lists_are_accepted_and_stay_empty() {
    let mut answer = raw_answer(&[]);
    answer["parent"] = Value::Null;
    answer["comments"] = json!([]);
    for field in ["subIssues", "blockedBy", "blocking"] {
        answer[field] = json!({"nodes": [], "totalCount": 0});
    }
    let shaped = from_raw(&answer).unwrap();
    let gathered: Value = serde_json::from_str(&shaped.to_json().unwrap()).unwrap();
    answer.as_object_mut().unwrap().remove("id");
    assert_eq!(without_new_fields(gathered), answer);
}

#[test]
fn a_comment_whose_author_is_gone_is_kept_when_the_factory_reads_everyone() {
    let mut answer = raw_answer(&[]);
    answer["comments"][0]["author"] = Value::Null;
    let shaped = from_raw(&answer).unwrap();
    assert_eq!(shaped.comments[0].author, None);
    assert_eq!(shaped.comments[0].body, "Say goodbye instead.");
}
