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
            when_asked_what_else: false,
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
fn what_a_reviewer_added_when_asked_is_a_finding_of_the_same_review() {
    let [first, second, _] = COMMENTS;
    let mut asked = asked(&[(1, first), (1, MISSING_TEST), (2, second)]);
    asked[1].when_asked_what_else = true;
    let found = review_findings(&asked, None).unwrap();
    assert_eq!((found.reviews, found.findings), (2, 3));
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
        (4, "`--since` doesn't work."),
        (5, "The change doesn't compile."),
        (6, "The new flag doesn’t parse."),
        (7, "This isn't right, and I'd say it won't hold."),
        (8, "I'd say that it wasn't and hasn't been the case."),
    ]);
    assert_eq!(rows(&found), []);
    assert_eq!((found.findings, found.matched_no_other_unit), (8, 8));
}

#[test]
fn a_finding_joins_the_group_whose_first_finding_is_closest_and_the_older_of_two_as_close() {
    let older = "The retry takes the lock before the seat.";
    let closer = "The retry sleeps.";
    let new = "The retry sleeps under a lock.";
    let like_the_new_one_only = "The poll sleeps under a lock.";
    let closest = found(&[
        (1, older),
        (2, closer),
        (3, new),
        (4, like_the_new_one_only),
    ]);
    assert_eq!(rows(&closest), [("the retry sleeps", 2, 2)]);
    assert_eq!(closest.matched_no_other_unit, 2);

    let as_close = "It sleeps under the lock.";
    for [first, second] in [[closer, as_close], [as_close, closer]] {
        let tied = found(&[(1, first), (2, second), (3, new)]);
        let units: Vec<i64> = tied.friction[0]
            .examples
            .iter()
            .map(|example| example.unit)
            .collect();
        assert_eq!((tied.friction.len(), units), (1, vec![1, 3]), "{tied:?}");
    }
}

#[test]
fn a_sentence_that_wraps_is_compared_whole() {
    let gained = [
        "1. The new helper in `crates/a/src/a.rs`\n   gained a comment.",
        "- In `crates/b/src/b.rs` a\n  comment was\n  added.",
        "`src/c.rs` gained\na comment.",
    ];
    let reviews: Vec<(i64, &str)> = (1..).zip(gained).collect();
    let comments = found(&reviews);
    assert_eq!(
        rows(&comments),
        [("the new helper in <text> gained a comment", 3, 3)]
    );
    assert_eq!(
        comments.friction[0].examples[0].line.as_deref(),
        Some("1. The new helper in `crates/a/src/a.rs` gained a comment.")
    );

    let unlike = found(&[
        (1, "1. The new helper in `a.rs`\n   sleeps under a lock."),
        (2, "1. The new helper in `b.rs`\n   gained a comment."),
    ]);
    assert_eq!((rows(&unlike), unlike.findings), (vec![], 2));
}

#[test]
fn a_blank_line_a_nested_item_and_a_bold_title_end_a_sentence_without_a_full_stop() {
    for review in [
        "1. The lock is never released\n\n   The parser keeps it past a panic.",
        "1. The lock is never released\n   - The parser keeps it past a panic.",
        "1. The lock is never released\n   1. The parser keeps it past a panic.",
        "1. **The lock is never released**\n   The parser keeps it past a panic.",
        "1. **The lock is\n   never released**\n   The parser keeps it past a panic.",
        "**1. The lock is never released**\nThe parser keeps it past a panic.",
        "**1.** **The lock is never released**:\nThe parser keeps it past a panic.",
        "- **The lock is never released**\n  The parser keeps it past a panic.",
        "**The lock is never released**\nThe parser keeps it past a panic.",
    ] {
        let found = found(&[(1, "The lock was never released."), (2, review)]);
        assert_eq!(
            (rows(&found), found.findings),
            (vec![("the lock was never released", 2, 2)], 2),
            "{review}"
        );
    }
    let bold_word = found(&[
        (1, "The lock is **never**\nreleased by the parser."),
        (2, "The lock is never released by the parser."),
        (3, "The lock is slow."),
    ]);
    assert_eq!(
        rows(&bold_word),
        [("the lock is never released by the parser", 2, 2)]
    );
}

#[test]
fn a_review_is_split_at_its_numbered_items_or_else_its_bullets_or_else_its_paragraphs() {
    let numbered = "Two findings. The gate passes.

- This stands before the first item.

1. The lock is never released.
   - It stays held.

   2. An indented number stays in its item.

**Fix:** release it.
- So does a bullet.
2. A comment was added.
";
    let bold_numbers = "**1. The lock is never released.**

It stays held.

**2.** A comment was added.
";
    let bullets = "**Request changes**

- **The lock is never released.**
  - It stays held.

  1. An indented number is no item.

This stays in the item above it.
* A comment was added.
";
    let paragraphs = "The lock is never released.
It stays held.

**A comment was added.**
";
    for review in [numbered, bold_numbers, bullets, paragraphs] {
        let with_others = found(&[
            (1, review),
            (2, "The lock was never released."),
            (3, "`src/c.rs` gained a comment."),
        ]);
        assert_eq!(
            rows(&with_others),
            [
                ("the lock is never released", 2, 2),
                ("a comment was added", 2, 2)
            ],
            "{review}"
        );
        assert_eq!(with_others.findings, 4, "{review}");
    }
    assert_eq!(count_of(""), 0);
}

#[test]
fn a_heading_ends_a_finding_and_is_in_none() {
    for [first, second] in [["1. ", "2. "], ["- ", "- "], ["", ""]] {
        let review = |finding: &str, other: &str| {
            format!(
                "# Review\n\n## Correctness\n{first}{finding}\n## Test coverage\n\n{second}{other}\n"
            )
        };
        let one = review("The lock is never released.", "A comment was added.");
        let other = review("The help names an old flag.", "No test covers it.");
        let both = found(&[(1, &one), (2, &other)]);
        assert_eq!((both.findings, rows(&both)), (4, vec![]), "{one}{other}");
    }
    let closed = "1. Blocking.\n\n## Locks\nThe lock is never released.\n";
    let both = found(&[(1, closed), (2, "The lock is never released.")]);
    assert_eq!((both.findings, rows(&both)), (2, vec![]));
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
