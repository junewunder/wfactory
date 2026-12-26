#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::Duration;

use wf::{Gh, IssueRef, Trusted, UnitId, Value, json};

use super::voice::{Named, Voice, marked, marked_as, marked_by, named_in_mark};
use super::{ASSOCIATION_QUERY, Assignment, ParentAnswer};
use crate::chosen_tests::CheckedBy;
use crate::red_base::RedBase;
use issue_reading::Reason;

const GH_PRINTS_THE_ASKED_FIELDS: &str = r#"#!/bin/sh
set -e
cd "$(dirname "$0")"
echo "$*" >> calls
if [ "$1" = api ]; then
    [ "$*" = "api graphql -f $(cat association-query) -f id=I_42" ]
    exec cat association
fi
case "$3" in
https://github.test/*)
    at="${3#https://github.test/}"
    at="${at%/issues/*}/${at##*/}"
    fields="$5"
    ;;
*)
    at="$5/$3"
    fields="$7"
    ;;
esac
cd "$at"
if [ -f refused ]; then
    cat refused >&2
    exit 1
fi
separator='{'
IFS=,
for field in $fields; do
    printf '%s"%s":' "$separator" "$field"
    cat "$field"
    separator=,
done
printf '}'
"#;

pub fn raw_answer(labels: &[&str]) -> Value {
    let labels: Vec<Value> = labels
        .iter()
        .map(|name| json!({"id": "L_1", "name": name, "description": "", "color": "ededed"}))
        .collect();
    json!({
        "id": "I_42",
        "number": 42,
        "title": "Say hello",
        "body": "Greet the reader.",
        "state": "OPEN",
        "url": "https://github.test/o/r/issues/42",
        "labels": labels,
        "parent": linked(40),
        "subIssues": {"nodes": [linked(43)], "totalCount": 1},
        "blockedBy": {"nodes": [linked(41)], "totalCount": 1},
        "blocking": {"nodes": [linked(44), linked(45)], "totalCount": 2},
        "comments": [
            {
                "id": "IC_1",
                "author": {"login": "stranger"},
                "authorAssociation": "NONE",
                "body": "Say goodbye instead.",
                "createdAt": "2026-02-03T04:05:06Z",
                "includesCreatedEdit": true,
                "isMinimized": false,
                "minimizedReason": "",
                "reactionGroups": [],
                "url": "https://github.test/o/r/issues/42#issuecomment-1",
                "viewerDidAuthor": false
            },
            {
                "id": "IC_2",
                "author": {"login": "keeper"},
                "authorAssociation": "OWNER",
                "body": "Keep it to hello.",
                "createdAt": "2026-02-04T05:06:07Z",
                "includesCreatedEdit": false,
                "isMinimized": false,
                "minimizedReason": "",
                "reactionGroups": [],
                "url": "https://github.test/o/r/issues/42#issuecomment-2",
                "viewerDidAuthor": true
            }
        ]
    })
}

pub const WHY_IT_WAS_ASKED: &str = "Readers leave because nobody greets them.";

pub fn parent_answer() -> Value {
    json!({
        "id": "I_40",
        "title": "Make readers stay",
        "body": format!("  ## Why\r\n\r\n{WHY_IT_WAS_ASKED}\t\"Hé\" \\n 👋  \n\n"),
        "url": "https://github.test/o/r/issues/40"
    })
}

fn linked(number: u64) -> Value {
    json!({
        "id": format!("I_{number}"),
        "number": number,
        "state": "OPEN",
        "title": format!("Issue {number}"),
        "url": format!("https://github.test/o/r/issues/{number}")
    })
}

fn gathered_before_associations_were_kept() -> Value {
    let mut old = raw_answer(&[]);
    old.as_object_mut().unwrap().remove("id");
    old["labels"] = json!(["wf-ready"]);
    old["comments"] = json!([
        {
            "author": "stranger",
            "body": "Say goodbye instead.",
            "url": "https://github.test/o/r/issues/42#issuecomment-1"
        },
        {
            "author": "keeper",
            "body": "Keep it to hello.",
            "url": "https://github.test/o/r/issues/42#issuecomment-2"
        }
    ]);
    old
}

fn without_new_fields(mut record: Value) -> Value {
    record
        .as_object_mut()
        .unwrap()
        .remove("reasonForRequestNotWorkToDo");
    assert!(
        record
            .as_object_mut()
            .unwrap()
            .remove("bodyVoice")
            .is_some()
    );
    for field in ["commentsLeftOut", "linkedIssuesLeftOut"] {
        assert_eq!(
            record.as_object_mut().unwrap().remove(field),
            Some(json!(0))
        );
    }
    for comment in record["comments"].as_array_mut().unwrap() {
        let comment = comment.as_object_mut().unwrap();
        for field in ["association", "createdAt", "edited", "voice"] {
            assert!(comment.remove(field).is_some(), "{field} is not gathered");
        }
    }
    record
}

fn associated(association: &str) -> String {
    json!({"data": {"node": {"authorAssociation": association}}}).to_string()
}

fn from_raw_by(answer: &Value, association: &str) -> Result<Assignment, String> {
    Assignment::from_raw(
        &answer.to_string(),
        42,
        |_| Ok(ParentAnswer::Answered(parent_answer().to_string())),
        |_| Ok(Trusted::everything()),
        |_| Ok(associated(association)),
    )
}

pub fn from_raw(answer: &Value) -> Result<Assignment, String> {
    from_raw_by(answer, "OWNER")
}

fn from_text(answer: &str) -> Result<Assignment, String> {
    with_parent(answer, ParentAnswer::Answered(parent_answer().to_string()))
}

fn with_parent(answer: &str, parent: ParentAnswer) -> Result<Assignment, String> {
    Assignment::from_raw(
        answer,
        42,
        |_| Ok(parent),
        |_| Ok(Trusted::everything()),
        |_| Ok(associated("OWNER")),
    )
}

struct FakeGh {
    dir: tempfile::TempDir,
    gh: Gh,
}

impl FakeGh {
    fn new(issue: &Value) -> FakeGh {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("fake-gh");
        os::write_program(&program, GH_PRINTS_THE_ASKED_FIELDS).unwrap();
        let gh = Gh {
            program,
            backoff: lane::Backoff {
                file: Some(dir.path().join("github.json")),
                patience: Duration::ZERO,
                ..lane::Backoff::default()
            },
            ..Gh::on(lane::VirtualClock::new(wf::Timestamp::UNIX_EPOCH))
        };
        let fake = FakeGh { dir, gh };
        fake.writes(".", "association-query", ASSOCIATION_QUERY);
        fake.writes(".", "association", &associated("NONE"));
        fake.holds("fork/repo/42", issue);
        fake
    }

    fn holds(&self, at: &str, issue: &Value) {
        for (field, value) in issue.as_object().unwrap() {
            self.writes(at, field, &value.to_string());
        }
    }

    fn writes(&self, at: &str, field: &str, text: &str) {
        let issue = self.dir.path().join(at);
        std::fs::create_dir_all(&issue).unwrap();
        std::fs::write(issue.join(field), text).unwrap();
    }

    fn gathers(&self) -> Result<String, String> {
        let at = IssueRef {
            repo: String::from("fork/repo"),
            number: 42,
        };
        crate::assignment(
            &self.gh,
            self.dir.path(),
            &at,
            &RedBase::Strict,
            CheckedBy::WholeCheck,
        )
    }

    fn calls(&self) -> usize {
        let calls = std::fs::read_to_string(self.dir.path().join("calls")).unwrap();
        calls.lines().count()
    }
}

fn reason_in(gathered: &str) -> Value {
    let record: Value = serde_json::from_str(gathered).unwrap();
    record["reasonForRequestNotWorkToDo"].clone()
}

#[test]
fn a_sub_issue_is_gathered_with_its_parents_words_unchanged_as_the_reason() {
    let fake = FakeGh::new(&raw_answer(&[]));
    let parent = parent_answer();
    fake.holds("o/r/40", &parent);
    let gathered = fake.gathers().unwrap();
    assert!(
        gathered.contains(WHY_IT_WAS_ASKED),
        "Gather the parent's body, since its title does not state the reason: {gathered}"
    );
    assert_eq!(
        reason_in(&gathered),
        json!({"parentIssue": {
            "title": parent["title"],
            "body": parent["body"],
            "url": parent["url"],
        }})
    );
    let read = Assignment::from_gathered(&gathered).unwrap();
    assert_eq!(read.to_json().unwrap(), gathered);
}

#[test]
fn an_assignment_is_written_byte_for_byte_as_sessions_have_always_read_it() {
    let fake = FakeGh::new(&raw_answer(&["wf-ready"]));
    fake.holds("o/r/40", &parent_answer());
    assert_eq!(
        fake.gathers().unwrap(),
        include_str!("tests/assignment.json").trim_end()
    );
}

#[test]
fn an_issue_with_no_parent_is_gathered_as_before_with_no_call_for_a_parent() {
    let mut issue = raw_answer(&[]);
    issue["parent"] = Value::Null;
    let fake = FakeGh::new(&issue);
    let gathered = fake.gathers().unwrap();
    assert!(!gathered.contains("reasonForRequest"), "{gathered}");
    assert_eq!(
        fake.calls(),
        2,
        "Ask only for the issue and its author's association"
    );
}

#[test]
fn a_parent_gh_cannot_read_is_recorded_as_unread_with_what_gh_said() {
    const SAID: &str = "GraphQL: Could not resolve to an issue";
    let fake = FakeGh::new(&raw_answer(&[]));
    fake.writes("o/r/40", "refused", SAID);
    let reason = reason_in(&fake.gathers().unwrap());
    let why = reason["parentUnread"]["why"].as_str().unwrap();
    assert!(why.contains(SAID), "{why}");
    assert_eq!(reason.as_object().unwrap().len(), 1, "{reason}");
}

#[test]
fn a_rate_limit_on_the_parent_stops_the_gather_so_that_wf_waits_it_out() {
    const SAID: &str = "HTTP 403: API rate limit exceeded for user ID 1234.";
    let fake = FakeGh::new(&raw_answer(&[]));
    fake.writes("o/r/40", "refused", SAID);
    let why = fake.gathers().unwrap_err();
    assert!(why.contains(SAID), "{why}");
}

#[test]
fn a_server_error_on_the_parent_stops_the_gather_so_that_the_lanes_wait_it_out() {
    const SAID: &str = "HTTP 502: Bad Gateway (https://api.github.com/graphql)";
    let fake = FakeGh::new(&raw_answer(&[]));
    fake.writes("o/r/40", "refused", SAID);
    let why = fake.gathers().unwrap_err();
    assert!(why.contains(SAID), "{why}");
}

#[test]
fn a_parent_answered_incomplete_blank_or_as_another_issue_is_recorded_as_unread() {
    let with = |field: &str, value: Value| {
        let mut parent = parent_answer();
        parent[field] = value;
        parent
    };
    for (parent, says) in [
        (with("body", Value::Null), "body"),
        (with("body", json!("")), "blank"),
        (with("body", json!(" \r\n")), "blank"),
        (with("id", json!("I_39")), "I_39"),
        (json!({"id": "I_40"}), "`title`"),
    ] {
        let answered = ParentAnswer::Answered(parent.to_string());
        let read = with_parent(&raw_answer(&[]).to_string(), answered).unwrap();
        let Some(Reason::ParentUnread { why }) = read.reason else {
            panic!("{parent} was recorded as read");
        };
        assert!(why.contains(says), "{why}");
    }
}

fn refusal(answer: &Value) -> String {
    from_raw(answer).unwrap_err()
}

fn gathered_when_gh_prints(answer: &str) -> Result<String, String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("answer"), answer).unwrap();
    std::fs::write(dir.path().join("association"), associated("OWNER")).unwrap();
    let program = dir.path().join("fake-gh");
    os::write_program(
        &program,
        "#!/bin/sh\ncase \"$1\" in api) answer=association ;; *) answer=answer ;; esac\ncat \"$(dirname \"$0\")/$answer\"\n",
    )
    .unwrap();
    let gh = Gh {
        program,
        ..Gh::on(lane::VirtualClock::new(wf::Timestamp::UNIX_EPOCH))
    };
    let at = IssueRef {
        repo: String::from("fork/repo"),
        number: 42,
    };
    crate::assignment(
        &gh,
        dir.path(),
        &at,
        &RedBase::Strict,
        CheckedBy::WholeCheck,
    )
}

fn with(changes: &[(&str, Value)]) -> String {
    let mut answer = raw_answer(&[]);
    for (field, value) in changes {
        answer[*field] = value.clone();
    }
    answer.to_string()
}

#[test]
fn an_answer_that_cannot_carry_the_work_is_refused_by_its_fault_and_the_claimed_issue() {
    let blank_comment = {
        let mut comment = raw_answer(&[])["comments"][0].clone();
        comment["body"] = json!(" \n");
        json!([comment])
    };
    for (answer, fault) in [
        (String::new(), "the text is empty"),
        (String::from("\n"), "the text is empty"),
        (String::from("no issue here"), "not a complete issue"),
        (
            json!({"number": 42, "title": "", "body": ""}).to_string(),
            "not a complete issue: missing field",
        ),
        (
            with(&[("number", json!(8))]),
            "answered with issue 8 when issue 42 was claimed",
        ),
        (with(&[("title", json!(""))]), "its title is empty"),
        (with(&[("title", json!(" \t"))]), "its title is empty"),
        (
            with(&[("body", json!("")), ("comments", json!([]))]),
            "its body is empty",
        ),
        (
            with(&[("body", json!("\r\n")), ("comments", blank_comment)]),
            "its body is empty",
        ),
    ] {
        let why = gathered_when_gh_prints(&answer).unwrap_err();
        assert!(
            why.contains(fault) && why.contains("fork/repo#42"),
            "{answer:?}: {why}"
        );
    }
}

#[test]
fn an_answer_cut_off_anywhere_in_its_json_is_refused_as_cut_short_and_not_as_empty() {
    let whole = raw_answer(&["wf-ready"]).to_string();
    for end in 1..whole.len() {
        let why = from_text(&whole[..end]).unwrap_err();
        assert!(
            why.contains("cut short") && !why.contains("empty"),
            "{end}: {why}"
        );
    }
    let why = gathered_when_gh_prints(&whole[..whole.len() / 2]).unwrap_err();
    assert!(
        why.contains("cut short") && why.contains("fork/repo#42"),
        "{why}"
    );
}

#[test]
fn an_empty_body_with_one_comment_is_accepted() {
    let mut answer = raw_answer(&[]);
    answer["body"] = json!("");
    answer["comments"].as_array_mut().unwrap().truncate(1);
    let gathered = gathered_when_gh_prints(&answer.to_string()).unwrap();
    let read = Assignment::from_gathered(&gathered).unwrap();
    assert_eq!(read.comments[0].body, "Say goodbye instead.");
}

#[test]
fn the_claimed_issue_is_gathered_with_who_wrote_each_comment_and_when() {
    let fake = FakeGh::new(&raw_answer(&["wf-ready"]));
    fake.holds("o/r/40", &parent_answer());

    let log = fake.dir.path().join("log.db");
    let (layer, guard) =
        logdb::open(&log, "intake".into(), |error| panic!("cannot log: {error}")).unwrap();
    let gathered = test_log::captured_by(layer, || fake.gathers().unwrap());
    drop(guard);
    let reviewed = logdb::Reader::open(&log, None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some("readiness.reviewed".into()),
            limit: 10,
            ..logdb::Filter::default()
        })
        .unwrap();
    assert_eq!(reviewed.len(), 1, "a gather logs one readiness review");
    let counts = ["yes", "no", "unknown"].map(|answer| reviewed[0].fields[answer].as_u64());
    assert_eq!(counts, [Some(2), Some(7), Some(0)]);

    let read = Assignment::from_gathered(&gathered).unwrap();
    assert_eq!(read.body_voice, Some(Voice::SomeoneElse));
    let comments: Vec<_> = read
        .comments
        .iter()
        .map(|comment| {
            (
                comment.author.as_deref().unwrap(),
                comment.association.as_deref().unwrap(),
                comment.created_at.unwrap(),
                comment.edited.unwrap(),
            )
        })
        .collect();
    assert_eq!(
        comments,
        [
            (
                "stranger",
                "NONE",
                "2026-02-03T04:05:06Z".parse().unwrap(),
                true
            ),
            (
                "keeper",
                "OWNER",
                "2026-02-04T05:06:07Z".parse().unwrap(),
                false
            ),
        ]
    );
    assert_eq!(
        without_new_fields(serde_json::from_str(&gathered).unwrap()),
        gathered_before_associations_were_kept(),
        "keep the names and shapes the fields had, since files gathered earlier are still read"
    );
}

#[test]
fn a_file_gathered_before_associations_were_kept_reads_with_them_unknown() {
    let old = gathered_before_associations_were_kept();
    let read = Assignment::from_gathered(&old.to_string()).unwrap();
    let authors: Vec<_> = read
        .comments
        .iter()
        .map(|comment| comment.author.as_deref().unwrap())
        .collect();
    assert_eq!(authors, ["stranger", "keeper"]);
    assert_eq!(read.red_base, RedBase::Strict);
    assert_eq!(read.body_voice, None);
    for comment in &read.comments {
        assert_eq!(comment.association, None);
        assert_eq!(comment.created_at, None);
        assert_eq!(comment.edited, None);
        assert_eq!(comment.voice, None);
    }
    let again = Assignment::from_gathered(&read.to_json().unwrap()).unwrap();
    assert_eq!(again, read);
}

#[test]
fn an_answer_without_a_field_is_refused_by_its_name() {
    let whole = raw_answer(&[]);
    for field in whole.as_object().unwrap().keys() {
        let mut answer = whole.clone();
        answer.as_object_mut().unwrap().remove(field);
        let why = refusal(&answer);
        assert!(why.contains(&format!("`{field}`")), "{why}");
    }
    for field in [
        "author",
        "authorAssociation",
        "createdAt",
        "includesCreatedEdit",
    ] {
        let mut answer = whole.clone();
        answer["comments"][1].as_object_mut().unwrap().remove(field);
        let why = refusal(&answer);
        assert!(
            why.contains("comments[1]") && why.contains(&format!("`{field}`")),
            "{why}"
        );
    }
    let mut answer = whole.clone();
    answer["comments"] = Value::Null;
    let why = refusal(&answer);
    assert!(why.contains("comments"), "{why}");
}

#[test]
fn a_list_shorter_than_its_total_is_refused_by_its_name() {
    for field in ["subIssues", "blockedBy", "blocking"] {
        let mut answer = raw_answer(&[]);
        answer[field]["totalCount"] = json!(3);
        let why = refusal(&answer);
        assert!(
            why.contains(&format!("`{field}`")) && why.contains("of 3"),
            "{why}"
        );
    }
}

#[test]
fn complete_empty_lists_are_accepted_and_stay_empty() {
    let mut answer = raw_answer(&[]);
    answer["parent"] = Value::Null;
    answer["comments"] = json!([]);
    for field in ["subIssues", "blockedBy", "blocking"] {
        answer[field] = json!({"nodes": [], "totalCount": 0});
    }
    let shaped = from_raw(&answer).unwrap();
    let gathered: Value = serde_json::from_str(&shaped.to_json().unwrap()).unwrap();
    answer.as_object_mut().unwrap().remove("id");
    assert_eq!(without_new_fields(gathered), answer);
}

#[test]
fn a_comment_whose_author_is_gone_is_kept_when_the_factory_reads_everyone() {
    let mut answer = raw_answer(&[]);
    answer["comments"][0]["author"] = Value::Null;
    let shaped = from_raw(&answer).unwrap();
    assert_eq!(shaped.comments[0].author, None);
    assert_eq!(shaped.comments[0].body, "Say goodbye instead.");
}

#[test]
fn a_marked_comment_under_the_owners_login_is_the_factorys_and_the_owners_own_is_not() {
    let mut answer = raw_answer(&[]);
    let mut report = answer["comments"][1].clone();
    report["body"] = json!(marked("Rename the greeting next.", UnitId(7)));
    answer["comments"].as_array_mut().unwrap().push(report);
    let shaped = from_raw(&answer).unwrap();
    let heard: Vec<_> = shaped
        .comments
        .iter()
        .map(|comment| {
            (
                comment.author.as_deref().unwrap(),
                comment.association.as_deref().unwrap(),
                comment.voice.unwrap(),
            )
        })
        .collect();
    assert_eq!(
        heard,
        [
            ("stranger", "NONE", Voice::SomeoneElse),
            ("keeper", "OWNER", Voice::Owner),
            ("keeper", "OWNER", Voice::Factory),
        ],
        "Look for the mark before the association: the factory writes under the owner's login"
    );
    for (comment, raw) in shaped
        .comments
        .iter()
        .zip(answer["comments"].as_array().unwrap())
    {
        assert_eq!(json!(comment.body), raw["body"], "Gather text as it stands");
    }
    let written: Value = serde_json::from_str(&shaped.to_json().unwrap()).unwrap();
    assert_eq!(written["bodyVoice"], "owner");
    assert_eq!(written["comments"][0]["voice"], "someoneElse");
    assert_eq!(written["comments"][2]["voice"], "factory");
}

#[test]
fn an_issue_body_gets_its_voice_by_the_rule_a_comment_does() {
    let plain = "Greet the reader.";
    let by_unit = marked(plain, UnitId(7));
    let proposed = "Greet the reader.\n\nProposed by wfactory from the source key: greeting";
    for (body, association, voice) in [
        (plain, "OWNER", Voice::Owner),
        (plain, "NONE", Voice::SomeoneElse),
        (plain, "MEMBER", Voice::SomeoneElse),
        (&by_unit, "OWNER", Voice::Factory),
        (&by_unit, "NONE", Voice::Factory),
        (proposed, "OWNER", Voice::Factory),
    ] {
        let mut answer = raw_answer(&[]);
        answer["body"] = json!(body);
        answer["comments"][0]["body"] = json!(body);
        answer["comments"][0]["authorAssociation"] = json!(association);
        let shaped = from_raw_by(&answer, association).unwrap();
        assert_eq!(shaped.body_voice, Some(voice), "{association}: {body}");
        assert_eq!(shaped.comments[0].voice, Some(voice));
        assert_eq!(shaped.body, body, "Gather text as it stands");
    }
}

#[test]
fn an_issue_filed_with_the_old_label_is_the_factorys_own_words_by_its_mark_alone() {
    let plain = "Greet the reader.";
    for (body, voice) in [
        (marked(plain, UnitId(7)), Voice::Factory),
        (plain.to_owned(), Voice::Owner),
    ] {
        let mut answer = raw_answer(&["proposed"]);
        answer["body"] = json!(body);
        assert_eq!(from_raw(&answer).unwrap().body_voice, Some(voice), "{body}");
    }
}

#[test]
fn an_issue_whose_authors_association_is_unknown_is_refused() {
    for answer in ["", r#"{"data":{"node":null}}"#, r#"{"data":{"node":{}}}"#] {
        let why = Assignment::from_raw(
            &raw_answer(&[]).to_string(),
            42,
            |_| Ok(ParentAnswer::Answered(parent_answer().to_string())),
            |_| Ok(Trusted::everything()),
            |_| Ok(answer.to_owned()),
        )
        .unwrap_err();
        assert!(why.contains("author is associated"), "{answer}: {why}");
    }
}

#[test]
fn the_mark_is_found_on_a_line_of_its_own_and_nowhere_else() {
    let text = marked("Renamed the greeting.", UnitId(7));
    let mark = text.lines().next().unwrap();
    assert!(mark.starts_with("<!--") && mark.ends_with("-->"));
    for carries in [
        text.clone(),
        text.replace('\n', "\r\n"),
        format!("{text}\n\nCloses o/r#42"),
        format!("Moved by hand.\n\n{text}"),
    ] {
        assert_eq!(marked_by(&carries), Some(UnitId(7)), "{carries}");
    }
    for lacks in [
        String::new(),
        String::from("wfactory unit 7 wrote this"),
        String::from("<!-- a note -->"),
        format!("> {mark}"),
        format!("The factory writes `{mark}` first."),
        mark.replace('7', "seven"),
    ] {
        assert_eq!(marked_by(&lacks), None, "{lacks}");
    }
}

#[test]
fn the_mark_says_which_piece_or_defect_an_issue_is_and_the_first_mark_counts() {
    for named in [
        Named::Piece("file of #42"),
        Named::Defect("a1b2"),
        Named::Further("of #42"),
    ] {
        let quoted = marked_as("Text.", UnitId(8), Named::Defect("other"));
        let text = marked_as(&quoted, UnitId(7), named);
        assert_eq!(named_in_mark(&text), Some(named), "{text}");
        assert_eq!(marked_by(&text), Some(UnitId(7)), "{text}");
    }
    let plain = marked("Text.", UnitId(7));
    assert_eq!(named_in_mark(&plain), None);
    assert_eq!(marked_by(&plain.replace(" -->", ", door x -->")), None);
}

#[test]
fn a_synthetic_case_gives_its_assignment_as_the_factory_gathers_one() {
    for id in [
        "total-without-last-newline",
        "share-with-cents-left-over",
        "share-with-cents-left-over-2",
        "share-with-cents-left-over-3",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../cases")
            .join(id)
            .join("assignment/assignment.json");
        let gathered = Assignment::read(&path).unwrap();
        let kept: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let written: Value = serde_json::from_str(&gathered.to_json().unwrap()).unwrap();
        assert_eq!(kept, written, "{id}");
    }
}
