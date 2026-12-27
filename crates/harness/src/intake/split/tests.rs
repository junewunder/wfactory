#![allow(clippy::unwrap_used)]

use wf::{Value, json};

use super::{CheckedSplit, Split};
use crate::intake::Assignment;

const URL: &str = "https://github.test/o/r/issues/42";
const BODY: &str = "Readers leave before the page greets them.\r\nThe greeting is\r\nalso hard to change.\n\nGreet sooner, from a file.";

pub fn assignment() -> Assignment {
    Assignment::from_gathered(
        &json!({
            "number": 42,
            "title": "Greet sooner",
            "body": BODY,
            "bodyVoice": "owner",
            "state": "OPEN",
            "url": URL,
            "labels": [],
            "parent": null,
            "subIssues": {"nodes": [], "totalCount": 0},
            "blockedBy": {"nodes": [], "totalCount": 0},
            "blocking": {"nodes": [], "totalCount": 0},
            "comments": []
        })
        .to_string(),
    )
    .unwrap()
}

pub fn two_pieces() -> Value {
    json!({
        "issue": {"repo": "o/r", "number": 42},
        "pieces": [
            {
                "key": "file",
                "title": "Read the greeting from a file",
                "reason": "The greeting is also hard to change.",
                "change": "Load the greeting at startup.",
                "doneWhen": ["A changed file changes the greeting.", "A missing file\nis named in the error."]
            },
            {
                "key": "sooner",
                "title": "Greet before the page loads",
                "reason": "Readers leave before the page greets them.\nThe greeting is",
                "change": "Send the greeting first.",
                "doneWhen": ["The greeting is the first line sent."],
                "needs": ["file"],
                "question": "Should a returning reader be greeted too?"
            }
        ]
    })
}

pub fn three_pieces_the_last_with_a_question() -> Value {
    let mut split = two_pieces();
    split["pieces"][1]["question"] = json!(null);
    let mut asks = split["pieces"][0].clone();
    asks["key"] = json!("returning");
    asks["title"] = json!("Greet a returning reader");
    asks["question"] = json!("Should a returning reader be greeted too?");
    split["pieces"].as_array_mut().unwrap().push(asks);
    split
}

pub fn check(split: Value) -> Result<CheckedSplit, String> {
    check_against(split, &assignment())
}

pub fn check_against(split: Value, assignment: &Assignment) -> Result<CheckedSplit, String> {
    serde_json::from_value::<Split>(split)
        .unwrap()
        .check(assignment)
}

fn refused(change: impl FnOnce(&mut Value)) -> String {
    let mut split = two_pieces();
    change(&mut split);
    check(split).unwrap_err()
}

fn assert_says(refusal: &str, parts: &[&str]) {
    assert_eq!(refusal.lines().count(), 1, "{refusal}");
    for part in parts {
        assert!(refusal.contains(part), "{part:?} is not in: {refusal}");
    }
}

#[test]
fn each_piece_becomes_an_issue_that_keeps_the_reason_and_links_the_split_issue() {
    let rendered = check(two_pieces()).unwrap().render();
    let [file, sooner] = rendered.as_slice() else {
        unreachable!("two pieces render as two issues: {rendered:?}");
    };
    assert_eq!(file.key, "file");
    assert_eq!(file.title, "Read the greeting from a file");
    assert_eq!(
        file.body,
        "> The greeting is also hard to change.\n\nSplit from [o/r#42](https://github.test/o/r/issues/42).\n\nLoad the greeting at startup.\n\n## Done when\n\n- A changed file changes the greeting.\n- A missing file\n  is named in the error.\n"
    );
    assert_eq!(sooner.key, "sooner");
    assert_eq!(
        sooner.body,
        "> Readers leave before the page greets them.\n> The greeting is\n\nSplit from [o/r#42](https://github.test/o/r/issues/42).\n\nSend the greeting first.\n\n## Done when\n\n- The greeting is the first line sent.\n\n## Question for the project\n\nShould a returning reader be greeted too?\n"
    );
}

#[test]
fn fewer_than_two_pieces_are_refused() {
    let one = refused(|split| {
        split["pieces"].as_array_mut().unwrap().pop();
    });
    assert_says(&one, &["`file` is the only piece", "work the issue whole"]);
    let none = refused(|split| split["pieces"] = json!([]));
    assert_says(&none, &["no pieces", "work the issue whole"]);
}

#[test]
fn a_reason_the_body_does_not_say_word_for_word_is_refused() {
    for reason in [
        "Readers leave because the page is slow.",
        "readers leave before the page greets them.",
        "eaders leave before the page",
        "Readers leave before the pag",
        " \n",
        "",
    ] {
        let refusal = refused(|split| split["pieces"][1]["reason"] = json!(reason));
        assert_says(
            &refusal,
            &["`sooner`", "word for word", "copy the sentence"],
        );
    }
}

#[test]
fn tests_split_from_the_change_they_prove_are_refused() {
    let refusal = refused(|split| {
        split["pieces"][0]["doneWhen"] = json!([]);
        split["pieces"][1] = json!({
            "key": "file-tests",
            "title": "Test the greeting file",
            "reason": "The greeting is also hard to change.",
            "change": "Test that the greeting comes from the file.",
            "doneWhen": ["A changed file changes the greeting."],
            "needs": ["file"]
        });
    });
    assert_says(
        &refusal,
        &["`file` has no `Done when` item", "merge that piece into it"],
    );
}

#[test]
fn a_piece_that_only_proves_another_is_told_to_merge_into_it() {
    let refusal = refused(|split| split["pieces"][1]["doneWhen"] = json!([]));
    assert_says(
        &refusal,
        &[
            "`sooner` has no `Done when` item",
            "merge it into that piece",
        ],
    );
}

#[test]
fn a_cycle_is_refused_by_the_pieces_on_it() {
    let refusal = refused(|split| {
        split["pieces"][0]["needs"] = json!(["sooner"]);
        let mut after = split["pieces"][0].clone();
        after["key"] = json!("after");
        after["needs"] = json!(["file"]);
        split["pieces"].as_array_mut().unwrap().insert(0, after);
    });
    assert_says(
        &refusal,
        &[
            "`file` needs `sooner` needs `file`",
            "drop one of these needs",
        ],
    );
    assert!(!refusal.contains("`after`"), "{refusal}");
    let own = refused(|split| split["pieces"][0]["needs"] = json!(["file"]));
    assert_says(&own, &["`file` needs `file`"]);
}

#[test]
fn a_split_where_every_piece_waits_for_the_owner_is_refused() {
    let one_asks = refused(|split| {
        split["pieces"][0]["question"] = json!("Which file?");
        split["pieces"][1]["question"] = json!(null);
    });
    assert_says(&one_asks, &["no piece could start", "(asking: `file`)"]);
    let both_ask = refused(|split| {
        split["pieces"][0]["question"] = json!("Which file?");
        split["pieces"][1]["needs"] = json!([]);
    });
    assert_says(
        &both_ask,
        &["(asking: `file`, `sooner`)", "ask a project approver"],
    );
}

#[test]
fn a_piece_that_cannot_be_named_or_read_is_refused() {
    for (field, value, says) in [
        ("key", json!("file"), "shares its key"),
        ("key", json!("Too Loud"), "rename it"),
        ("needs", json!(["files"]), "needs `files`"),
        ("title", json!(" "), "blank `title`"),
        ("change", json!(""), "blank `change`"),
        ("question", json!(""), "blank `question`"),
        ("doneWhen", json!(["It works.", " "]), "blank `Done when`"),
    ] {
        let named = match field {
            "key" => value.as_str().unwrap().to_owned(),
            _ => "sooner".to_owned(),
        };
        let refusal = refused(|split| split["pieces"][1][field] = value);
        assert_says(&refusal, &[&format!("piece `{named}`"), says]);
    }
}

#[test]
fn every_refusal_is_given_at_once() {
    let refusal = refused(|split| {
        split["pieces"][0]["reason"] = json!("Because.");
        split["pieces"][1]["doneWhen"] = json!([]);
    });
    assert_eq!(refusal.lines().count(), 2, "{refusal}");
}

#[test]
fn a_split_of_another_issue_is_refused() {
    let refusal = refused(|split| split["issue"]["number"] = json!(7));
    assert_says(&refusal, &["o/r#7", "o/r#42", "name the assigned issue"]);
}
