use serde_json::{Value, json};

use super::*;

fn url(comment: u32) -> String {
    format!("https://example.test/o/r/issues/7#issuecomment-{comment}")
}

fn said(comment: u32, body: &str) -> Value {
    json!({"author": "someone", "body": body, "url": url(comment)})
}

fn issue(comments: &[Value]) -> Value {
    json!({
        "number": 7,
        "title": "Greet",
        "body": "Say hello.",
        "state": "OPEN",
        "url": "https://example.test/o/r/issues/7",
        "labels": ["ready", "small"],
        "comments": comments,
        "commentsLeftOut": 0,
    })
}

fn at_the_take() -> Value {
    issue(&[
        said(1, "In English."),
        said(2, "And in French."),
        said(3, "Loudly."),
        said(4, "Twice."),
    ])
}

fn with(mut issue: Value, field: &str, value: Value) -> Value {
    issue[field] = value;
    issue
}

fn without(mut issue: Value, field: &str) -> Value {
    issue.as_object_mut().unwrap().remove(field);
    issue
}

fn read(issue: &Value) -> Reading {
    Reading::of(issue.to_string().as_bytes()).unwrap()
}

fn answer(later: &[u8]) -> Answer {
    since(
        &read(&at_the_take()),
        Ok(later.to_vec()),
        Path::new("later.json"),
        None,
    )
}

fn compared(gathered: &Value, later: &Value) -> Since {
    Since::between(&read(gathered), &read(later))
}

fn fates(comments: Vec<CommentSince>) -> Vec<(String, Fate)> {
    comments
        .into_iter()
        .map(|comment| (comment.url, comment.since))
        .collect()
}

type Matcher = fn(&Reading, &Reading) -> Vec<CommentSince>;

fn after_one_of_each_change(matcher: Matcher) -> Vec<(String, Fate)> {
    let later = issue(&[
        said(1, "In English."),
        said(3, "Loudly."),
        said(4, "Three times."),
        said(5, "With a smile."),
    ]);
    fates(matcher(&read(&at_the_take()), &read(&later)))
}

fn after_one_deletion(matcher: Matcher) -> Vec<(String, Fate)> {
    let later = issue(&[
        said(1, "In English."),
        said(3, "Loudly."),
        said(4, "Twice."),
    ]);
    fates(matcher(&read(&at_the_take()), &read(&later)))
}

#[test]
fn an_edited_a_deleted_and_an_added_comment_are_told_from_the_untouched_ones() {
    assert_eq!(
        after_one_of_each_change(comments_by_url),
        [
            (url(1), Fate::Same),
            (url(2), Fate::Deleted),
            (url(3), Fate::Same),
            (url(4), Fate::Edited),
            (url(5), Fate::Added),
        ]
    );
}

#[test]
fn a_comparison_by_position_calls_every_comment_after_a_deleted_one_edited_and_is_rejected() {
    let by_position: Matcher = |gathered, later| {
        gathered
            .comments
            .iter()
            .enumerate()
            .map(|(at, comment)| CommentSince {
                url: comment.url.clone(),
                since: match later.comments.get(at) {
                    Some(now) if now.body == comment.body => Fate::Same,
                    Some(_) => Fate::Edited,
                    None => Fate::Deleted,
                },
            })
            .collect()
    };
    let right = [
        (url(1), Fate::Same),
        (url(2), Fate::Deleted),
        (url(3), Fate::Same),
        (url(4), Fate::Same),
    ];
    assert_eq!(after_one_deletion(comments_by_url), right);
    let by_position = after_one_deletion(by_position);
    assert_eq!(
        by_position[1..3],
        [(url(2), Fate::Edited), (url(3), Fate::Edited)]
    );
    assert_ne!(by_position, right);
}

#[test]
fn comments_in_another_order_are_the_same() {
    let mut comments = at_the_take()["comments"].as_array().unwrap().clone();
    comments.reverse();
    let since = compared(&at_the_take(), &issue(&comments));
    assert!(since.comments.iter().all(|it| it.since == Fate::Same));
}

#[test]
fn a_comment_a_reading_may_have_left_out_is_not_called_deleted_or_added_for_certain() {
    let one = issue(&[said(1, "In English.")]);
    let two = issue(&[said(1, "In English."), said(2, "And in French.")]);
    for unsure in [
        |issue| with(issue, "commentsLeftOut", json!(1)),
        |issue| without(issue, "commentsLeftOut"),
    ] {
        let gone = compared(&two, &unsure(one.clone()));
        assert_eq!(gone.comments[1].since, Fate::DeletedOrLeftOut);
        let new = compared(&unsure(one.clone()), &two);
        assert_eq!(new.comments[1].since, Fate::AddedOrLeftOutThen);
        assert_eq!(new.comments[0].since, Fate::Same);
    }
}

#[test]
fn the_title_the_body_the_state_and_the_labels_are_each_compared() {
    let untouched = compared(&at_the_take(), &at_the_take());
    assert_eq!((untouched.title, untouched.body), (Text::Same, Text::Same));
    assert_eq!(untouched.state.then, untouched.state.now);
    assert_eq!(untouched.labels.in_words(), "same");

    let later = with(at_the_take(), "body", json!("Say hello.\n"));
    let since = compared(&at_the_take(), &later);
    assert_eq!((since.title, since.body), (Text::Same, Text::Edited));

    let later = with(at_the_take(), "title", json!("Greet them"));
    let since = compared(&at_the_take(), &later);
    assert_eq!((since.title, since.body), (Text::Edited, Text::Same));

    let later = with(at_the_take(), "state", json!("CLOSED"));
    let later = with(later, "labels", json!(["small", "done"]));
    let since = compared(&at_the_take(), &later);
    assert_eq!(
        since.state,
        ThenAndNow {
            then: "OPEN".into(),
            now: "CLOSED".into()
        }
    );
    assert_eq!(
        since.labels,
        Labels {
            added: vec!["done".into()],
            removed: vec!["ready".into()]
        }
    );
    let reordered = with(at_the_take(), "labels", json!(["small", "ready"]));
    assert_eq!(
        compared(&at_the_take(), &reordered).labels.in_words(),
        "same"
    );
}

#[test]
fn a_later_reading_of_another_issue_or_of_no_issue_is_unknown_with_the_reason() {
    let elsewhere = json!("https://example.test/o/other/issues/7");
    let twice = issue(&[said(1, "In English."), said(1, "In Dutch.")]);
    for (later, why) in [
        (
            with(at_the_take(), "number", json!(8)).to_string(),
            "another issue: number 8",
        ),
        (
            with(at_the_take(), "url", elsewhere).to_string(),
            "another issue: number 7 at https://example.test/o/other/issues/7",
        ),
        (String::from("Not Found"), "expected value"),
        (String::new(), "EOF"),
        (
            without(at_the_take(), "comments").to_string(),
            "missing field `comments`",
        ),
        (
            with(at_the_take(), "labels", json!([{"name": "ready"}])).to_string(),
            "invalid type: map",
        ),
        (twice.to_string(), "twice"),
    ] {
        let Answer::Unknown { reason } = answer(later.as_bytes()) else {
            panic!("{later} was compared");
        };
        assert!(reason.contains(why), "{later}: {reason}");
    }
}
