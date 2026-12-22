use wf::Value;

use super::*;

const FAKE_GH: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]


def read(name):
    with open(os.path.join(here, name)) as file:
        return file.read()


def flag(name):
    return args[args.index(name) + 1]


with open(os.path.join(here, "calls"), "a") as calls:
    calls.write(json.dumps(args) + "\n")
issues = json.loads(read("issues"))
if args[:2] == ["issue", "list"]:
    wanted = flag("--state").upper()
    print(json.dumps([i for i in issues if wanted in ("ALL", i["state"])]))
elif args[:2] == ["issue", "create"]:
    number = len(issues) + 1
    labels = [{"name": args[n + 1]} for n, arg in enumerate(args) if arg == "--label"]
    issues.append({
        "number": number,
        "title": flag("--title"),
        "body": flag("--body"),
        "state": "OPEN",
        "labels": labels,
        "createdAt": read("now"),
    })
    with open(os.path.join(here, "issues"), "w") as file:
        json.dump(issues, file)
    print(f"https://github.test/o/r/issues/{number}")
else:
    sys.exit(1)
"#;
const MORNING: &str = "2026-01-05T01:00:00Z";
const NIGHT: &str = "2026-01-05T23:59:59Z";
const NEXT_DAY: &str = "2026-01-06T00:00:00Z";
const ON: Proposals = Proposals {
    on: true,
    ..PROPOSALS
};

struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new() -> Fake {
        let fake = Fake {
            dir: tempfile::tempdir().unwrap(),
        };
        os::write_program(fake.at("gh"), FAKE_GH).unwrap();
        fake.holds(&json!([]));
        fake
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn holds(&self, issues: &Value) {
        std::fs::write(self.at("issues"), issues.to_string()).unwrap();
    }

    fn issues(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.at("issues")).unwrap()).unwrap()
    }

    fn calls(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.at("calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn creates(&self) -> usize {
        self.calls()
            .iter()
            .filter(|call| call[1] == "create")
            .count()
    }

    fn files(&self, proposals: Proposals, draft: &Draft, now: &str) -> Result<String> {
        std::fs::write(self.at("now"), now).unwrap();
        let mut gh = Gh {
            program: self.at("gh"),
            ..Gh::default()
        };
        gh.backoff.file = Some(self.at("github.json"));
        proposals.file(
            &gh,
            self.dir.path(),
            "o/r",
            self.dir.path(),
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
    let off = Proposals { on: false, ..ON };
    let why = fake
        .files(off, &draft("Sweep the hall", "dust"), MORNING)
        .unwrap_err()
        .to_string();
    assert!(why.contains("(#642)"), "{why}");
    assert!(fake.calls().is_empty());
}
