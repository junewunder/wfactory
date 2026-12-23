pub mod fake;

use wf::Value;

use self::fake::{Fake, ON};
use super::*;

const MORNING: &str = "2026-01-05T01:00:00Z";
const NIGHT: &str = "2026-01-05T23:59:59Z";
const NEXT_DAY: &str = "2026-01-06T00:00:00Z";

impl Fake {
    fn files(&self, proposals: Proposals, draft: &Draft, now: &str) -> Result<String> {
        proposals.file(
            &self.gh(now),
            self.path(),
            "o/r",
            self.path(),
            draft,
            now.parse().unwrap(),
        )
    }

    fn refuses(&self, draft: &Draft, now: &str) -> String {
        let before = self.creates();
        let why = self.files(ON, draft, now).unwrap_err().to_string();
        assert_eq!(self.creates(), before, "{why}");
        why
    }
}

fn draft(title: &str, source_key: &str) -> Draft {
    Draft {
        title: title.into(),
        body: "Three sessions met it.\n".into(),
        source_key: source_key.into(),
        labels: Vec::new(),
    }
}

fn issue(title: &str, body: &str, state: &str) -> Value {
    json!({"number": 1, "title": title, "body": body, "state": state, "labels": [], "createdAt": "2026-01-01T00:00:00Z"})
}

#[test]
fn a_draft_is_filed_with_the_label_proposed_alone_and_its_source_key_last() {
    let fake = Fake::new();
    let url = fake
        .files(ON, &draft("Sweep the hall", "dust"), MORNING)
        .unwrap();
    assert_eq!(url, "https://github.test/o/r/issues/1");
    let calls = fake.calls();
    assert_eq!(
        calls.last().unwrap(),
        &[
            "issue",
            "create",
            "--repo",
            "o/r",
            "--title",
            "Sweep the hall",
            "--body",
            "Three sessions met it.\n\nProposed by wfactory from the source key: dust",
            "--label",
            "proposed",
        ]
    );
    assert_eq!(fake.issues()[0]["labels"], json!([{"name": "proposed"}]));
}

#[test]
fn a_second_draft_waits_for_the_next_utc_day() {
    let fake = Fake::new();
    fake.files(ON, &draft("Sweep the hall", "dust"), MORNING)
        .unwrap();
    let second = draft("Oil every hinge", "squeak");
    let why = fake.refuses(&second, NIGHT);
    assert!(why.contains("the cap of 1 proposed a day"), "{why}");
    fake.files(ON, &second, NEXT_DAY).unwrap();
}

#[test]
fn an_issue_without_the_label_does_not_count_toward_the_cap() {
    let fake = Fake::new();
    let mut other = issue("Oil every hinge", "", "OPEN");
    other["createdAt"] = json!(MORNING);
    fake.holds(&json!([other]));
    fake.files(ON, &draft("Sweep the hall", "dust"), NIGHT)
        .unwrap();
}

#[test]
fn a_source_the_owner_closed_is_never_proposed_again() {
    let fake = Fake::new();
    fake.files(ON, &draft("Sweep the hall", "dust"), MORNING)
        .unwrap();
    let mut issues = fake.issues();
    issues[0]["state"] = json!("CLOSED");
    let edited = issues[0]["body"].as_str().unwrap().replace('\n', "\r\n");
    issues[0]["body"] = json!(format!("{edited}\r\n\r\nNot worth it."));
    fake.holds(&issues);

    let why = fake.refuses(&draft("Clean another room", "dust"), NEXT_DAY);
    assert!(why.contains("issue #1 (closed)"), "{why}");
    fake.files(ON, &draft("Clean another room", "dust-2"), NEXT_DAY)
        .unwrap();
}

#[test]
fn a_title_close_to_an_open_one_is_refused_and_to_a_closed_one_is_not() {
    let fake = Fake::new();
    let again = draft("the Hall: SWEEP", "dust");
    fake.holds(&json!([issue("Sweep the hall", "", "OPEN")]));
    let why = fake.refuses(&again, MORNING);
    assert!(why.contains("open issue #1"), "{why}");

    fake.holds(&json!([issue("Sweep the hall", "", "CLOSED")]));
    fake.files(ON, &again, MORNING).unwrap();
}

#[test]
fn close_titles_that_each_hold_the_source_of_their_own_proposal_are_told_apart() {
    let fake = Fake::new();
    let title = |key: &str| format!("Sweep under every bed in the long hall ({key})");
    let first = title("dust-1");
    let second = draft(&title("dust-2"), "dust-2");
    assert!(close(&first, &second.title));
    fake.holds(&json!([issue(&first, "", "OPEN")]));
    let why = fake.refuses(&second, MORNING);
    assert!(why.contains("open issue #1"), "{why}");

    let proposed = draft(&first, "dust-1").body();
    fake.holds(&json!([issue(&second.title, &proposed, "OPEN")]));
    let why = fake.refuses(&second, MORNING);
    assert!(why.contains("open issue #1"), "{why}");

    fake.holds(&json!([issue(&first, &proposed, "OPEN")]));
    fake.files(ON, &second, MORNING).unwrap();
}

#[test]
fn titles_are_close_from_four_shared_words_in_five() {
    assert!(close("one two three four", "five four three two one"));
    assert!(!close("one two three", "four three two one"));
    assert!(!close("Sweep the hall", "Sweep the stairs"));
    assert!(!close("?", "!"));
}

#[test]
fn a_draft_that_asks_for_another_label_is_refused_before_any_gh_call() {
    let fake = Fake::new();
    for label in ["wf-ready", "wf-experiment", "WF-Ready", "bug"] {
        let asks = Draft {
            labels: vec![PROPOSED.into(), label.into()],
            ..draft("Sweep the hall", "dust")
        };
        let why = fake.refuses(&asks, MORNING);
        assert!(
            why.contains(&format!("asks for the label {label}")),
            "{why}"
        );
    }
    assert!(fake.calls().is_empty());
}

#[test]
fn a_draft_whose_source_could_not_be_found_again_is_refused() {
    let fake = Fake::new();
    for key in ["", " dust", "dust\nmore"] {
        let why = fake.refuses(&draft("Sweep the hall", key), MORNING);
        assert!(why.contains("source_key must be one line"), "{why}");
    }
    let claims_another = Draft {
        body: draft("Oil every hinge", "squeak").body(),
        ..draft("Sweep the hall", "dust")
    };
    let why = fake.refuses(&claims_another, MORNING);
    assert!(why.contains("would claim another source"), "{why}");
    assert!(fake.calls().is_empty());
}

#[test]
fn switched_off_it_names_the_decision_and_makes_no_gh_call() {
    let fake = Fake::new();
    let why = fake
        .files(ON.switched_off(), &draft("Sweep the hall", "dust"), MORNING)
        .unwrap_err()
        .to_string();
    assert!(why.contains("(#642)"), "{why}");
    assert!(fake.calls().is_empty());
}
