#![allow(clippy::unwrap_used)]

use wf::{Answer, QuestionId, Reply, Value, json};

use super::Plan;
use crate::intake::Assignment;
use crate::intake::tests::{from_raw, raw_answer};

const RESERVATION: &str = "## The owner's call\n\n- Hello.\n- Hi.";
const KEY: &str = "body/the-owners-call";

fn unanswered() -> Assignment {
    let mut issue = from_raw(&raw_answer(&[])).unwrap();
    issue.body = RESERVATION.to_owned();
    issue.comments.clear();
    issue
}

fn plan(choices: &[Value]) -> Plan {
    serde_json::from_value(json!({
        "approach": "Build a renderer that takes the greeting as an argument.",
        "choices": choices
    }))
    .unwrap()
}

fn pick() -> Value {
    json!({"what": "Greeting", "decision": {"pick": "Hello"}, "reservation": {"key": KEY}})
}

fn pick_citing(source: Value) -> Value {
    let mut choice = pick();
    choice["reservation"]["answeredBy"] = source;
    choice
}

fn deferred() -> Value {
    json!({"what": "Greeting", "decision": "leaveToOwner", "reservation": {"key": KEY}})
}

fn assert_refusal(why: &str) {
    for part in [
        KEY,
        RESERVATION,
        "leave it to the project",
        "plan the part that does not depend on it",
    ] {
        assert!(why.contains(part), "{part:?} missing from {why}");
    }
}

#[test]
fn promising_to_ask_the_owner_does_not_excuse_a_pick() {
    let mut plan = plan(&[pick()]);
    plan.approach = "I will ask the owner which greeting to use.".to_owned();
    let why = plan.check(&unanswered(), &[]).unwrap_err();
    assert_refusal(&why);
    assert!(why.contains("picks \"Hello\""), "{why}");
}

#[test]
fn an_unanswered_choice_must_be_listed_by_key_and_left_to_the_owner() {
    let issue = unanswered();
    let renderer = json!({"what": "Renderer", "decision": {"pick": "Plain text"}});
    let mut wrong = deferred();
    wrong["reservation"]["key"] = json!("body/another-choice");
    for choices in [vec![], vec![wrong], vec![renderer.clone()]] {
        let why = plan(&choices).check(&issue, &[]).unwrap_err();
        assert_refusal(&why);
        assert!(why.contains("omits"), "{why}");
    }
    plan(&[renderer, deferred()]).check(&issue, &[]).unwrap();
}

#[test]
fn deferring_a_choice_does_not_hide_a_pick_for_the_same_key() {
    for choices in [[deferred(), pick()], [pick(), deferred()]] {
        assert_refusal(&plan(&choices).check(&unanswered(), &[]).unwrap_err());
    }
}

#[test]
fn the_pick_must_cite_the_owners_later_comment() {
    let mut issue = from_raw(&raw_answer(&[])).unwrap();
    issue.body = RESERVATION.to_owned();
    let other = pick_citing(json!({"ownerComment": issue.comments[0].url}));
    let owner = pick_citing(json!({"ownerComment": issue.comments[1].url}));
    assert_refusal(&plan(&[pick()]).check(&issue, &[]).unwrap_err());
    assert_refusal(&plan(&[other]).check(&issue, &[]).unwrap_err());
    plan(&[owner]).check(&issue, &[]).unwrap();
}

#[test]
fn a_comment_can_come_after_one_reservation_and_before_another() {
    let mut raw = raw_answer(&[]);
    raw["body"] = json!(RESERVATION);
    raw["comments"][0]["body"] = json!("Waving needs the owner.");
    raw["comments"][0]["createdAt"] = json!("2026-02-05T04:05:06Z");
    let issue = from_raw(&raw).unwrap();
    let comment = json!({"ownerComment": issue.comments[1].url});
    let greeting = pick_citing(comment.clone());
    let wave = json!({
        "what": "Wave", "decision": {"pick": "Yes"},
        "reservation": {"key": "issuecomment-1/waving-needs-the-owner", "answeredBy": comment}
    });
    let why = plan(&[greeting, wave]).check(&issue, &[]).unwrap_err();
    assert!(why.contains("Waving needs the owner."), "{why}");
    assert!(why.contains("picks \"Yes\""), "{why}");
    assert!(!why.contains(RESERVATION), "{why}");
}

#[test]
fn a_default_taken_because_nobody_answered_settles_no_choice_reserved_for_the_owner() {
    let cited = plan(&[pick_citing(json!({"question": 7}))]);
    let by_silence = Answer {
        question: QuestionId(7),
        title: "Which greeting?".to_owned(),
        reply: Reply::Defaulted {
            option: None,
            note: "nobody answered".to_owned(),
        },
    };
    assert_refusal(&cited.check(&unanswered(), &[by_silence]).unwrap_err());
}

#[test]
fn a_pick_can_cite_an_answered_or_withdrawn_question_from_this_unit() {
    let issue = unanswered();
    let cited = plan(&[pick_citing(json!({"question": 7}))]);
    for reply in [
        Reply::Answered {
            github: None,
            option: None,
            note: "Use Hello.".to_owned(),
        },
        Reply::Withdrawn {
            note: "Either is fine.".to_owned(),
        },
    ] {
        let mut answers = [Answer {
            question: QuestionId(7),
            title: "Which greeting?".to_owned(),
            reply,
        }];
        cited.check(&issue, &answers).unwrap();
        assert_refusal(&plan(&[pick()]).check(&issue, &answers).unwrap_err());
        answers[0].question = QuestionId(8);
        assert_refusal(&cited.check(&issue, &answers).unwrap_err());
    }
}
