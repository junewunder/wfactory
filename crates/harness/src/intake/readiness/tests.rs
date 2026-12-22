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
fn citing_no_issue_or_only_native_blockers_and_history_leaves_no_prerequisite_unlinked() {
    for (body, evidence) in [
        ("Greet the reader.", &[][..]),
        ("The words `blocked by #12` are looked for.", &[]),
        ("```\nblocked by #12\n```", &[]),
        ("It&#39;s a greeting.", &[]),
        ("Blocked by #41.", &["Blocked by #41"]),
        ("Blocked by:\n- O/R#41", &["- O/R#41"]),
        (
            "See https://github.test/o/r/issues/41.",
            &["See https://github.test/o/r/issues/41"],
        ),
        (
            "It greets. The name was fixed in #12.",
            &["The name was fixed in #12"],
        ),
        (
            "Added in [#12](https://github.test/o/r/pull/12).",
            &["Added in [#12](https://github.test/o/r/pull/12)"],
        ),
        (
            "It is no longer blocked by #12.",
            &["It is no longer blocked by #12"],
        ),
        (
            "Depends on #41. It broke since #12.",
            &["Depends on #41", "It broke since #12"],
        ),
    ] {
        assert_reads("prerequisites", body, Answer::Yes, evidence);
    }
}

#[test]
fn a_negated_prerequisite_or_a_past_event_is_history() {
    for body in [
        "It no longer depends on #12",
        "This does not depend on #12",
        "This doesn't depend on #12",
        "It no longer waits for #12",
        "It never waits on #12",
        "It no longer requires #12",
        "This isn't blocked by #12",
        "This isn’t blocked by #12",
        "This is **not** blocked by #12",
        "This is not _blocked on_ #12",
        "It broke after #12",
        "It regressed after #12",
        "It started failing after #12",
        "It stopped working after #12",
    ] {
        let sentences = format!("It greets. {body}. It waves.");
        assert_reads("prerequisites", &sentences, Answer::Yes, &[body]);
    }
}

#[test]
fn a_word_between_a_negation_or_a_past_event_and_the_phrase_is_unknown() {
    for body in [
        "This is not currently blocked by #12",
        "It not only depends on #12",
        "This won't be blocked by #12",
        "It regressed right after #12",
    ] {
        assert_reads("prerequisites", body, Answer::Unknown, &[body]);
    }
}

#[test]
fn a_phrase_directly_before_an_issue_that_is_no_native_blocker_is_quoted() {
    for body in [
        "Blocked by #12",
        "**Blocked by:** _#12_",
        "Blocked by GH-12",
        "Blocked by other/r#41",
        "Blocked by PR #12",
        "This depends on issue #12, as said",
        "Depends on [the greeting](https://github.test/o/r/issues/12)",
        "Requires https://github.test/o/r/pull/12",
        "Do it after #12",
        "We decided this starts after #12",
        "Use `hello`, blocked by #12",
        "After #12",
        "Do it right after #12",
        "To be merged after #12",
        "It is not ready, blocked by #12",
        "It does not start until after #12",
        "It regressed, and the fix depends on #12",
    ] {
        let sentences = format!("It greets #41. {body}. See #13.");
        assert_reads("prerequisites", &sentences, Answer::No, &[body]);
    }
}

#[test]
fn any_other_cited_issue_is_unknown_and_its_sentence_is_quoted() {
    for body in [
        "Depends on #41 and the parser (#12)",
        "Depends on #41 and on #12",
        "Depends on #41 and #12",
        "Blocked by #41 and by #12",
        "Blocked by #41 as well as #12",
        "Depends on the greeting (#41) and the parser (#12)",
        "- #41 and the parser (#12)",
        "- #12",
        "#12 added the greeting",
        "Fixed in #12 and #13",
        "Blocked by parser#12",
        "See https://elsewhere.test/o/r/issues/41",
        "Quote \\`#12\\`",
    ] {
        let sentences = format!("{body}. It greets.");
        assert_reads("prerequisites", &sentences, Answer::Unknown, &[body]);
    }
    let across_lines = "Greet `the\nreader` as #12 said `hello`.";
    let evidence = "Greet `the reader` as #12 said `hello`";
    assert_reads("prerequisites", across_lines, Answer::Unknown, &[evidence]);
    let under_a_heading = "## Blocked by\n\n#12";
    assert_reads("prerequisites", under_a_heading, Answer::Unknown, &["#12"]);
}

#[test]
fn a_comment_mark_shown_as_text_hides_nothing_after_it() {
    for shown in [
        "Strip `<!--` from the body.",
        "Strip `` `<!--` `` from the body.",
        "Strip `a\n<!--` from the body.",
        "```html\n<!--\n```",
        "- ```html\n  <!--\n  ```",
        "Strip this:\n\n```html\n<!--\n```",
        "Strip this:\n```html\n<!--\n```",
        "Strip this:\n\n~~~html\n<!--\n~~~",
        "Strip <!-- from the body.",
    ] {
        let body = format!("{shown}\n\nBlocked by #12.\n\n## Done when\n\n- It greets.");
        assert_reads("acceptance", &body, Answer::Yes, &["It greets."]);
        assert_reads("prerequisites", &body, Answer::No, &["Blocked by #12"]);
    }
    for hidden in [
        "<!-- Blocked by #12. -->",
        "<!--\n```\n\nBlocked by #12.\n-->",
        "Greet. <!-- `Blocked` by\n#12. --> Again.",
        "<!-- Blocked by #12.",
        "Greet:\n\n```\nhello\n  ```\n\n<!-- Blocked by #12. -->",
    ] {
        assert_reads("prerequisites", hidden, Answer::Yes, &[]);
    }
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
                text: String::from("This depends on #12"),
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
