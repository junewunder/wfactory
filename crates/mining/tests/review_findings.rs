#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lane::FixAsked;
use mining::{Kind, ReviewFindings, review_findings};
use wf::{Timestamp, UnitId};

const COMMENTS: [&str; 3] = [
    "`crates/a/src/a.rs:12` gained a comment. `.rs` files hold no comments here, so say it in the name.",
    "A comment was added to crates/b/src/b.rs at line 40, above `fn main`: remove it.",
    "xtask/src/main.rs: the new comments on lines 3 and 9 have to go, because no `.rs` file may hold any.",
];
const MISSING_TEST: &str =
    "No test covers the new branch in `crates/a/src/a.rs:12`. Add one that fails without it.";

fn asked(reviews: &[(i64, &str)]) -> Vec<FixAsked> {
    reviews
        .iter()
        .zip(1..)
        .map(|((unit, findings), step)| FixAsked {
            step,
            unit: UnitId(*unit),
            unit_title: format!("Unit {unit}"),
            attempt: 1,
            findings: (*findings).to_owned(),
            ended_at: Timestamp::from_second(step).unwrap(),
        })
        .collect()
}

fn found(reviews: &[(i64, &str)]) -> ReviewFindings {
    review_findings(&asked(reviews), None).unwrap()
}

fn rows(found: &ReviewFindings) -> Vec<(&str, usize, usize)> {
    found
        .friction
        .iter()
        .map(|group| (group.title.as_str(), group.units, group.findings))
        .collect()
}

fn count_of(review: &str) -> usize {
    found(&[(1, review)]).findings
}

#[test]
fn a_comment_found_in_three_units_is_one_group_and_a_missing_test_in_the_same_file_is_not_in_it() {
    let [first, second, third] = COMMENTS;
    for order in [
        [first, second, third],
        [first, third, second],
        [second, first, third],
        [second, third, first],
        [third, first, second],
        [third, second, first],
    ] {
        let reviews: Vec<(i64, &str)> = (1..).zip(order).chain([(4, MISSING_TEST)]).collect();
        let found = found(&reviews);
        assert_eq!(found.friction.len(), 1, "{found:?}");
        let group = &found.friction[0];
        assert_eq!((group.units, group.findings), (3, 3), "{found:?}");
        assert_eq!(group.kind, Kind::ReviewFinding);
        assert!(group.name.starts_with("review-finding:"), "{}", group.name);
        let units: Vec<i64> = group.examples.iter().map(|example| example.unit).collect();
        assert_eq!(units, [1, 2, 3]);
        assert!(
            found
                .human()
                .ends_with("\n1 of 4 findings matched no other unit's"),
            "{}",
            found.human()
        );
    }
}

#[test]
fn rounds_of_one_unit_that_repeat_a_finding_count_that_unit_once() {
    let [first, second, third] = COMMENTS;
    let alone = found(&[(1, first), (1, second)]);
    assert_eq!(rows(&alone), []);
    assert_eq!((alone.findings, alone.matched_no_other_unit), (2, 2));
    assert!(alone.human().contains("no finding recurs across units"));

    let with_another = found(&[(1, first), (1, second), (2, third)]);
    assert_eq!(rows(&with_another), [("<text> gained a comment", 2, 3)]);
    assert_eq!(with_another.matched_no_other_unit, 0);
}

#[test]
fn groups_are_ranked_by_units_and_not_by_findings() {
    let [first, second, third] = COMMENTS;
    let found = found(&[
        (1, MISSING_TEST),
        (1, MISSING_TEST),
        (1, MISSING_TEST),
        (2, "The new parser has no test that covers its branch."),
        (3, first),
        (4, second),
        (5, third),
    ]);
    assert_eq!(
        rows(&found),
        [
            ("<text> gained a comment", 3, 3),
            ("no test covers the new branch in <text>", 2, 4)
        ]
    );
}

#[test]
fn half_of_the_words_in_common_is_enough_and_less_is_not() {
    let first = "The retry sleeps under a lock.";
    let at_half = "The retry sleeps while holding the seat.";
    let below = "The retry spins while it owns the seat.";
    assert_eq!(rows(&found(&[(1, first), (2, at_half)])).len(), 1);
    assert_eq!(rows(&found(&[(1, first), (2, below)])), []);
}

#[test]
fn words_that_say_little_and_names_put_in_placeholders_match_nothing() {
    let found = found(&[
        (1, "This change in `src/a.rs` is wrong: fix `load`."),
        (2, "This change in `src/a.rs` is wrong: fix `load`."),
        (3, "Please add the new `load` line to `src/a.rs`, 12."),
    ]);
    assert_eq!(rows(&found), []);
    assert_eq!((found.findings, found.matched_no_other_unit), (3, 3));
}

#[test]
fn a_review_is_split_at_the_marks_it_uses_first_and_what_was_found_right_is_left_out() {
    let numbered = "Two findings. I ran nothing.

1. **A comment was added.** Where: `src/a.rs`.
   - Fix: remove it.

2. The lock is never released.
   ```
   3. printed by a command
   ```

**Checked and found right**
- The migration keeps old rows.
1. The help text is current.
";
    let bold = "One finding.

**The lock is never released.**
**Where:** `src/a.rs`

1. A lane takes it.
2. The lane ends.

**Fix:** release it.

The rest looks right:
- The migration keeps old rows.
";
    let headed = "## Findings

### 1. The lock is never released
It stays held.
### 2. A comment was added
Remove it.
";
    let listed = "Both pass the gate:
- The lock is never released.
- A comment was added.
";
    let paragraphs = "The lock is never released.
It stays held.

A comment was added.
";
    for (review, findings) in [
        (numbered, 2),
        (bold, 1),
        (headed, 2),
        (listed, 2),
        (paragraphs, 2),
        ("", 0),
    ] {
        assert_eq!(count_of(review), findings, "{review}");
        if findings == 0 {
            continue;
        }
        let with_another = found(&[(1, review), (2, "The lock was never released.")]);
        assert_eq!(
            rows(&with_another),
            [("the lock is never released", 2, 2)],
            "{review}"
        );
    }
}

#[test]
fn a_period_counts_its_own_findings_and_keeps_the_names_the_whole_history_gives() {
    let [first, second, third] = COMMENTS;
    let reviews = asked(&[(1, first), (2, second), (3, third)]);
    let whole = review_findings(&reviews, None).unwrap();
    let since = |second| review_findings(&reviews, Some(Timestamp::from_second(second).unwrap()));
    let recent = since(2).unwrap();
    assert_eq!(rows(&recent), [("<text> gained a comment", 2, 2)]);
    assert_eq!(recent.friction[0].name, whole.friction[0].name);
    assert_eq!((recent.reviews, recent.units), (2, 2));
    assert_eq!(since(3).unwrap().matched_no_other_unit, 1);
    assert_eq!(
        since(4).unwrap().human(),
        "no review asked for a fix in this period"
    );
}

#[test]
fn an_example_is_the_line_as_the_reviewer_wrote_it() {
    let [first, second, _] = COMMENTS;
    let found = found(&[(1, first), (2, &format!("1. **Blocking.**\n   {second}"))]);
    let lines: Vec<&str> = found.friction[0]
        .examples
        .iter()
        .map(|example| example.line.as_deref().unwrap())
        .collect();
    assert_eq!(lines, [first, second]);
}
