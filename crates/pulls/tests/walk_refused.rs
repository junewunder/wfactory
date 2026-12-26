#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use test_github::GoesWrong;

#[test]
fn any_call_github_refuses_once_changes_no_end() {
    if support::serves_if_a_walk_started_this() {
        return;
    }
    let plain = support::plain("any_call_github_refuses_once_changes_no_end");
    plain.always_ends_the_same_when_github(GoesWrong::Refuses);
}
