#![allow(clippy::unwrap_used)]

use wf::{Gh, IssueRef, Trusted, UnitId, Value, json};

use super::voice::{Voice, marked, marked_by};
use super::{ASSOCIATION_QUERY, Assignment};
use crate::red_base::RedBase;

const GH_PRINTS_THE_ASKED_FIELDS: &str = r#"#!/bin/sh
set -e
if [ "$1" = api ]; then
    [ "$*" = "api graphql -f $(cat "$(dirname "$0")/association-query") -f id=I_42" ]
    exec cat "$(dirname "$0")/association"
fi
cd "$(dirname "$0")/$5/$3"
separator='{'
IFS=,
for field in $7; do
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
        |_| Ok(Trusted::everything()),
        |_| Ok(associated(association)),
    )
}

fn from_raw(answer: &Value) -> Result<Assignment, String> {
    from_raw_by(answer, "OWNER")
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
        ..Gh::default()
    };
    let at = IssueRef {
        repo: String::from("fork/repo"),
        number: 42,
    };
    crate::assignment(&gh, dir.path(), &at, &RedBase::Strict)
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
        let why = Assignment::from_raw(
            &whole[..end],
            42,
            |_| Ok(Trusted::everything()),
            |_| Ok(associated("OWNER")),
        )
        .unwrap_err();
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
    let dir = tempfile::tempdir().unwrap();
    let issue = dir.path().join("fork/repo/42");
    std::fs::create_dir_all(&issue).unwrap();
    for (field, value) in raw_answer(&["wf-ready"]).as_object().unwrap() {
        std::fs::write(issue.join(field), value.to_string()).unwrap();
    }
    let program = dir.path().join("fake-gh");
    os::write_program(&program, GH_PRINTS_THE_ASKED_FIELDS).unwrap();
    std::fs::write(dir.path().join("association-query"), ASSOCIATION_QUERY).unwrap();
    std::fs::write(dir.path().join("association"), associated("NONE")).unwrap();
    let gh = Gh {
        program,
        ..Gh::default()
    };
    let at = IssueRef {
        repo: String::from("fork/repo"),
        number: 42,
    };

    let gathered = crate::assignment(&gh, dir.path(), &at, &RedBase::Strict).unwrap();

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
    for (body, association, voice) in [
        (plain, "OWNER", Voice::Owner),
        (plain, "NONE", Voice::SomeoneElse),
        (plain, "MEMBER", Voice::SomeoneElse),
        (&by_unit, "OWNER", Voice::Factory),
        (&by_unit, "NONE", Voice::Factory),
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
fn an_issue_whose_authors_association_is_unknown_is_refused() {
    for answer in ["", r#"{"data":{"node":null}}"#, r#"{"data":{"node":{}}}"#] {
        let why = Assignment::from_raw(
            &raw_answer(&[]).to_string(),
            42,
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
