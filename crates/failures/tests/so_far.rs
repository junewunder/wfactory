#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use failures::{SoFar, WhatFailed, read};

const CARGO: &str = "running 2 tests
test holds ... ok
test tells ... FAILED

failures:

---- tells stdout ----
thread 'tells' (42) panicked at src/lib.rs:7:9:
it told nothing
twice

failures:
    tells

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
";
const RUSTC: &str = "error[E0308]: mismatched types
 --> src/lib.rs:3:5
  |
3 |     1
  |     ^ expected `()`, found integer

";
const TSC: &str = "src/a.ts(1,7): error TS2322: no string.
  Not here either.
done
";
const JEST: &str = "FAIL jt/sum.spec.js
  ● adds up

    expect(received).toBe(expected)

      at Object.toBe (jt/sum.spec.js:4:18)

Test Suites: 1 failed, 1 total
Tests:       1 failed, 1 total
";
const RUFF: &str = "a.py:1:8: F401 `os` imported but unused
  |
1 | import os
  |        ^^ F401
Found 1 error.
";
const VITEST: &str = " RUN  v3.0.0 /w

⎯⎯⎯⎯⎯⎯⎯ Failed Tests 1 ⎯⎯⎯⎯⎯⎯⎯

 FAIL  a.test.ts > adds up
AssertionError: expected 1 to be 2
 ❯ a.test.ts:3:13

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[1/1]⎯

";
const PYTEST: &str =
    "============================= test session starts ==============================
=================================== FAILURES ===================================
____________________________________ test_a ____________________________________

>       assert 1 == 2
E       assert 1 == 2

t/test_a.py:4: AssertionError
=========================== short test summary info ============================
FAILED t/test_a.py::test_a - assert 1 == 2
============================== 1 failed in 0.01s ===============================
";

fn failures_of(read: Option<WhatFailed>) -> Vec<failures::Failure> {
    read.map(|read| read.failures).unwrap_or_default()
}

#[test]
fn a_failure_is_whole_once_nothing_more_can_be_said_of_it_in_each_format() {
    for output in [CARGO, RUSTC, TSC, JEST, RUFF, VITEST, PYTEST] {
        let at_the_end = failures_of(read(output.as_bytes()).unwrap());
        assert_eq!(at_the_end.len(), 1, "{output}");
        let mut so_far = SoFar::default();
        let mut was_being_read = false;
        for line in output.lines() {
            so_far.line(line.as_bytes());
            let shown = failures_of(so_far.what_failed());
            was_being_read |= so_far.may_say_more_of_a_failure();
            let names_a_test_only = shown.iter().all(|failure| failure.message.is_empty());
            if !so_far.may_say_more_of_a_failure() && !names_a_test_only {
                assert_eq!(shown, at_the_end, "{line} in\n{output}");
            }
        }
        assert!(was_being_read, "{output}");
        assert!(!so_far.may_say_more_of_a_failure(), "{output}");
        assert_eq!(failures_of(so_far.what_failed()), at_the_end, "{output}");
    }
}

#[test]
fn an_output_with_no_failure_shows_none_so_far() {
    let mut so_far = SoFar::default();
    for line in [
        "compiling",
        "running 2 tests",
        "test holds ... ok",
        "test slow has been running for over 60 seconds",
        "FEHLER: made up",
    ] {
        so_far.line(line.as_bytes());
        assert_eq!(so_far.what_failed(), None, "{line}");
    }
}
