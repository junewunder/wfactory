#![allow(clippy::unwrap_used)]

use wf::json;

use super::*;
use crate::intake::issues::fake::Fake;

const QUIET: &str = "The bell is quiet:\n\n    ring()\n";
const DARK: &str = "The lamp is dark.";
const SHOWN: &str = "What the later reviews of \"Greet sooner\" set aside (#100)";

fn files(fake: &Fake, findings: &[&str]) -> Result<String, String> {
    let work = Work {
        at: IssueRef {
            repo: String::from("o/r"),
            number: 42,
        },
        title: String::from("Greet sooner"),
        unit: UnitId(7),
    };
    let findings: Vec<String> = findings.iter().map(|one| (*one).to_owned()).collect();
    work.file(&fake.gh(), fake.root(), fake.root(), &findings)
        .map_err(|error| format!("{error:#}"))
        .map(|result| match result {
            FurtherFindings::Filed(filed) => filed,
            FurtherFindings::KeptLocal(why) => panic!("Expected an issue with write access: {why}"),
        })
}

#[test]
fn a_failed_lookup_or_an_unwritable_draft_still_fails_the_gather() {
    let fake = Fake::new();
    fake.holds("permission", &json!(123));
    let lookup = files(&fake, &[QUIET]).unwrap_err();
    assert!(lookup.contains("Draft kept at"), "{lookup}");

    let fake = Fake::new();
    fake.holds("permission", &json!("READ"));
    fake.holds("drafts", &json!("a file in the way"));
    let storage = files(&fake, &[QUIET]).unwrap_err();
    assert!(storage.contains("cannot keep the draft"), "{storage}");
    assert!(fake.writes().is_empty());
}

#[test]
fn filing_again_after_a_lost_answer_leaves_one_issue_under_the_work_and_no_comment() {
    let both = [QUIET, DARK];
    for write in [1, 2] {
        let fake = Fake::new();
        fake.holds("fault", &json!({"write": write, "lands": true}));
        files(&fake, &both).unwrap_err();
        assert_eq!(files(&fake, &both).unwrap(), SHOWN);
        assert_eq!(fake.held("issues").as_array().unwrap().len(), 1);
        assert_eq!(fake.held("links"), json!({"issues/42/sub_issues": [9100]}));
        assert!(!fake.at("comments").exists(), "write {write}");
    }
}

#[test]
fn what_a_later_review_adds_is_a_comment_on_the_same_issue() {
    let fake = Fake::new();
    files(&fake, &[QUIET]).unwrap();
    assert_eq!(files(&fake, &[QUIET, DARK]).unwrap(), SHOWN);
    assert_eq!(fake.held("issues").as_array().unwrap().len(), 1);
    let comments = fake.held("comments");
    let said = comments[0][1].as_str().unwrap();
    assert!(said.contains(DARK) && !said.contains("quiet"), "{said}");
    assert_eq!(comments.as_array().unwrap().len(), 1);
}
