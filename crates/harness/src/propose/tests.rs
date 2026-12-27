pub mod fake;

use wf::Value;

use self::fake::Fake;
use super::*;

const MORNING: &str = "2026-01-05T01:00:00Z";
const NIGHT: &str = "2026-01-05T23:59:59Z";
const NEXT_DAY: &str = "2026-01-06T00:00:00Z";

impl Fake {
    fn files(&self, draft: &Draft, now: &str) -> Result<String> {
        PROPOSALS.file(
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
        let why = self.files(draft, now).unwrap_err().to_string();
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
fn a_draft_is_filed_with_no_label_and_its_source_key_last() {
    let fake = Fake::new();
    let url = fake
        .files(&draft("Sweep the hall", "dust"), MORNING)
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
        ]
    );
    assert_eq!(fake.issues()[0]["labels"], json!([]));
}

#[test]
fn a_second_draft_waits_for_the_next_utc_day() {
    let fake = Fake::new();
    fake.files(&draft("Sweep the hall", "dust"), MORNING)
        .unwrap();
    let second = draft("Oil every hinge", "squeak");
    let why = fake.refuses(&second, NIGHT);
    assert!(why.contains("the cap of 1 proposed a day"), "{why}");
    fake.files(&second, NEXT_DAY).unwrap();
}

#[test]
fn an_issue_counts_toward_the_cap_by_its_source_line_whatever_its_labels() {
    let from_a_source = draft("Oil every hinge", "squeak").body();
    for labels in [
        json!([]),
        json!([{"name": "proposed"}]),
        json!([{"name": crate::READY}]),
    ] {
        for (body, counts) in [(from_a_source.as_str(), true), ("It squeaks.", false)] {
            let fake = Fake::new();
            let mut other = issue("Oil every hinge", body, "OPEN");
            other["createdAt"] = json!(MORNING);
            other["labels"] = labels.clone();
            fake.holds(&json!([other]));
            let filed = fake.files(&draft("Sweep the hall", "dust"), NIGHT);
            assert_eq!(filed.is_err(), counts, "{labels} {body}: {filed:?}");
        }
    }
}

#[test]
fn a_source_the_owner_closed_is_never_proposed_again() {
    let fake = Fake::new();
    fake.files(&draft("Sweep the hall", "dust"), MORNING)
        .unwrap();
    let mut issues = fake.issues();
    issues[0]["state"] = json!("CLOSED");
    let edited = issues[0]["body"].as_str().unwrap().replace('\n', "\r\n");
    issues[0]["body"] = json!(format!("{edited}\r\n\r\nNot worth it."));
    fake.holds(&issues);

    let why = fake.refuses(&draft("Clean another room", "dust"), NEXT_DAY);
    assert!(why.contains("issue #1 (closed)"), "{why}");
    fake.files(&draft("Clean another room", "dust-2"), NEXT_DAY)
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
    fake.files(&again, MORNING).unwrap();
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
    fake.files(&second, MORNING).unwrap();
}

#[test]
fn titles_are_close_from_four_shared_words_in_five() {
    assert!(close("one two three four", "five four three two one"));
    assert!(!close("one two three", "four three two one"));
    assert!(!close("Sweep the hall", "Sweep the stairs"));
    assert!(!close("?", "!"));
}

#[test]
fn a_draft_that_asks_for_a_label_is_refused_before_any_gh_call() {
    let fake = Fake::new();
    for label in ["wf-ready", "wf-experiment", "WF-Ready", "bug", "proposed"] {
        let asks = Draft {
            labels: vec![label.into()],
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
fn a_scheduled_proposal_needs_write_access_even_when_the_factory_has_a_terminal() {
    let fake = crate::intake::issues::fake::Fake::new();
    fake.holds("permission", &json!("READ"));
    let proposal = draft("Sweep the hall", "dust");
    let why = PROPOSALS
        .file_first_new(
            &fake.gh(),
            fake.root(),
            "o/r",
            fake.root(),
            std::iter::once(Ok(proposal)),
            MORNING.parse().unwrap(),
        )
        .unwrap_err()
        .to_string();
    let path = why.split_once("Draft kept at ").unwrap().1;
    let kept = Draft::read(Path::new(path)).unwrap();
    assert_eq!(kept.source_key, "dust");
    assert_eq!(kept.body, "Three sessions met it.\n");
    assert_eq!(
        fake.calls().len(),
        1,
        "Check permission before any proposal call"
    );
    assert!(fake.writes().is_empty());
}

#[test]
fn a_marked_defect_gets_the_bug_label_and_leaves_the_days_proposal_free() {
    let fake = Fake::new();
    let named = Named::Defect("missing");
    let defect = Draft::new(
        "The names are missing".into(),
        issue_reading::voice::marked_as("No names.", wf::UnitId(7), named),
        named.to_string(),
    );
    fake.files(&defect, MORNING).unwrap();
    assert_eq!(fake.issues()[0]["labels"], json!([{"name": crate::DEFECT}]));
    fake.files(&draft("Sweep the hall", "dust"), NIGHT).unwrap();
    let unmatched = Draft {
        source_key: Named::Defect("different").to_string(),
        title: "Oil every hinge".into(),
        ..defect
    };
    let why = fake.refuses(&unmatched, NIGHT);
    assert!(why.contains("the cap of 1 proposed a day"), "{why}");
}
