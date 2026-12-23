#![allow(clippy::unwrap_used)]

mod defects;
mod reserved;

use std::collections::BTreeSet;

use wf::{Value, json};

use super::phrases::{PHRASES, Phrases};
use super::{
    Answer, AskedOf, GENERAL, HOUSE, KeyAskedTwice, Question, Quote, Reading, of_defects, review,
};
use crate::intake::Assignment;
use crate::intake::tests::{from_raw, raw_answer};
use crate::propose::PROPOSED;
use crate::providers::Provider;

const ISSUE: &str = "https://github.test/o/r/issues/42";

fn issue(body: &str) -> Assignment {
    let mut answer = raw_answer(&[]);
    answer["body"] = json!(body);
    answer["comments"] = json!([]);
    answer["subIssues"] = json!({"nodes": [], "totalCount": 0});
    shaped(&answer)
}

fn shaped(answer: &Value) -> Assignment {
    from_raw(answer).unwrap()
}

fn reading(record: &Assignment, key: &str) -> Reading {
    review(record, crate::READINESS)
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
fn every_number_a_native_blocker_in_code_or_history_leaves_no_prerequisite_unlinked() {
    for (body, evidence) in [
        ("Greet the reader.", &[][..]),
        ("The words `Blocked by #12` are looked for.", &[]),
        ("```\nBlocked by #12\n```", &[]),
        ("It&#39;s a greeting.", &[]),
        ("Blocked by #41.", &["Blocked by #41"]),
        ("Blocked by:\n- O/R#41", &["- O/R#41"]),
        ("Do it after #41.", &["Do it after #41"]),
        (
            "See https://github.test/o/r/issues/41.",
            &["See https://github.test/o/r/issues/41"],
        ),
        (
            "It greets. The name was added in #12.",
            &["The name was added in #12"],
        ),
        ("Fixed in #12.", &["Fixed in #12"]),
        ("It was introduced in\n#12.", &["It was introduced in #12"]),
        (
            "Depends on #41. The name landed in #12.",
            &["Depends on #41", "The name landed in #12"],
        ),
    ] {
        assert_reads("prerequisites", body, Answer::Yes, evidence);
    }
}

#[test]
fn a_prerequisite_that_opens_a_sentence_a_line_or_an_item_needs_a_native_blocker() {
    for (body, quoted) in [
        ("Blocked by #12.", "Blocked by #12"),
        ("Depends on #12, as said.", "Depends on #12, as said"),
        ("It greets #13. Depends on #12. See #13.", "Depends on #12"),
        ("Does it greet?\nBlocked by #12", "Blocked by #12"),
        ("It greets\nDepends on #12", "It greets Depends on #12"),
        ("- Blocked by #12", "- Blocked by #12"),
        ("* [ ] Depends on #12", "* [ ] Depends on #12"),
        ("1. Blocked by #12", "Blocked by #12"),
        ("> Blocked by #12", "Blocked by #12"),
        ("Blocked by #12 and #13", "Blocked by #12 and #13"),
        ("Fixed in #13. Blocked by #12", "Blocked by #12"),
    ] {
        assert_reads("prerequisites", body, Answer::No, &[quoted]);
    }
}

#[test]
fn every_other_issue_number_is_unknown_and_its_sentence_is_quoted() {
    for body in [
        "After #12 landed, the greeting disappeared",
        "After #12",
        "Do it after #12",
        "It broke since #12",
        "This cannot start yet, since #12 is still open",
        "It is not blocked by #12",
        "It is not\nblocked by #12",
        "This depends on #12",
        "Blocked by issue #12",
        "Blocked by: #12",
        "Blocked by other/r#41",
        "Blocked by parser#12",
        "Unblocked by #12",
        "Depends on #41 and on #12",
        "Depends on #41 and the parser (#12)",
        "Fixed in #12 and #13",
        "It was re-added in #12",
        "- #12",
        "#12 added the greeting",
        "GH-12 added the greeting",
        "See https://github.test/o/r/pull/12",
        "See https://elsewhere.test/o/r/issues/41",
        "Quote \\`#12\\`",
        "Greet `the\nreader` as #12 said `hello`",
    ] {
        let sentences = format!("It waves. {body}. It greets.");
        let quoted = body.replace('\n', " ");
        assert_reads("prerequisites", &sentences, Answer::Unknown, &[&quoted]);
    }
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
    answer["comments"][1]["body"] = json!("Keep it. Depends on #12.");
    assert_eq!(
        reading(&shaped(&answer), "prerequisites"),
        Reading {
            answer: Answer::No,
            evidence: vec![Quote {
                url: format!("{ISSUE}#issuecomment-2"),
                text: String::from("Depends on #12"),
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
    assert_eq!(counts, [1, 2, 2]);
    let expected = format!(
        r#"yes: 1
  acceptance: Does the body have an acceptance section with an item someone can observe?
    "It greets." in {ISSUE}
no: 2
  prerequisites: Is every prerequisite stated in the body or a comment also a native blocker?
    "Blocked by #12" in {ISSUE}
  unanswered-choice: Does the issue mark a choice for the owner that nobody has answered?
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
    ready: Answer::Yes,
    asked_of: AskedOf::EveryIssue,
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
    let record = issue("Greet the reader.");
    let within = review(&record, &[&[POLITE, POLITE]]);
    let across = review(&record, &[GENERAL, &[POLITE], &[POLITE]]);
    assert_eq!(within, Err(KeyAskedTwice("polite")));
    assert_eq!(across, Err(KeyAskedTwice("polite")));
    assert!(across.unwrap_err().to_string().contains("`polite`"));
    let keys: BTreeSet<_> = GENERAL.iter().map(|question| question.key).collect();
    assert_eq!(keys.len(), GENERAL.len());
}

const HOUSE_FORM: &str = "Nothing greets a reader who opens the door, so a new reader leaves before the first page is shown, and the host learns of it only from the guest book a week later.

`Greeter::hello` is in `src/greet.rs`. It is called by nothing today, and the door in `src/door.rs` opens in silence.

Call the greeter when the door opens, once for each reader, with the name the reader gave at the gate. Greet a reader without a name as a guest. Keep the words in one table, so that another language can be added beside them later without a change to the door.

**Done when**

- A fixture reader who opens the door twice is greeted once.
- A reader with no name is greeted as a guest. A greeter that prints an empty name fails here.

Leave the guest book alone. Follow AGENTS.md and run `cargo xtask check` at each commit.";

const WRONG_ONE: &str = " A greeter that prints an empty name fails here.";

#[test]
fn an_issue_in_the_house_form_answers_yes_to_each_house_question() {
    let mut record = issue(HOUSE_FORM);
    record.title = String::from("Greet each reader once when the door opens");
    let house = review(&record, &[HOUSE]).unwrap();
    assert_eq!(house.count(Answer::Yes), HOUSE.len(), "{house}");
}

#[test]
fn with_no_wrong_implementation_the_done_when_section_is_quoted() {
    assert_reads(
        "wrong-implementation",
        &HOUSE_FORM.replace(WRONG_ONE, ""),
        Answer::No,
        &[
            "**Done when**",
            "A fixture reader who opens the door twice is greeted once.",
            "A reader with no name is greeted as a guest.",
        ],
    );
    assert_reads("wrong-implementation", "It greets.", Answer::No, &[]);
}

fn assert_item_reads(item: &str, answer: Answer, evidence: &str) {
    let body = format!("## Done when\n\n- {item}\n\nA change that waves fails this.");
    assert_reads("wrong-implementation", &body, answer, &[evidence]);
}

#[test]
fn a_wrong_implementation_is_named_with_what_makes_it_fail() {
    for item in [
        "A greeter made by copying the door fails this.",
        "A change that greets twice fails that assertion.",
        "A change that greets twice fails: the count must be 1.",
        "A change that reads `fn a.b. c` as a name\nfails this test.",
        "A greeting picked by the time of day or an unsorted table fails the first bullet.",
        "A greeter with one word for all fails both items above.",
    ] {
        let quoted = item.trim_end_matches('.').replace('\n', " ");
        assert_item_reads(item, Answer::Yes, &quoted);
    }
    assert_item_reads(
        "Two readers are greeted. A change that greets one reads 1 of 2 and fails.",
        Answer::Yes,
        "A change that greets one reads 1 of 2 and fails",
    );
}

#[test]
fn a_sentence_that_may_name_a_wrong_implementation_is_unknown() {
    for item in [
        "A command that cannot read the name fails with its reason.",
        "A greeter that takes every reader cannot do this: with the host among them, the door stays shut.",
        "A greeter that waves at the door is quick and is rejected.",
        "A greeter that waves before the door opens passes without a word, and proves nothing.",
        "A greeter copied from the door cannot do this, since the door is silent.",
        "A greeter kept beside an unchanged door fails, because the two are compared.",
        "A greeter with no table fails the second test.",
        "Greeting each reader twice fails the first bullet.",
        "Greeters copied from the door fail the first bullet.",
        "The door fails this.",
        "A unit that fails this is greeted again.",
    ] {
        assert_item_reads(item, Answer::Unknown, item.trim_end_matches('.'));
    }
}

#[test]
fn a_wanted_failure_or_one_with_no_cause_names_no_wrong_implementation() {
    for item in [
        "A greeting with no name fails with its reason.",
        "A greeting with no name fails with the item it lacks.",
        "A change that greets twice fails.",
        "The words `A change that greets twice fails this` are printed.",
    ] {
        let body = format!("Done when:\n- {item}");
        assert_reads(
            "wrong-implementation",
            &body,
            Answer::No,
            &["Done when:", item],
        );
    }
}

#[test]
fn only_the_closing_line_names_the_gate() {
    for (body, answer, closing) in [
        (
            "Greet.\n\nRun `cargo xtask\ncheck` at each commit.\n<!-- Bye. -->\n",
            Answer::Yes,
            "Run `cargo xtask check` at each commit.",
        ),
        ("Run `cargo xtask check`.\n\nBye.", Answer::No, "Bye."),
        (
            "Run `cargo xtask checks`.",
            Answer::No,
            "Run `cargo xtask checks`.",
        ),
    ] {
        assert_reads("gate-named", body, answer, &[closing]);
    }
    assert_reads("gate-named", "<!-- Bye. -->", Answer::No, &[]);
}

#[test]
fn the_body_has_between_120_and_280_words() {
    for (words, answer) in [
        (119, Answer::No),
        (120, Answer::Yes),
        (280, Answer::Yes),
        (281, Answer::No),
    ] {
        let body = format!("{}<!-- not counted -->", "hello ".repeat(words));
        assert_reads("length", &body, answer, &[&format!("{words} words")]);
    }
}

#[test]
fn a_title_opens_with_what_changes_and_not_with_an_id() {
    for (title, answer) in [
        ("Greet each reader once", Answer::Yes),
        ("Greeter: say hello to 2 readers", Answer::Yes),
        ("2 readers are greeted once", Answer::Yes),
        ("Greet the reader of #12", Answer::Yes),
        ("`E-002.toml`: greet its reader", Answer::Yes),
        ("D01: greet each reader", Answer::No),
        ("X04 - greet each reader", Answer::No),
        ("[U19] Greet each reader", Answer::No),
        ("bd-a3f2: greet each reader", Answer::No),
        ("#12 Greet each reader", Answer::No),
        ("fix(#12): greet each reader", Answer::No),
        ("12. Greet each reader", Answer::No),
        ("Unit 12: greet each reader", Answer::Unknown),
        ("D01 greet each reader", Answer::Unknown),
        ("UTF-8 names are greeted", Answer::Unknown),
    ] {
        let mut record = issue("Greet the reader.");
        record.title = title.to_owned();
        let evidence = if answer == Answer::Yes {
            Vec::new()
        } else {
            vec![title.to_owned()]
        };
        assert_eq!(read(&record, "plain-title"), (answer, evidence), "{title}");
    }
}

fn names_of_this_repo_in(questions: &[Question]) -> Vec<String> {
    let Phrases {
        acceptance_titles,
        prerequisite,
        history,
        tracking,
        reserved_for_the_owner,
        declares,
        before_declares,
        observed_titles,
        reproduce_titles,
        expected_titles,
        cause_titles,
        may_state_a_cause,
    } = PHRASES;
    let phrases = [
        acceptance_titles,
        prerequisite,
        history,
        tracking,
        reserved_for_the_owner,
        declares,
        before_declares,
        observed_titles,
        reproduce_titles,
        expected_titles,
        cause_titles,
        may_state_a_cause,
    ]
    .concat();
    let words = questions
        .iter()
        .flat_map(|question| [question.key, question.asks])
        .chain(phrases)
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    [
        crate::check().command.join(" "),
        crate::READY.to_owned(),
        crate::DEFECT.to_owned(),
        PROPOSED.to_owned(),
        Provider::Claude.label(),
        Provider::Codex.label(),
    ]
    .into_iter()
    .filter(|name| words.contains(name))
    .collect()
}

#[test]
fn the_general_set_names_neither_the_gate_nor_a_label_of_this_repo() {
    assert_eq!(names_of_this_repo_in(GENERAL), Vec::<String>::new());
    assert_eq!(
        names_of_this_repo_in(&of_defects(crate::DEFECT)),
        Vec::<String>::new()
    );
    assert_eq!(
        names_of_this_repo_in(&[GENERAL, HOUSE].concat()),
        [crate::check().command.join(" ")],
        "the house questions name the gate command, so the general set cannot hold them"
    );
}

#[test]
fn the_harness_asks_the_general_questions_and_then_its_own() {
    let asked = review(&issue(HOUSE_FORM), crate::READINESS)
        .unwrap()
        .answered;
    let keys: Vec<_> = asked.iter().map(|answered| answered.key).collect();
    let expected: Vec<_> = GENERAL.iter().chain(HOUSE).map(|q| q.key).collect();
    assert_eq!(keys, expected);
}
