use serde_json::json;

use super::*;

const NO_FIELD: &str = "no field";

fn node(number: u64) -> Value {
    json!({
        "id": format!("I_{number}"),
        "number": number,
        "title": format!("Step {number}"),
        "state": "CLOSED",
        "url": format!("https://example.test/o/r/issues/{number}"),
    })
}

fn linked(number: u64) -> LinkedIssue {
    LinkedIssue {
        number,
        title: format!("Step {number}"),
        state: String::from("CLOSED"),
        url: format!("https://example.test/o/r/issues/{number}"),
    }
}

fn issue(field: &str, value: Value) -> Value {
    let mut issue = json!({
        "number": 7,
        "title": "Greet",
        "body": "Say hello.",
        "comments": [],
        "parent": null,
        "blockedBy": {"nodes": [], "totalCount": 0},
        "subIssues": {"nodes": [], "totalCount": 0},
        "linkedIssuesLeftOut": 0,
    });
    issue[field] = value;
    issue
}

fn without(field: &str) -> Value {
    let mut issue = issue(field, Value::Null);
    issue.as_object_mut().unwrap().remove(field);
    issue
}

fn read(issue: &Value) -> Linked {
    Linked::of_gathered(issue.to_string().as_bytes())
}

fn fixtures(field: &str) -> [(&'static str, Value, Listed); 4] {
    [
        (
            "no issues",
            issue(field, json!({"nodes": [], "totalCount": 0})),
            Listed::Complete(Vec::new()),
        ),
        (
            "one issue",
            issue(field, json!({"nodes": [node(5)], "totalCount": 1})),
            Listed::Complete(vec![linked(5)]),
        ),
        (
            "cut off",
            issue(field, json!({"nodes": [node(5)], "totalCount": 3})),
            Listed::Incomplete {
                seen: vec![linked(5)],
                total: 3,
            },
        ),
        (
            NO_FIELD,
            without(field),
            Listed::Unavailable(format!("the gathered issue has no {field} field")),
        ),
    ]
}

fn misread_by(field: &str, reader: impl Fn(&Value) -> Listed) -> Vec<&'static str> {
    fixtures(field)
        .into_iter()
        .filter(|(_, issue, expected)| reader(issue) != *expected)
        .map(|(name, ..)| name)
        .collect()
}

#[test]
fn an_empty_a_whole_a_cut_off_and_a_missing_list_are_told_apart() {
    let none: [&str; 0] = [];
    assert_eq!(
        misread_by(BLOCKED_BY, |issue| read(issue).prerequisites),
        none
    );
    assert_eq!(misread_by(SUB_ISSUES, |issue| read(issue).sub_issues), none);
}

#[test]
fn a_reader_that_fills_a_missing_list_with_a_default_is_rejected() {
    let defaulting = |issue: &Value| {
        let mut filled = issue.clone();
        if filled.get(BLOCKED_BY).is_none() {
            filled[BLOCKED_BY] = json!({"nodes": [], "totalCount": 0});
        }
        read(&filled).prerequisites
    };
    assert_eq!(defaulting(&without(BLOCKED_BY)), Listed::Complete(vec![]));
    assert_eq!(misread_by(BLOCKED_BY, defaulting), [NO_FIELD]);
}

#[test]
fn a_null_list_or_one_of_another_shape_is_unavailable() {
    for (value, said) in [
        (Value::Null, "is null"),
        (json!([]), "another shape"),
        (json!([node(5)]), "another shape"),
        (json!("none"), "another shape"),
        (json!({"nodes": []}), "another shape"),
        (json!({"totalCount": 0}), "another shape"),
        (json!({"nodes": null, "totalCount": 0}), "another shape"),
        (json!({"nodes": [null], "totalCount": 1}), "another shape"),
        (
            json!({"nodes": [node(5)], "totalCount": 0}),
            "contradicts itself",
        ),
    ] {
        let Listed::Unavailable(why) = read(&issue(BLOCKED_BY, value.clone())).prerequisites else {
            panic!("{value} was read as a list");
        };
        assert!(why.contains(said), "{value}: {why}");
    }
}

#[test]
fn an_issue_named_in_the_body_or_a_comment_is_no_prerequisite() {
    let mut issue = issue("body", json!("This is blocked by issue 12."));
    issue["comments"] = json!([{"body": "Blocked by #13"}]);
    assert_eq!(read(&issue).prerequisites, Listed::Complete(Vec::new()));
}

#[test]
fn a_parent_is_present_none_or_unavailable() {
    assert_eq!(
        read(&issue(PARENT, node(3))).parent,
        Parent::Present(linked(3))
    );
    assert_eq!(read(&issue(PARENT, Value::Null)).parent, Parent::None);
    for unreadable in [without(PARENT), issue(PARENT, json!(3))] {
        let parent = read(&unreadable).parent;
        assert!(matches!(parent, Parent::Unavailable(_)), "{parent:?}");
    }
}

#[test]
fn a_parent_the_session_was_told_of_but_not_which_is_not_none() {
    let told = issue(
        ABOUT_ITS_PARENT,
        json!({"parentUnread": {"why": "another account wrote its text"}}),
    );
    let parent = read(&told).parent;
    assert!(matches!(parent, Parent::Unavailable(_)), "{parent:?}");
}

#[test]
fn an_empty_list_is_shown_beside_the_count_of_linked_issues_left_out() {
    let words = read(&issue(LEFT_OUT, json!(2))).in_words();
    assert!(
        words.contains("## prerequisites\ncomplete and empty")
            && words.contains("## linked issues left out\n2, by accounts"),
        "{words}"
    );
    assert_eq!(read(&without(LEFT_OUT)).linked_issues_left_out, None);
}

#[test]
fn a_file_that_is_no_json_object_is_unavailable_with_the_reason() {
    for text in ["", "offline", "[]", "{\"blockedBy\":"] {
        let read = Linked::of_gathered(text.as_bytes());
        let Listed::Unavailable(why) = &read.prerequisites else {
            panic!("{text:?} was read as {read:?}");
        };
        assert!(
            why.contains("assignment.json is not a JSON object: "),
            "{why}"
        );
        assert_eq!(read, Linked::unavailable(why));
    }
}
