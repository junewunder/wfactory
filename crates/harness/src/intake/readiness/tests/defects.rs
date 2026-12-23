use super::{ISSUE, from_raw, raw_answer, read};
use crate::intake::Assignment;
use crate::intake::readiness::{Answer, review};
use wf::json;

const APART: &str = "## Observed

```
greet: no name
```

## To reproduce

Run `greet`.

## Expected

A greeting.

## Suspected cause

The cache is stale.";

fn defect(title: &str, body: &str) -> Assignment {
    let mut answer = raw_answer(&[crate::DEFECT]);
    answer["title"] = json!(title);
    answer["body"] = json!(body);
    from_raw(&answer).unwrap()
}

fn assert_reads(key: &str, body: &str, answer: Answer, evidence: &[&str]) {
    let expected = evidence.iter().map(|text| (*text).to_owned()).collect();
    assert_eq!(
        read(&defect("`greet` gives no name", body), key),
        (answer, expected),
        "{body}"
    );
}

fn asked(labels: &[&str]) -> Vec<&'static str> {
    let record = from_raw(&raw_answer(labels)).unwrap();
    review(&record, crate::READINESS)
        .unwrap()
        .answered
        .iter()
        .map(|answered| answered.key)
        .filter(|key| ["defect-parts", "cause-apart"].contains(key))
        .collect()
}

#[test]
fn only_an_issue_with_the_defect_label_is_asked_about_its_defect() {
    assert_eq!(asked(&[crate::READY]), Vec::<&str>::new());
    for label in [crate::DEFECT, "Bug"] {
        assert_eq!(
            asked(&[crate::READY, label]),
            ["defect-parts", "cause-apart"]
        );
    }
}

#[test]
fn the_three_parts_are_present_when_each_heading_has_something_under_it() {
    assert_reads(
        "defect-parts",
        APART,
        Answer::Yes,
        &["## Observed", "## To reproduce", "## Expected"],
    );
    assert_reads(
        "defect-parts",
        "**Actual behavior:** no name.\n- Steps to reproduce: run it.\nExpected: a greeting.",
        Answer::Yes,
        &["**Actual behavior:**", "Steps to reproduce:", "Expected:"],
    );
}

#[test]
fn a_part_with_no_heading_or_nothing_under_it_is_not_present() {
    for (from, to, evidence) in [
        ("## Expected\n\nA greeting.", "", &[][..]),
        ("A greeting.", "", &["## Expected"]),
        (
            "A greeting.",
            "<!-- What should it do? -->",
            &["## Expected"],
        ),
        ("A greeting.", "-\n\n### Notes", &["## Expected"]),
        ("greet: no name", "", &["## Observed"]),
        ("## To reproduce", "## Notes", &[]),
    ] {
        assert!(APART.contains(from), "{from}");
        assert_reads(
            "defect-parts",
            &APART.replace(from, to),
            Answer::No,
            evidence,
        );
    }
    let in_code = format!("```\n{}\n```", APART.replace("```", ""));
    assert_reads("defect-parts", &in_code, Answer::No, &[]);
}

#[test]
fn a_cause_under_its_own_heading_after_the_rest_is_kept_apart() {
    assert_reads("cause-apart", APART, Answer::Yes, &["## Suspected cause"]);
    let pasted = APART.replace("greet: no name", "failed because the cache is stale");
    assert_reads("cause-apart", &pasted, Answer::Yes, &["## Suspected cause"]);
}

#[test]
fn a_cause_that_leads_or_is_said_again_elsewhere_is_not_kept_apart() {
    let leads = format!("## Cause\n\nThe cache is stale.\n\n{APART}");
    assert_reads("cause-apart", &leads, Answer::No, &["## Cause"]);
    let again = APART.replace("A greeting.", "A greeting, but the\ncache is stale.");
    assert_reads(
        "cause-apart",
        &again,
        Answer::No,
        &["A greeting, but the cache is stale."],
    );
    let title = "Greeting: the cache is stale";
    assert_eq!(
        read(&defect(title, APART), "cause-apart"),
        (Answer::No, vec![title.to_owned()])
    );
}

#[test]
fn a_cause_before_what_was_observed_is_not_kept_apart() {
    for (body, evidence) in [
        (
            "## To reproduce\n\nRun `greet`.\n\n## Suspected cause\n\nThe cache is stale.\n\n## Observed\n\nNo name.\n\n## Expected\n\nA greeting.",
            "## Suspected cause",
        ),
        (
            "## Expected\n\nA greeting.\n\n## Cause\n\nThe cache is stale.\n\n## Observed\n\n```\nno name\n```",
            "## Cause",
        ),
        (
            "## Cause\n\nThe cache is stale.\n\n## Expected\n\nA greeting.",
            "## Cause",
        ),
    ] {
        assert_reads("cause-apart", body, Answer::No, &[evidence]);
    }
    for body in [
        "## Expected\n\nA greeting.\n\n## Cause\n\nThe cache is stale.",
        "## Cause\n\n## Observed\n\nNo name.\n\n## Cause\n\nThe cache is stale.",
    ] {
        assert_reads("cause-apart", body, Answer::Yes, &["## Cause"]);
    }
}

#[test]
fn one_sentence_of_the_cause_said_again_is_not_kept_apart() {
    let title = "The cache is stale";
    for cause in [
        "The cache is stale. `load` never clears it.",
        "`load` never clears it. The cache is stale.",
        "`load. all` is wrong! The cache\nis stale. It is never cleared.",
        "**The cache is stale.** `load` never clears it.",
        "- The cache is stale.",
        "1. `load` never clears it.\n2. The cache is stale. It grows.",
        "> - [ ] The cache is stale.",
    ] {
        let body = APART.replace("The cache is stale.", cause);
        assert_eq!(
            read(&defect(title, &body), "cause-apart"),
            (Answer::No, vec![title.to_owned()]),
            "{body}"
        );
        assert_reads("cause-apart", &body, Answer::Yes, &["## Suspected cause"]);
        let again = "A greeting. The cache is stale.";
        assert_reads(
            "cause-apart",
            &body.replace("A greeting.", again),
            Answer::No,
            &[again],
        );
    }
}

#[test]
fn one_word_among_the_sentences_of_a_cause_may_be_said_elsewhere() {
    let body = APART.replace("The cache is stale.", "Greeting? The cache is stale.");
    assert_reads("cause-apart", &body, Answer::Yes, &["## Suspected cause"]);
}

#[test]
fn whether_a_cause_is_stated_outside_its_heading_is_unknown() {
    let (without, _) = APART.split_once("## Suspected cause").unwrap();
    assert_reads("cause-apart", without, Answer::Unknown, &[]);
    for body in [without, APART] {
        assert_reads(
            "cause-apart",
            &body.replace("A greeting.", "A greeting, because a name was given."),
            Answer::Unknown,
            &["A greeting, because a name was given."],
        );
    }
}

#[test]
fn the_evidence_links_the_issue() {
    let review = review(&defect("Greet", APART), crate::READINESS).unwrap();
    let expected = format!(r###""## Suspected cause" in {ISSUE}"###);
    assert!(review.to_string().contains(&expected), "{review}");
}
