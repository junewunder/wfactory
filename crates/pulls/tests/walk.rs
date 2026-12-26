#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::json;
use support::{LIT_AT_LAST, STEPS};
use test_github::GoesWrong;

const SERVED_BY: &str = "the_plain_walk_lands_the_change_and_asks_github_as_often_as_written_here";

#[test]
fn the_plain_walk_lands_the_change_and_asks_github_as_often_as_written_here() {
    if support::serves_if_a_walk_started_this() {
        return;
    }
    let plain = support::plain(SERVED_BY);
    let written: Vec<_> = STEPS
        .iter()
        .map(|(named, asks, _)| (*named, *asks))
        .collect();
    assert_eq!(plain.asked, written, "{:#}", plain.ended);
    let ended = &plain.ended;
    let pull_request = &ended["pull requests"][0];
    let answers = json!([
        "Does it burn oil?",
        "<!-- wf answer: answered IC_ada_1_0 f4d95e2106f02121 -->\nIn answer to https://github.test/o/r/IC_ada_1_0:\n\nNo, it runs on power.",
    ]);
    let threads = json!([{"is resolved": true, "said": [
        "Say how bright.",
        "<!-- wf answer: fixed PRRC_ada_1_0 <commit 0> -->\nFixed in <commit 1>.",
    ]}]);
    let asked_again = json!([{"__typename": "User", "login": "ada"}]);
    let refs_here = json!([
        "refs/heads/main",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main"
    ]);
    let landed = json!([
        "squashed pull request 1",
        "the lamp is dark and green",
        "the lamp is dark",
    ]);
    assert_eq!(ended["pull requests"].as_array().unwrap().len(), 1);
    for (what, is, should_be) in [
        ("lamp", &ended["lamp"], json!(LIT_AT_LAST.trim())),
        ("landed", &ended["landed"], landed),
        ("issue", &ended["issue"], json!("CLOSED")),
        ("branches", &ended["branches"], json!(["refs/heads/main"])),
        ("refs here", &ended["refs here"], refs_here),
        ("work trees", &ended["work trees"], json!(["r"])),
        ("up to date", &ended["is up to date here"], json!(true)),
        ("state", &pull_request["state"], json!("MERGED")),
        (
            "asked to look again",
            &pull_request["asked to look again"],
            asked_again,
        ),
        ("comments", &pull_request["comments"], answers),
        (
            "threads",
            &pull_request["threads"],
            json!(threads.to_string()),
        ),
    ] {
        assert_eq!(*is, should_be, "{what} of {ended:#}");
    }
}

#[test]
fn a_session_killed_after_any_call_ends_the_same_once_it_goes_on() {
    let plain = support::plain(SERVED_BY);
    plain.always_ends_the_same_when_github(GoesWrong::KillsTheCaller);
}

#[test]
fn any_change_whose_answer_is_lost_once_is_made_once() {
    let plain = support::plain(SERVED_BY);
    plain.always_ends_the_same_when_github(GoesWrong::LosesTheAnswer);
}
