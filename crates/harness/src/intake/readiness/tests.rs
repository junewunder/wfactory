#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use wf::{Trusted, Value, json};

use super::{Answer, GENERAL, KeyAskedTwice, Question, Quote, Reading, review};
use crate::intake::Assignment;
use crate::intake::tests::raw_answer;

const ISSUE: &str = "https://github.test/o/r/issues/42";

fn issue(body: &str) -> Assignment {
    let mut answer = raw_answer(&[]);
    answer["body"] = json!(body);
    answer["comments"] = json!([]);
    answer["subIssues"] = json!({"nodes": [], "totalCount": 0});
    shaped(&answer)
}

fn shaped(answer: &Value) -> Assignment {
    Assignment::from_raw(&answer.to_string(), |_| Ok(Trusted::everything())).unwrap()
}

fn reading(record: &Assignment, key: &str) -> Reading {
    review(record, &[GENERAL])
        .unwrap()
        .answered
        .into_iter()
        .find(|answered| answered.key == key)
        .unwrap()
        .reading
}

fn read(record: &Assignment, key: &str) -> (Answer, Vec<String>) {
    let Reading { answer, evidence } = reading(record, key);
    (
        answer,
        evidence.into_iter().map(|quote| quote.text).collect(),
    )
}

fn assert_reads(key: &str, body: &str, answer: Answer, evidence: &[&str]) {
    let expected = evidence.iter().map(|text| (*text).to_owned()).collect();
    assert_eq!(read(&issue(body), key), (answer, expected), "{body}");
}

#[test]
fn an_acceptance_is_a_section_with_an_item() {
    for body in [
        "**Done when**\n\n- It greets.",
        "**Done when:**\n1. It greets.",
        "Done when:\n* [ ] It greets.",
        "## Acceptance criteria\n\n### For readers\n\n- It greets.\n\n## Notes\n\n- Other.",
        "# acceptance #\r\n\r\n+ It greets.\r\n",
    ] {
        assert_reads("acceptance", body, Answer::Yes, &["It greets."]);
    }
}

#[test]
fn no_section_or_one_without_an_item_is_no_acceptance() {
    for (body, evidence) in [
        ("- It greets.", &[][..]),
        ("It is done when it greets.\n\n- It greets.", &[]),
        ("## Done when\n\nSoon.", &["## Done when"]),
        (
            "## Done when\n\n- [ ]\n-\n\n## Notes\n\n- Other.",
            &["## Done when"],
        ),
        (
            "## Done when\n\n<!--\n- An example.\n-->",
            &["## Done when"],
        ),
        ("```\n## Done when\n- It greets.\n```", &[]),
    ] {
        assert_reads("acceptance", body, Answer::No, evidence);
    }
}

#[test]
fn a_path_or_symbol_in_code_formatting_names_where() {
    for place in [
        "src/greet.rs",
        "crates/*/src",
        "greet.rs",
        "greet.rs:12",
        "Greeter::hello",
        "say_hello",
        "sayHello",
        "hello()",
        "hello(name, 2)",
        "hello!",
        "greeter.hello()",
        "Greeter.hello(name)",
        "greet::Greeter.hello()",
        "fn say_hello",
        "fn hello",
        "pub(crate) async fn hello(name: &str)",
        "struct Greeter",
        "Option<Greeter>",
        "HashMap<Name, Greeter>",
        "greet::Greeter<'a>",
        "src/greet.rs#L12",
        "src/greet.rs#L12-L15",
        "src/greet.rs:say_hello",
        "cat src/greet.rs",
        "greet --from=src/greet.rs",
        "*.rs",
    ] {
        assert_reads(
            "place",
            &format!("Look at `{place}`."),
            Answer::Yes,
            &[place],
        );
    }
    let pasted = "```text\npanicked at src/greet.rs:12:5:\n```";
    assert_reads("place", pasted, Answer::Yes, &["src/greet.rs:12:5"]);
    let declared = "```rust\nstruct Greeter;\n```";
    assert_reads("place", declared, Answer::Yes, &["struct Greeter;"]);
}

#[test]
fn no_place_is_named_by_plain_text_a_command_a_number_or_a_link() {
    for body in [
        "Look at src/greet.rs and say_hello.",
        "Run `make all` for `#12` and `1.2`, with `--loud`.",
        "See `https://greet.test/a`.",
        "Run `curl https://greet.test/a?b=c/d` or `go mod tidy`.",
        "Write `<b>` and `x < 2`.",
        "```\nmake all\n```",
    ] {
        assert_reads("place", body, Answer::No, &[]);
    }
}

#[test]
fn one_bare_word_in_code_formatting_may_be_a_symbol() {
    assert_reads("place", "Change `hello`.", Answer::Unknown, &["hello"]);
    assert_reads(
        "place",
        "Return `Greeter { name }`.",
        Answer::Unknown,
        &["Greeter { name }"],
    );
}

#[test]
fn a_stated_prerequisite_that_is_a_native_blocker_is_met() {
    for (body, evidence) in [
        ("Blocked by #41.", "Blocked by #41"),
        (
            "This depends on issue #41, as said.",
            "depends on issue #41",
        ),
        ("Start after\n#41.", "after #41"),
        ("**Blocked by:** O/R#41", "Blocked by:** O/R#41"),
        (
            "Waits for [#41](https://greet.test).",
            "Waits for [#41](https://greet.test)",
        ),
        (
            "Blocked by https://github.test/o/r/issues/41.",
            "Blocked by https://github.test/o/r/issues/41",
        ),
        (
            "## Blocked by\n\n- #41 the greeting",
            "## Blocked by #41 the greeting",
        ),
    ] {
        assert_reads("prerequisites", body, Answer::Yes, &[evidence]);
    }
}

#[test]
fn a_stated_prerequisite_that_is_no_native_blocker_is_quoted() {
    for (body, evidence) in [
        ("Blocked by #12.", "Blocked by #12"),
        ("Do it after #12 lands.", "after #12"),
        ("Depends on #41 and #12.", "Depends on #41 and #12"),
        (
            "Depends on #41 (the greeting), #12.",
            "Depends on #41 (the greeting), #12",
        ),
        ("Blocked by other/r#41.", "Blocked by other/r#41"),
        ("Blocked by:\n- #41\n- #12", "Blocked by: #12"),
        ("## Blocked by\n\n#12", "## Blocked by #12"),
        (
            "## Blocked by\n\n#12 added half of it.",
            "## Blocked by #12 added half of it.",
        ),
        ("## Blocked by\n\nOne issue.\n\n#12", "## Blocked by #12"),
        ("**Blocked by**\n#12", "**Blocked by** #12"),
        ("Blocked by:\n#41, #12", "Blocked by: #41, #12"),
        ("Blocked by:\n#41\nIssue #12", "Blocked by: Issue #12"),
        ("Do it after #12 finally lands.", "after #12"),
        ("Do it after #12 is merged.", "after #12"),
        ("Do it after #12. Changed my mind.", "after #12"),
        ("Requires #12 merged.", "Requires #12"),
        ("Do it after #12.", "after #12"),
        ("After #12, do it.", "After #12"),
        ("This can only start after #12.", "after #12"),
        ("Do it after #12, which added the greeting.", "after #12"),
        (
            "Do it after the greeting fix (#12).",
            "after the greeting fix (#12)",
        ),
        ("Blocked by PR #12.", "Blocked by PR #12"),
        (
            "Blocked by https://github.test/o/r/pull/12.",
            "Blocked by https://github.test/o/r/pull/12",
        ),
        (
            "Depends on the greeting fix (#12).",
            "Depends on the greeting fix (#12)",
        ),
        (
            "## Blocked by\n\n- The greeting (#12)",
            "## Blocked by The greeting (#12)",
        ),
        (
            "## Blocked by\n\n- [The greeting](https://github.test/o/r/issues/12)",
            "## Blocked by [The greeting](https://github.test/o/r/issues/12)",
        ),
        (
            "## Blocked by\n\nThe greeting (#12).",
            "## Blocked by The greeting (#12).",
        ),
    ] {
        assert_reads("prerequisites", body, Answer::No, &[evidence]);
    }
}

#[test]
fn an_issue_cited_as_history_is_no_prerequisite() {
    for body in [
        "`#12` added the greeting.",
        "#12 added the greeting, and #13 (see #14) changed it.",
        "The greeting broke after #12.",
        "After #12, the greeting broke.",
        "After #12 the greeting broke.",
        "But after #12, which added the greeting, it broke.",
        "The greeting stopped working after #12.",
        "The greeting broke after the parser change (#12).",
        "The greeting broke after #12 landed.",
        "The greeting broke after #12 changed the parser.",
        "The greeting broke after #12 added the greeting.",
        "The greeting broke after **#12** also rewrote the parser.",
        "The greeting broke after #12 and #13 accidentally removed it.",
        "The greeting broke after #12 didn't keep it.",
        "It was blocked by #12 and is no longer blocked by #13.",
        "The words `blocked by #12` are looked for.",
        "```\nblocked by #12\n```",
        "Hereafter #12 is called the greeting.",
        "What came after:\n\n#12 was wrong.",
    ] {
        assert_reads("prerequisites", body, Answer::Yes, &[]);
    }
}

#[test]
fn an_order_or_reference_the_text_does_not_settle_is_unknown_and_quoted() {
    for (body, evidence) in [
        ("After #12.", "After #12"),
        ("The greeting fails after #12.", "after #12"),
        ("The greeting does not start after #12.", "after #12"),
        ("The rename planned after #12.", "after #12"),
        ("The split after #12.", "after #12"),
        ("Remove the code added after #12.", "after #12"),
        ("Do it after #12 landed.", "after #12"),
        (
            "Blocked by the greeting fix.",
            "Blocked by the greeting fix",
        ),
        ("Blocked by `hello`.", "Blocked by `"),
        ("This depends on:\n- #12", "depends on:"),
        (
            "Depends on the greeting (see #12).",
            "Depends on the greeting (see #12)",
        ),
        (
            "Depends on the greeting (#41) and the parser (#12).",
            "Depends on the greeting (#41) and the parser (#12)",
        ),
        (
            "## Blocked by\n\n- The greeting",
            "## Blocked by The greeting",
        ),
        (
            "## Blocked by\n\n- #41 and the parser (#12)",
            "## Blocked by #41 and the parser (#12)",
        ),
        (
            "## Blocked by\n\n- No longer the greeting (#12)",
            "## Blocked by No longer the greeting (#12)",
        ),
        (
            "## Blocked by\n\nThe greeting.",
            "## Blocked by The greeting.",
        ),
    ] {
        assert_reads("prerequisites", body, Answer::Unknown, &[evidence]);
    }
}

#[test]
fn a_prerequisite_said_to_be_nothing_is_none() {
    for body in [
        "Blocked by: none.",
        "It depends on nothing else.",
        "It doesn't depend on #12.",
        "## Blocked by\n\n- None",
        "## Dependencies\n\nN/A",
        "## Blocked by\n\n## Notes\n\nGreet.",
        "What is it blocked by?",
    ] {
        assert_reads("prerequisites", body, Answer::Yes, &[]);
    }
}

#[test]
fn history_told_below_a_prerequisite_list_is_no_prerequisite() {
    for body in [
        "Blocked by:\n- #41\n\n#12 added the greeting.",
        "Blocked by:\n- #41\n  #12 is where it was found.",
    ] {
        assert_reads("prerequisites", body, Answer::Yes, &["Blocked by: #41"]);
    }
    let body = "Blocked by:\n#41\n\n#12 added the greeting.";
    assert_reads("prerequisites", body, Answer::Yes, &["Blocked by: #41"]);
}

#[test]
fn no_missing_blocker_is_unknown_while_comments_are_left_out() {
    let mut record = issue("Blocked by #41.");
    record.comments_left_out = 1;
    assert_eq!(
        read(&record, "prerequisites"),
        (Answer::Unknown, vec![String::from("Blocked by #41")])
    );
    record.body = String::from("Blocked by #12.");
    assert_eq!(
        read(&record, "prerequisites"),
        (Answer::No, vec![String::from("Blocked by #12")])
    );
}

#[test]
fn a_prerequisite_stated_in_a_comment_is_quoted_from_it() {
    let mut answer = raw_answer(&[]);
    answer["comments"][1]["body"] = json!("This depends on #12.");
    assert_eq!(
        reading(&shaped(&answer), "prerequisites"),
        Reading {
            answer: Answer::No,
            evidence: vec![Quote {
                url: format!("{ISSUE}#issuecomment-2"),
                text: String::from("depends on #12"),
            }],
        }
    );
}

#[test]
fn a_missing_blocker_is_unknown_while_linked_issues_are_left_out() {
    let mut record = issue("Blocked by #12.");
    record.linked_issues_left_out = 1;
    assert_eq!(
        read(&record, "prerequisites"),
        (Answer::Unknown, vec![String::from("Blocked by #12")])
    );
}

#[test]
fn open_sub_issues_or_the_tracking_words_are_more_than_one_change() {
    let mut answer = raw_answer(&[]);
    assert_eq!(
        read(&shaped(&answer), "one-change"),
        (Answer::No, vec![String::from("Issue 43")])
    );
    answer["subIssues"]["nodes"][0]["state"] = json!("CLOSED");
    assert_eq!(
        read(&shaped(&answer), "one-change"),
        (Answer::Unknown, Vec::new())
    );
    let body = "Greet.\n\nTracking\nonly. Leave it.";
    assert_reads(
        "one-change",
        body,
        Answer::No,
        &["Tracking only. Leave it."],
    );
    assert_reads("one-change", "Greet the reader.", Answer::Unknown, &[]);
}

#[test]
fn unknown_is_counted_and_rendered_apart_from_yes_and_no() {
    let record = issue("Change `hello`.\n\n## Done when\n\n- It greets.\n\nBlocked by #12.");
    let review = review(&record, &[GENERAL]).unwrap();
    let counts = [Answer::Yes, Answer::No, Answer::Unknown].map(|answer| review.count(answer));
    assert_eq!(counts, [1, 1, 2]);
    let expected = format!(
        r#"yes: 1
  acceptance: Does the body have an acceptance section with an item someone can observe?
    "It greets." in {ISSUE}
no: 1
  prerequisites: Is every prerequisite stated in the body or a comment also a native blocker?
    "Blocked by #12" in {ISSUE}
unknown, counted as neither yes nor no: 2
  place: Does the body name where, as a path or symbol in code formatting?
    "hello" in {ISSUE}
  one-change: Is it one change?
"#
    );
    assert_eq!(review.to_string(), expected);
}

const POLITE: Question = Question {
    key: "polite",
    asks: "Does the body say please?",
    read: |record| Reading {
        answer: if record.body.contains("please") {
            Answer::Yes
        } else {
            Answer::No
        },
        evidence: Vec::new(),
    },
};

#[test]
fn a_second_set_adds_its_questions_and_leaves_the_general_answers_alone() {
    let record = issue("Change `say_hello`, please.");
    let general = review(&record, &[GENERAL]).unwrap().answered;
    let both = review(&record, &[GENERAL, &[POLITE]]).unwrap().answered;
    let (first, added) = both.split_at(general.len());
    assert_eq!(first, general);
    assert_eq!(added.len(), 1);
    assert_eq!(
        (added[0].key, added[0].reading.answer),
        ("polite", Answer::Yes)
    );
}

#[test]
fn two_questions_with_one_key_are_refused_by_the_key() {
    let record = issue("");
    let within = review(&record, &[&[POLITE, POLITE]]);
    let across = review(&record, &[GENERAL, &[POLITE], &[POLITE]]);
    assert_eq!(within, Err(KeyAskedTwice("polite")));
    assert_eq!(across, Err(KeyAskedTwice("polite")));
    assert!(across.unwrap_err().to_string().contains("`polite`"));
    let keys: BTreeSet<_> = GENERAL.iter().map(|question| question.key).collect();
    assert_eq!(keys.len(), GENERAL.len());
}
