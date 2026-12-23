use std::path::PathBuf;
use std::time::Duration;

use wf::{Gh, UnitId, Value, WordsFrom, json};

use crate::READY;
use crate::intake::split::tests::{check, two_pieces};
use crate::intake::voice::{Voice, marked_as_piece};
use crate::intake::{marked, marked_by};

const FAKE_GH: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]


def load(name, otherwise):
    try:
        with open(os.path.join(here, name)) as file:
            return json.load(file)
    except FileNotFoundError:
        return otherwise


def save(name, value):
    with open(os.path.join(here, name), "w") as file:
        json.dump(value, file)


def fields(flag):
    pairs = [args[n + 1] for n, arg in enumerate(args) if arg == flag]
    return dict(pair.split("=", 1) for pair in pairs)


def refuse(why):
    print(f"gh: {why}", file=sys.stderr)
    sys.exit(1)


save("calls", load("calls", []) + [args])
issues = load("issues", [])
links = load("links", {})
path = next((arg for arg in args if arg.startswith("repos/o/r/")), "").removeprefix("repos/o/r/")
path = path.split("?")[0]
if args[:2] == ["api", "graphql"]:
    account = lambda login: {"login": login, "__typename": "User"}
    nodes = [
        {"id": i["node_id"], "author": account(i["by"]), "editor": None, "lastEditedAt": None}
        for i in issues
        if any(arg == f"ids[]={i['node_id']}" for arg in args)
    ]
    print(json.dumps({"data": {"viewer": account("keeper"), "nodes": nodes}}))
elif "POST" not in args:
    if "--paginate" not in args:
        refuse("a list was read without all its pages")
    listed = issues if path == "issues" else [i for i in issues if i["id"] in links.get(path, [])]
    print("".join(json.dumps([i]) for i in listed) or "[]")
else:
    fault = load("fault", {})
    fault["write"] = fault.get("write", 0) - 1
    save("fault", fault)
    if fault["write"] == 0 and not fault["lands"]:
        refuse("HTTP 422: refused")
    if path == "issues":
        sent = fields("-f")
        number = 100 + len(issues)
        made = {
            "id": 9000 + number,
            "node_id": f"I_{number}",
            "number": number,
            "title": sent["title"],
            "body": sent["body"],
            "labels": [{"name": sent["labels[]"]}],
            "by": "keeper",
        }
        save("issues", issues + [made])
        print(json.dumps(made))
    else:
        (added,) = fields("-F").values()
        there = links.setdefault(path, [])
        if int(added) in there:
            refuse("HTTP 422: the link is there already")
        there.append(int(added))
        save("links", links)
    if fault["write"] == 0:
        refuse("the answer was lost")
"#;
const UNIT: UnitId = UnitId(7);
const FILED: [&str; 2] = [
    "Read the greeting from a file (#100)",
    "Greet before the page loads (#101)",
];
const UNDER_THE_SPLIT: &str = "repos/o/r/issues/42/sub_issues";
const BLOCKERS_OF_SOONER: &str = "repos/o/r/issues/101/dependencies/blocked_by";

struct Fake {
    dir: tempfile::TempDir,
    words_from: WordsFrom,
}

impl Fake {
    fn new() -> Fake {
        let fake = Fake {
            dir: tempfile::tempdir().unwrap(),
            words_from: WordsFrom::SignedInAccount,
        };
        os::write_program(fake.at("gh"), FAKE_GH).unwrap();
        fake
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn holds(&self, name: &str, value: &Value) {
        std::fs::write(self.at(name), value.to_string()).unwrap();
    }

    fn held(&self, name: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.at(name)).unwrap()).unwrap()
    }

    fn files(&self, split: Value, unit: UnitId) -> Result<Vec<String>, String> {
        let gh = Gh {
            program: self.at("gh"),
            words_from: self.words_from,
            backoff: lane::Backoff {
                file: Some(self.at("github.json")),
                patience: Duration::ZERO,
                ..lane::Backoff::default()
            },
            ..Gh::default()
        };
        check(split)
            .unwrap()
            .file(&gh, self.dir.path(), unit)
            .map_err(|error| format!("{error:#}"))
    }

    fn calls(&self) -> Vec<Vec<String>> {
        serde_json::from_value(self.held("calls")).unwrap()
    }

    fn writes(&self) -> Vec<Vec<String>> {
        let writes = |call: &Vec<String>| call.iter().any(|arg| arg == "POST");
        self.calls().into_iter().filter(writes).collect()
    }

    fn links_written(&self) -> Vec<(String, String)> {
        self.writes()
            .into_iter()
            .filter(|call| call.iter().any(|arg| arg == "-F"))
            .map(|call| (call[4].clone(), call[6].clone()))
            .collect()
    }
}

fn link(path: &str, field: &str) -> (String, String) {
    (path.to_owned(), field.to_owned())
}

fn someones_issue(number: u64, by: &str, body: &str) -> Value {
    json!({
        "id": 9000 + number,
        "node_id": format!("I_{number}"),
        "number": number,
        "title": "Someone's issue",
        "body": body,
        "labels": [],
        "by": by
    })
}

#[test]
fn two_pieces_become_proposed_sub_issues_and_the_second_is_natively_blocked_by_the_first() {
    let fake = Fake::new();
    assert_eq!(fake.files(two_pieces(), UNIT).unwrap(), FILED);

    let issues = fake.held("issues");
    let rendered = check(two_pieces()).unwrap().render();
    assert_eq!(issues.as_array().unwrap().len(), rendered.len());
    for (issue, piece) in issues.as_array().unwrap().iter().zip(&rendered) {
        assert_eq!(issue["labels"], json!([{"name": "proposed"}]));
        let body = issue["body"].as_str().unwrap();
        assert!(body.ends_with(&piece.body), "{body}");
        assert!(
            body.contains(&format!("piece {} of #42", piece.key)),
            "{body}"
        );
        assert_eq!(marked_by(body), Some(UNIT));
        assert_eq!(Voice::of(body, "OWNER"), Voice::Factory);
    }
    assert_eq!(
        fake.links_written(),
        [
            link(UNDER_THE_SPLIT, "sub_issue_id=9100"),
            link(UNDER_THE_SPLIT, "sub_issue_id=9101"),
            link(BLOCKERS_OF_SOONER, "issue_id=9100"),
        ],
        "Link the pieces with GitHub's own sub-issue and blocked-by links: an order in prose holds no lane back"
    );
    assert!(
        !fake.calls().concat().iter().any(|arg| arg.contains(READY)),
        "Only the owner admits work, so no call may carry {READY}"
    );
}

#[test]
fn after_a_failure_at_the_blocker_link_a_second_run_adds_only_that_link() {
    let fake = Fake::new();
    fake.holds("fault", &json!({"write": 5, "lands": false}));
    let why = fake.files(two_pieces(), UNIT).unwrap_err();
    assert!(why.contains("HTTP 422"), "{why}");
    let before = fake.writes().len();

    assert_eq!(fake.files(two_pieces(), UnitId(8)).unwrap(), FILED);
    let again = fake.writes().split_off(before);
    assert_eq!(
        again,
        [[
            "api",
            "--silent",
            "-X",
            "POST",
            BLOCKERS_OF_SOONER,
            "-F",
            "issue_id=9100"
        ]]
    );
}

#[test]
fn a_run_stopped_at_any_write_is_finished_by_the_next_with_nothing_filed_or_linked_twice() {
    let whole = Fake::new();
    whole.files(two_pieces(), UNIT).unwrap();
    let writes = whole.writes().len();
    for write in 1..=writes {
        for lands in [false, true] {
            let fake = Fake::new();
            fake.holds("fault", &json!({"write": write, "lands": lands}));
            fake.files(two_pieces(), UNIT).unwrap_err();
            assert_eq!(fake.files(two_pieces(), UNIT).unwrap(), FILED);
            for name in ["issues", "links"] {
                assert_eq!(
                    fake.held(name),
                    whole.held(name),
                    "write {write}, lands: {lands}"
                );
            }
            let done = fake.writes().len();
            fake.files(two_pieces(), UNIT).unwrap();
            assert_eq!(fake.writes().len(), done, "a finished split writes nothing");
        }
    }
}

#[test]
fn a_piece_the_owner_renamed_and_closed_is_reused_under_its_new_title() {
    let fake = Fake::new();
    fake.files(two_pieces(), UNIT).unwrap();
    let mut issues = fake.held("issues");
    issues[0]["title"] = json!("Load the greeting");
    issues[0]["state"] = json!("closed");
    issues[0]["body"] = json!(issues[0]["body"].as_str().unwrap().replace('\n', "\r\n"));
    fake.holds("issues", &issues);
    let before = fake.writes().len();
    assert_eq!(
        fake.files(two_pieces(), UNIT).unwrap(),
        ["Load the greeting (#100)", FILED[1]]
    );
    assert_eq!(fake.writes().len(), before);
}

#[test]
fn a_need_named_twice_is_linked_once() {
    let fake = Fake::new();
    let mut split = two_pieces();
    split["pieces"][1]["needs"] = json!(["file", "file"]);
    fake.files(split, UNIT).unwrap();
    assert_eq!(fake.links_written().len(), 3);
}

#[test]
fn only_an_issue_the_factory_filed_for_this_split_is_taken_for_a_piece() {
    let piece_mark = |piece: &str| marked_as_piece("Text.", UNIT, piece);
    let mut pull_request = someones_issue(4, "keeper", &piece_mark("file of #42"));
    pull_request["pull_request"] = json!({"url": "https://github.test/o/r/pull/4"});
    let mut unwritten = someones_issue(5, "keeper", "");
    unwritten["body"] = json!(null);
    let others = [
        someones_issue(1, "stranger", &piece_mark("file of #42")),
        someones_issue(2, "keeper", &piece_mark("file of #142")),
        someones_issue(3, "keeper", &marked("piece file of #42", UNIT)),
        pull_request,
        unwritten,
    ];
    let fake = Fake::new();
    fake.holds("issues", &json!(others));
    assert_eq!(
        fake.files(two_pieces(), UNIT).unwrap(),
        [
            "Read the greeting from a file (#105)",
            "Greet before the page loads (#106)"
        ]
    );
}
