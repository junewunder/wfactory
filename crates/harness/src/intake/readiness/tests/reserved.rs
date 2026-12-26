use wf::{Timestamp, UnitId, Value, json};

use super::{ISSUE, Reading, issue, read, reading, shaped};
use crate::intake::marked;
use crate::intake::readiness::reserved::{SinceThen, StandsIn, reserved_decisions};
use crate::intake::readiness::{Answer, Quote};
use crate::intake::tests::raw_answer;

const RESERVES: &str =
    "Greet.\n\n## The owner's call\n\n- Hello or hi.\n- A wave.\n\n## Done when\n\n- It greets.";
const PASSAGE: &str = "## The owner's call\n\n- Hello or hi.\n- A wave.";

fn comment(id: u64, login: &str, body: &str) -> Value {
    json!({
        "id": format!("IC_{id}"),
        "author": {"login": login},
        "authorAssociation": "MEMBER",
        "body": body,
        "createdAt": format!("2026-02-{id:02}T04:05:06Z"),
        "includesCreatedEdit": false,
        "url": format!("{ISSUE}#issuecomment-{id}")
    })
}

fn discussed(body: &str, comments: &[Value]) -> crate::intake::Assignment {
    let mut answer = raw_answer(&[]);
    answer["body"] = json!(body);
    answer["comments"] = json!(comments);
    shaped(&answer)
}

fn passages(body: &str) -> Vec<String> {
    reserved_decisions(&issue(body))
        .into_iter()
        .map(|decision| decision.passage)
        .collect()
}

fn keys(body: &str) -> Vec<String> {
    reserved_decisions(&issue(body))
        .into_iter()
        .map(|decision| decision.key)
        .collect()
}

#[test]
fn a_later_comment_by_an_approver_is_cited_with_who_wrote_it_and_when() {
    let record = discussed(RESERVES, &[comment(2, "keeper", "Hello.\n\nNo wave.")]);
    let decisions = reserved_decisions(&record);
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].key, "body/the-owners-call");
    assert_eq!(decisions[0].passage, PASSAGE);
    assert_eq!(decisions[0].stands_in, StandsIn::Body);
    let SinceThen::ApproverSpokeAfter(spoke) = &decisions[0].since_then else {
        unreachable!("a project approver spoke after the body");
    };
    assert_eq!(spoke, &[&record.comments[0]]);
    assert_eq!(spoke[0].author.as_deref(), Some("keeper"));
    let written: Option<Timestamp> = Some("2026-02-02T04:05:06Z".parse().unwrap());
    assert_eq!(spoke[0].created_at, written);
    assert_eq!(
        reading(&record, "unanswered-choice"),
        Reading {
            answer: Answer::Unknown,
            evidence: vec![
                Quote {
                    url: ISSUE.to_owned(),
                    text: PASSAGE.to_owned(),
                },
                Quote {
                    url: format!("{ISSUE}#issuecomment-2"),
                    text: "Hello.".to_owned(),
                },
            ],
        }
    );
}

#[test]
fn a_mark_a_reader_or_an_unknown_role_cannot_answer_for_the_project() {
    let by_the_factory = marked("Hello.", UnitId(7));
    for comments in [
        vec![],
        vec![comment(2, "keeper", &by_the_factory)],
        vec![comment(2, "reader", "Hello.")],
        vec![
            comment(2, "unknown", "Hello."),
            comment(3, "keeper", &by_the_factory),
        ],
    ] {
        let record = discussed(RESERVES, &comments);
        let decisions = reserved_decisions(&record);
        assert_eq!(decisions.len(), 1);
        assert_eq!(
            decisions[0].since_then,
            SinceThen::Unanswered,
            "{comments:?}"
        );
        assert_eq!(
            read(&record, "unanswered-choice"),
            (Answer::Yes, vec![PASSAGE.to_owned()])
        );
    }
}

#[test]
fn a_comment_by_an_approver_older_than_the_reserving_comment_does_not_count() {
    let older = comment(2, "keeper", "Hello.");
    let reserving = comment(3, "reader", "Waving needs the owner.");
    let newer = comment(4, "keeper", "Wave.");
    for comments in [
        [older.clone(), reserving.clone()],
        [reserving.clone(), older.clone()],
    ] {
        let record = discussed("Greet.", &comments);
        let decisions = reserved_decisions(&record);
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].since_then, SinceThen::Unanswered);
        assert_eq!(decisions[0].key, "issuecomment-3/waving-needs-the-owner");
        let StandsIn::Comment(stands_in) = decisions[0].stands_in else {
            unreachable!("a comment reserves it");
        };
        assert_eq!(stands_in.url, format!("{ISSUE}#issuecomment-3"));
    }
    let record = discussed("Greet.", &[older, reserving, newer]);
    assert_eq!(
        reserved_decisions(&record)[0].since_then,
        SinceThen::ApproverSpokeAfter(vec![&record.comments[2]])
    );
}

#[test]
fn comments_without_a_time_of_their_own_count_in_the_order_they_are_listed() {
    let mut record = discussed(
        "Greet.",
        &[
            comment(2, "keeper", "Hello."),
            comment(2, "reader", "Waving is the owner's call."),
            comment(2, "keeper", "Wave."),
        ],
    );
    for _ in ["at one time", "at an unknown time"] {
        assert_eq!(
            reserved_decisions(&record)[0].since_then,
            SinceThen::ApproverSpokeAfter(vec![&record.comments[2]])
        );
        for comment in &mut record.comments {
            comment.created_at = None;
        }
    }
}

#[test]
fn one_unanswered_choice_is_a_yes_that_quotes_only_it() {
    let record = discussed(
        RESERVES,
        &[
            comment(2, "keeper", "Hello."),
            comment(3, "reader", "The owner decides the colour."),
        ],
    );
    assert_eq!(reserved_decisions(&record).len(), 2);
    assert_eq!(
        read(&record, "unanswered-choice"),
        (
            Answer::Yes,
            vec!["The owner decides the colour.".to_owned()]
        )
    );
}

#[test]
fn an_answer_that_quotes_the_reserving_words_reserves_nothing_new() {
    let record = discussed(
        RESERVES,
        &[comment(
            2,
            "keeper",
            "> ## The owner's call\n> - A wave.\n\nWave.",
        )],
    );
    assert_eq!(reserved_decisions(&record).len(), 1);
    assert_eq!(read(&record, "unanswered-choice").0, Answer::Unknown);
}

#[test]
fn an_approvers_comment_after_a_reservation_speaks_to_it_and_reserves_nothing_new() {
    for answer in [
        "**Owner's decision:** Hello, no wave.",
        "The owner's choice is hello.",
        "Hello. The colour is the owner's call too.",
    ] {
        let record = discussed(RESERVES, &[comment(2, "keeper", answer)]);
        let decisions = reserved_decisions(&record);
        assert_eq!(decisions.len(), 1, "{answer}");
        assert_eq!(decisions[0].stands_in, StandsIn::Body);
        assert_eq!(
            decisions[0].since_then,
            SinceThen::ApproverSpokeAfter(vec![&record.comments[0]])
        );
        assert_eq!(
            read(&record, "unanswered-choice"),
            (Answer::Unknown, vec![PASSAGE.to_owned(), answer.to_owned()])
        );
    }
}

#[test]
fn an_approvers_reply_to_a_reserving_comment_is_told_by_its_time_not_its_place() {
    let reserving = comment(2, "reader", "Waving needs the owner.");
    let reply = comment(3, "keeper", "Owner's decision: wave.");
    for comments in [
        [reserving.clone(), reply.clone()],
        [reply.clone(), reserving.clone()],
    ] {
        let record = discussed("Greet.", &comments);
        let decisions = reserved_decisions(&record);
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].key, "issuecomment-2/waving-needs-the-owner");
        assert_eq!(read(&record, "unanswered-choice").0, Answer::Unknown);
    }
}

#[test]
fn an_approvers_comment_reserves_a_choice_when_nothing_was_reserved_before_it() {
    let reserving = comment(2, "keeper", "Waving is the owner's call.");
    let record = discussed("Greet.", std::slice::from_ref(&reserving));
    assert_eq!(
        read(&record, "unanswered-choice"),
        (Answer::Yes, vec!["Waving is the owner's call.".to_owned()])
    );
    let reply = comment(3, "keeper", "Owner's decision: wave.");
    let record = discussed("Greet.", &[reserving, reply]);
    let decisions = reserved_decisions(&record);
    assert_eq!(decisions.len(), 1);
    assert_eq!(
        decisions[0].since_then,
        SinceThen::ApproverSpokeAfter(vec![&record.comments[1]])
    );
}

#[test]
fn explicit_words_reserve_the_passage_they_stand_in() {
    for (body, passage) in [
        (
            "Greet.\n\nHow is the owner's call.\n\nWave.",
            "How is the owner's call.",
        ),
        (
            "Greeting is the\nowner’s call.",
            "Greeting is the\nowner’s call.",
        ),
        ("THE OWNER DECIDES how.", "THE OWNER DECIDES how."),
        (
            "It is the **owner's** decision.",
            "It is the **owner's** decision.",
        ),
        ("It 'needs the owner'.", "It 'needs the owner'."),
        (
            "It needs the owner's approval.",
            "It needs the owner's approval.",
        ),
        ("> The owner's\n> call.\n\nWave.", "> The owner's\n> call."),
        (
            "- Greet.\n- How: owner's call.\n  - Hello.\n\n  Or hi.\n- Wave.",
            "- How: owner's call.\n  - Hello.\n\n  Or hi.",
        ),
        (
            "These are the\nowner's call:\n\n- Hello.\n- Hi.\n\nWave.",
            "These are the\nowner's call:\n\n- Hello.\n- Hi.",
        ),
        (
            "Owner's call:\n\nHello?\n\nWave.",
            "Owner's call:\n\nHello?",
        ),
        (
            "**Owner's call**\n\nHello?\n\n```\n## Hi\n```\n\n**Done when**",
            "**Owner's call**\n\nHello?\n\n```\n## Hi\n```",
        ),
        (
            "## Owner's call\n\n### Hello\n\nThe owner decides.\n\n# Notes",
            "## Owner's call\n\n### Hello\n\nThe owner decides.",
        ),
    ] {
        assert_eq!(passages(body), [passage], "{body}");
    }
}

#[test]
fn nothing_is_reserved_without_the_words_or_where_they_are_code_or_hidden() {
    for body in [
        "Greet the owner.",
        "Should it be hello or hi?",
        "Run the owner's callback.",
        "It needs the owner's name.",
        "Look for `the owner's call`.",
        "```\nthe owner's call\n```",
        "<!-- the owner's call -->",
    ] {
        assert_eq!(passages(body), Vec::<String>::new(), "{body}");
        assert_eq!(
            read(&issue(body), "unanswered-choice"),
            (Answer::No, Vec::new())
        );
    }
}

#[test]
fn a_key_outlives_edits_around_it_and_names_one_decision() {
    let before = "## Owner's call\n\nHello?\n\n## Notes\n\n- [ ] The owner decides the wave.";
    let after = "The owner's decision: a colour.\n\nGreet.\n\n## Owner's call\n\nHello or hi?\n\n## Notes\n\n- [x] The owner decides the wave.";
    let kept = ["body/owners-call", "body/the-owner-decides-the-wave"];
    assert_eq!(keys(before), kept);
    assert_eq!(keys(after)[1..], kept);
    let twice = "The owner decides.\n\nThe owner decides.\n\nThe owner decides.";
    assert_eq!(
        keys(twice),
        [
            "body/the-owner-decides",
            "body/the-owner-decides~2",
            "body/the-owner-decides~3"
        ]
    );
}
