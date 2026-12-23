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
fn a_sentence_that_opens_like_a_found_right_section_ends_no_finding() {
    let numbered = "1. No test covers the new branch in `src/a.rs`.
   No other test reaches it.
2. The retry sleeps under a lock.
The rest of the function still holds the lock.
Nothing else in the gate catches this.
3. A comment was added to `src/b.rs`.
";
    let paragraphs = "The retry sleeps under a lock.

No other test covers the new branch.

Nothing else in the gate catches a dropped row.

The rest looks right, but the seat is never freed.

A comment was added to `src/b.rs`.
";
    let bold = "**The retry sleeps under a lock.**
It waits a minute.

**No other caller releases the lock.**
- The lane ends first.

**Nothing else checks the seat.**

**Checked arithmetic is skipped.**

**A comment was added to `src/b.rs`.**
";
    for (review, findings) in [(numbered, 3), (paragraphs, 5), (bold, 5)] {
        assert_eq!(count_of(review), findings, "{review}");
        let with_another = found(&[(1, review), (2, "`src/c.rs` gained a comment.")]);
        assert_eq!(rows(&with_another).len(), 1, "{review}\n{with_another:?}");
    }
}

#[test]
fn only_what_was_found_right_is_left_out_and_not_what_comes_before_or_after_it() {
    let one_finding = "The lock is never released.\n";
    for closing in [
        "Checked and found right:\n- The migration keeps old rows.\n- The help is current.",
        "**What I checked and found right**\n\n- The migration keeps old rows.",
        "## Checked\n\n### Migration\n\nIt keeps old rows.",
        "**Read, with no other problem found**\n- The migration keeps old rows.",
        "I found no fault in these, so they need no change:\n- The help is current.",
        "The rest of the change looks right.\n\n- The migration keeps old rows.",
        "Everything else holds up.",
        "No other problem found in what I read.",
        "**Not verified**\n- The help is current.",
    ] {
        let review = format!("{one_finding}\n{closing}\n");
        let with_another = found(&[(1, &review), (2, "The lock was never released.")]);
        assert_eq!(with_another.findings, 2, "{review}\n{with_another:?}");
        assert_eq!(with_another.matched_no_other_unit, 0, "{review}");
    }

    let right_first = "Two findings.

**Checked and found right**
- The migration keeps old rows.

**Findings**
1. The lock is never released.

The rest looks right.

2. A comment was added.
";
    assert_eq!(count_of(right_first), 2);
    assert_eq!(count_of("Checked and found right: the help."), 1);
}

#[test]
fn a_heading_or_verdict_above_a_list_of_findings_is_not_a_finding() {
    for section in [
        "## Correctness",
        "## Locks and retries",
        "## Test coverage",
        "# Review of the change\n\n## Correctness",
        "**Request changes**",
        "**Request changes.** Two findings.",
        "**Must fix before landing**",
        "**This is not ready to land.**",
        "**This is not ready to land.**\n\nBoth pass the gate.",
        "**Verdict: request changes**\n\nBoth pass the gate.",
        "### `src/a.rs`",
        "## 2 findings",
    ] {
        for (first_mark, second_mark) in [("1.", "2."), ("-", "-"), ("*", "*")] {
            let listed = |first: &str, second: &str| {
                format!("{section}\n\n{first_mark} {first}\n{second_mark} {second}\n")
            };
            let one = listed(
                "A comment was added to `src/a.rs`.",
                "No test covers `src/b.rs`.",
            );
            let other = listed("The lock is never released.", "The help names an old flag.");
            let both = found(&[(1, &one), (2, &other)]);
            assert_eq!(both.findings, 4, "{one}{other}");
            assert_eq!(rows(&both), [], "{one}{other}");
        }
    }
}

#[test]
fn a_section_name_is_no_finding_above_other_kinds_of_findings_either() {
    for (review, findings) in [
        (
            "## Correctness\n- A comment was added.\n- No test covers it.\n",
            2,
        ),
        (
            "**Request changes**\nA comment was added.\n\nNo test covers it.\n",
            2,
        ),
        (
            "## Correctness\nA comment was added.\n\n## Tests\nNo test covers it.\n",
            2,
        ),
        (
            "## Locks\n\n### A comment was added\nGone.\n\n### No test covers it\n",
            2,
        ),
        (
            "## Lock problems\n\n**A comment was added.**\n\n**No test covers it.**\n",
            2,
        ),
        (
            "## Correctness\n1. A comment was added.\n## Tests\n1. No test covers it.\n",
            2,
        ),
    ] {
        assert_eq!(count_of(review), findings, "{review}");
        let with_another = found(&[(1, review), (2, "`src/c.rs` gained a comment.")]);
        assert_eq!(rows(&with_another).len(), 1, "{review}\n{with_another:?}");
    }
}

#[test]
fn text_under_a_section_name_is_kept_whatever_kind_of_line_comes_after_it() {
    for (review, findings) in [
        (
            "## Correctness\nA comment was added to `src/a.rs`.\n\n## Test coverage\nNo test covers `src/b.rs`.\n",
            2,
        ),
        (
            "## Correctness\n- A comment was added to `src/a.rs`.\n- The lock is never released.\n\n## Test coverage\n- No test covers `src/b.rs`.\n",
            3,
        ),
        (
            "## Test coverage\nNo test covers `src/b.rs`.\n\n## Correctness\nA comment was added to `src/a.rs`.\n",
            2,
        ),
        (
            "## Correctness\n1. The lock is never released.\n\n## Test coverage\nNo test covers it.\n\n## Style\n- A comment was added.\n",
            3,
        ),
        (
            "## Correctness\nA comment was added.\n\n## The lock is never released\nIt stays held.\n",
            2,
        ),
        (
            "## Correctness\nA comment was added.\n\n**The lock is never released.**\nIt stays held.\n",
            2,
        ),
        (
            "## Correctness\n**The lock is never released.**\nIt stays held.\n\n## A comment was added\nRemove it.\n",
            2,
        ),
        (
            "**Comments**\nA comment was added.\n\n**The help names an old flag.**\nIt went away.\n",
            2,
        ),
        (
            "**The help names an old flag.**\nIt went away.\n\n**Comments**\nA comment was added.\n",
            2,
        ),
        (
            "**1. The lock is never released.**\n- Held.\n\n**Not blocking**\n- A comment was added.\n",
            2,
        ),
        (
            "**Must fix before landing**\nA comment was added.\n\n**The help names an old flag.**\n",
            2,
        ),
        (
            "**Request changes**\n- A comment was added.\n- The lock is never released.\n\n**No test covers it.**\n",
            3,
        ),
    ] {
        assert_eq!(count_of(review), findings, "{review}");
        let with_another = found(&[(1, review), (2, "`src/c.rs` gained a comment.")]);
        assert_eq!(rows(&with_another).len(), 1, "{review}\n{with_another:?}");
    }

    let covered = "## Correctness\nA comment was added.\n\n## Test coverage\nNo test covers it.\n";
    let other = "## Correctness\nThe lock is never released.\n\n## Test coverage\nThe fixture sleeps a minute.\n";
    assert_eq!(rows(&found(&[(1, covered), (2, other)])), []);
}

#[test]
fn an_introduction_or_an_account_of_the_review_is_not_a_finding_beside_real_ones() {
    for review in [
        "## Findings\nBoth are small.\n\n### The lock is never released\nHeld.\n\n### A comment was added\n",
        "**Findings**\nBoth are small.\n\n**The lock is never released.**\n\n**A comment was added.**\n",
        "**Request changes**\nBoth are small.\n\n**The lock is never released.**\n\n**A comment was added.**\n",
        "## Summary\nBoth are small.\n\n## Correctness\n- The lock is never released.\n- A comment was added.\n",
        "## Locks and retries\n1. The lock is never released.\n2. A comment was added.\n\n## What I ran\nNothing but the gate.\n",
        "# Review of lock handling\n\nBoth are small.\n\n## Correctness\n- The lock is never released.\n- A comment was added.\n",
        "**This is not ready to land.**\n\n**The lock is never released.**\n\n**A comment was added.**\n",
    ] {
        assert_eq!(count_of(review), 2, "{review}");
    }
    assert_eq!(count_of("**Deadlock**\n"), 1);
}

#[test]
fn a_found_right_section_placed_first_ends_where_the_findings_start() {
    for opening in [
        "**Must fix before landing**",
        "**Request changes**",
        "**This is not ready to land.**",
        "**Findings**",
        "**Correctness**",
        "**Locks and retries**",
        "## Test coverage",
    ] {
        for right in [
            "**Checked and found right**\n- The migration keeps old rows.",
            "Checked and found right:\n- The migration keeps old rows.",
        ] {
            for (first_mark, second_mark) in [("1.", "2."), ("-", "-")] {
                let laid_out = |first: &str, second: &str| {
                    format!("{right}\n\n{opening}\n{first_mark} {first}\n{second_mark} {second}\n")
                };
                let one = laid_out("The lock is never released.", "A comment was added.");
                let other = laid_out("No test covers it.", "The help names an old flag.");
                let both = found(&[(1, &one), (2, &other)]);
                assert_eq!(both.findings, 4, "{one}{other}");
                assert_eq!(rows(&both), [], "{one}{other}");
            }
        }
    }
    for (review, findings) in [
        (
            "**Checked and found right**\n- The help is current.\n\n**The lock is never released.**\n\n**A comment was added.**\n",
            2,
        ),
        (
            "**Checked and found right**\n- The help is current.\n\n**1. The lock is never released.**\n\n**2. A comment was added.**\n",
            2,
        ),
        (
            "## Checked and found right\n- The help is current.\n\n**Request changes**\n- The lock is never released.\n- A comment was added.\n",
            2,
        ),
        (
            "1. The lock is never released.\n\n**Checked and found right**\n\n**Migration**\nIt keeps old rows.\n\n**The help is current.**\n",
            1,
        ),
    ] {
        assert_eq!(count_of(review), findings, "{review}");
    }
}

#[test]
fn a_heading_or_bold_line_that_states_a_finding_keeps_what_is_under_it() {
    for (review, findings) in [
        (
            "**The lock is never released.**\n\n1. A lane takes it.\n2. It ends.\n",
            1,
        ),
        (
            "**The lane keeps the lock.**\n1. A lane takes it.\n2. It ends.\n",
            1,
        ),
        (
            "### The lock is never released\n1. A lane takes it.\n2. It ends.\n",
            1,
        ),
        (
            "**Missing regression test**\n- Where: `src/a.rs`\n- Fix: add one.\n",
            1,
        ),
        (
            "**1. The lock is never released**\n- Held.\n\n**What is needed**\n- Release it.\n- Test it.\n",
            1,
        ),
        (
            "**Missing regression test**\n- Problem: the branch has none.\n- Fix: add one.\n",
            1,
        ),
        (
            "**Deadlock**\n- **Where:** `src/a.rs`\n- **Fix:** release it.\n",
            1,
        ),
        (
            "**The lock is never released.**\n**Blocking**\nIt is held.\n\n**Fix**\nRelease it.\n",
            1,
        ),
        (
            "## The lock is never released\nHeld.\n\n### Where\n`src/a.rs`\n\n### Details\nIt ends.\n",
            1,
        ),
        (
            "### Finding 1\nThe lock is held.\n\nStill.\n### Finding 2\nA comment.\n",
            2,
        ),
        (
            "### 1. Lock leak\n1. A lane takes it.\n2. It ends.\n### 2. Old help\n",
            2,
        ),
    ] {
        assert_eq!(count_of(review), findings, "{review}");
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
