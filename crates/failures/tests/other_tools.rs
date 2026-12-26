#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use failures::{Failure, WhatFailed, read};

fn known(output: &str) -> WhatFailed {
    read(output.as_bytes())
        .unwrap()
        .unwrap_or_else(|| panic!("not recognised:\n{output}"))
}

type InShort<'f> = (
    &'f str,
    Option<&'f str>,
    Option<(&'f str, u32)>,
    Vec<&'f str>,
);

fn in_short(failure: &Failure) -> InShort<'_> {
    (
        &failure.name,
        failure.package.as_deref(),
        failure.at.as_ref().map(|at| (at.file.as_str(), at.line)),
        failure.message.iter().map(String::as_str).collect(),
    )
}

type Expected<'e> = (&'e str, Option<(&'e str, u32)>, &'e [&'e str]);

fn assert_failures(output: &str, expected: &[Expected<'_>]) {
    let read = known(output);
    let read: Vec<_> = read.failures.iter().map(in_short).collect();
    let expected: Vec<_> = expected
        .iter()
        .map(|(name, at, message)| (*name, None, *at, message.to_vec()))
        .collect();
    assert_eq!(read, expected, "{output}");
}

fn assert_counted(output: &str, ran: u64, skipped: u64) {
    let read = known(output);
    assert_eq!(
        (read.tests_ran, read.tests_skipped),
        (Some(ran), skipped),
        "{output}"
    );
}

const VITEST: &str = "
 RUN  v3.2.4 /w/packages/a

stderr | src/sum.test.ts > sum > adds > up
 FAIL  src/logged.test.ts > only logged

 ❯ src/sum.test.ts (4 tests | 1 failed | 2 skipped) 31ms
   × sum > adds > up 19ms
     → expected 2 to be 3 // Object.is equality
   ✓ sum > handles an error 3ms
   ↓ sum > later
 ❯ src/deep.test.ts (1 test | 1 failed) 18ms
   × throws 1ms
     → bad

⎯⎯⎯⎯⎯⎯⎯ Failed Tests 2 ⎯⎯⎯⎯⎯⎯⎯

 FAIL  src/sum.test.ts > sum > adds > up
AssertionError: expected 2 to be 3 // Object.is equality

- Expected
+ Received

- 3
+ 2

 ❯ src/sum.test.ts:3:45
      1| import { it, expect } from 'vitest'
       |                                             ^

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[1/2]⎯

 FAIL  src/deep.test.ts > throws
TypeError: bad
 ❯ boom src/boom.ts:1:32
      1| export function boom() { throw new TypeError('bad') }
       |                                ^
 ❯ src/deep.test.ts:4:22

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[2/2]⎯


 Test Files  2 failed (2)
      Tests  2 failed | 1 passed | 1 skipped | 1 todo (5)
   Start at  10:00:00
   Duration  989ms (transform 159ms, setup 0ms)

";

const OF_VITEST: [Expected<'_>; 2] = [
    (
        "src/sum.test.ts > sum > adds > up",
        Some(("src/sum.test.ts", 3)),
        &[
            "AssertionError: expected 2 to be 3 // Object.is equality",
            "- Expected",
            "+ Received",
            "- 3",
            "+ 2",
        ],
    ),
    (
        "src/deep.test.ts > throws",
        Some(("src/deep.test.ts", 4)),
        &["TypeError: bad"],
    ),
];

const JEST: &str = "FAIL jt/sum.spec.js (5.2 s)
  ● Console

    console.log
      error: logged
        ● not › this

      at Object.log (jt/sum.spec.js:2:35)

  ● sum › adds up

    expect(received).toBe(expected) // Object.is equality

    Expected: 3
    Received: 2

      1 | describe('sum', () => {
    > 2 |   test('adds up', () => { expect(1 + 1).toBe(3) })
        |                                         ^

      at Object.toBe (jt/sum.spec.js:2:41)

FAIL jt/load.spec.js
  ● Test suite failed to run

    Cannot find module './missing' from 'jt/load.spec.js'

    > 1 | require('./missing')
        | ^

      at Resolver._throwModNotFoundError (node_modules/jest-resolve/build/index.js:1031:11)
      at Object.require (jt/load.spec.js:1:1)

PASS jt/fine.spec.js

Test Suites: 2 failed, 1 passed, 3 total
Tests:       1 failed, 1 skipped, 1 todo, 2 passed, 5 total
Snapshots:   0 total
Time:        2.299 s
Ran all test suites.
";

const OF_JEST: [Expected<'_>; 2] = [
    (
        "jt/sum.spec.js › sum › adds up",
        Some(("jt/sum.spec.js", 2)),
        &[
            "expect(received).toBe(expected) // Object.is equality",
            "Expected: 3",
            "Received: 2",
        ],
    ),
    (
        "jt/load.spec.js › Test suite failed to run",
        Some(("jt/load.spec.js", 1)),
        &["Cannot find module './missing' from 'jt/load.spec.js'"],
    ),
];

const TSC: &str = "src/a.ts(1,7): error TS2322: Type 'string' is not assignable to type 'number'.
src/b.ts(2,9): error TS2322: Type 'A' is not assignable to type 'B'.
  Types of property 'c' are incompatible.
";

const OF_TSC: [Expected<'_>; 2] = [
    (
        "error TS2322: Type 'string' is not assignable to type 'number'.",
        Some(("src/a.ts", 1)),
        &[],
    ),
    (
        "error TS2322: Type 'A' is not assignable to type 'B'.",
        Some(("src/b.ts", 2)),
        &["  Types of property 'c' are incompatible."],
    ),
];

const PYTEST: &str =
    "============================= test session starts ==============================
platform linux -- Python 3.13.0, pytest-8.3.0, pluggy-1.5.0
rootdir: /w
collected 6 items

t/test_a.py F.sx                                                         [ 66%]
t/test_b.py FE                                                           [100%]

==================================== ERRORS ====================================
__________________________ ERROR at setup of test_fx ___________________________

    @pytest.fixture
>   def fx(): raise KeyError(\"k\")
E   KeyError: 'k'

t/test_b.py:9: KeyError
=================================== FAILURES ===================================
________________________________ test_a[x - y] _________________________________

    def test_a(v):
        print(\"error: printed\")
>       assert v == \"z\"
E       AssertionError: assert 'x - y' == 'z'
E         
E         - z
E         + x - y

t/test_a.py:4: AssertionError
----------------------------- Captured stdout call -----------------------------
FAILED t/test_z.py::test_printed - not real
_________________________________ TestC.test_m _________________________________

self = <test_b.TestC object at 0x7f0000000000>

    def test_m(self):
        try: 1/0
E       ZeroDivisionError: division by zero

t/test_b.py:20: ZeroDivisionError

The above exception was the direct cause of the following exception:

>   def test_m(self): helper.boom()

t/test_b.py:21: 
_ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ 

E   RuntimeError: deep

t/helper.py:1: RuntimeError
=========================== short test summary info ============================
FAILED t/test_a.py::test_a[x - y] - AssertionError: assert 'x - y' == 'z'
FAILED t/test_b.py::TestC::test_m - RuntimeError: deep
ERROR t/test_b.py::test_fx - KeyError: 'k'
========== 2 failed, 1 passed, 1 skipped, 1 xfailed, 1 error in 0.16s ==========
";

const OF_PYTEST: [Expected<'_>; 3] = [
    (
        "t/test_b.py::test_fx",
        Some(("t/test_b.py", 9)),
        &["KeyError: 'k'"],
    ),
    (
        "t/test_a.py::test_a[x - y]",
        Some(("t/test_a.py", 4)),
        &[
            "AssertionError: assert 'x - y' == 'z'",
            "  - z",
            "  + x - y",
        ],
    ),
    (
        "t/test_b.py::TestC::test_m",
        Some(("t/test_b.py", 21)),
        &["RuntimeError: deep"],
    ),
];

#[test]
fn vitest_gives_each_failed_test_its_place_in_the_test_and_its_message() {
    assert_failures(VITEST, &OF_VITEST);
    assert_counted(VITEST, 3, 2);
}

#[test]
fn vitest_gives_failed_suites_errors_shared_by_tests_and_unhandled_errors() {
    let output = "
 RUN  v3.2.4 /w

⎯⎯⎯⎯⎯⎯ Failed Suites 1 ⎯⎯⎯⎯⎯⎯⎯

 FAIL  |one| load.test.ts [ packages/one/load.test.ts ]
Error: Cannot find module './missing'
 ❯ load.test.ts:1:1

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[1/3]⎯

⎯⎯⎯⎯⎯⎯⎯ Failed Tests 2 ⎯⎯⎯⎯⎯⎯⎯

 FAIL   two  g.test.ts > one
 FAIL   two  g.test.ts > two
Error: same
 ❯ h h.ts:1:28

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[2/3]⎯

⎯⎯⎯⎯⎯⎯ Unhandled Errors ⎯⎯⎯⎯⎯⎯

Vitest caught 1 unhandled error during the test run.

⎯⎯⎯⎯ Unhandled Rejection ⎯⎯⎯⎯⎯
Error: later
 ❯ run node_modules/runner/index.js:3:1
 ❯ un.test.ts:1:63

This error originated in \"un.test.ts\" test file.
⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯

 Test Files  2 failed (2)
      Tests  2 failed (2)
     Errors  1 error
   Duration  4ms
";
    let read = known(output);
    let read: Vec<_> = read.failures.iter().map(in_short).collect();
    let same = vec!["Error: same"];
    assert_eq!(
        read,
        [
            (
                "load.test.ts",
                Some("one"),
                Some(("load.test.ts", 1)),
                vec!["Error: Cannot find module './missing'"]
            ),
            (
                "g.test.ts > one",
                Some("two"),
                Some(("h.ts", 1)),
                same.clone()
            ),
            ("g.test.ts > two", Some("two"), Some(("h.ts", 1)), same),
            (
                "Unhandled Rejection",
                None,
                Some(("un.test.ts", 1)),
                vec!["Error: later"]
            ),
        ]
    );
}

#[test]
fn jest_gives_each_failed_test_its_place_and_message_and_nothing_a_test_logged() {
    assert_failures(JEST, &OF_JEST);
    assert_counted(JEST, 3, 2);
}

#[test]
fn a_failure_jest_lists_again_at_the_end_is_one_failure() {
    let (blocks, totals) = JEST.split_once("PASS ").unwrap();
    let again = format!("{blocks}Summary of all failing tests\n{blocks}PASS {totals}");
    assert_failures(&again, &OF_JEST);
}

#[test]
fn a_jest_project_is_the_package_of_its_failures() {
    let output = JEST
        .replace("FAIL jt/", "FAIL web packages/web/jt/")
        .replace("Console", "earlier");
    let read = known(&output);
    let last = in_short(read.failures.last().unwrap());
    assert_eq!(last.1, Some("web"));
    assert_eq!(last.2, Some(("packages/web/jt/load.spec.js", 1)));
}

#[test]
fn the_typescript_compiler_gives_each_error_plain_or_drawn() {
    assert_failures(TSC, &OF_TSC);
    let drawn = TSC
        .replace("(1,7):", ":1:7 -")
        .replace("(2,9):", ":2:9 -")
        .replace(
            "'number'.\n",
            "'number'.\n\n1 const a: number = \"x\"\n        ~\n\n",
        )
        + "\n\nFound 2 errors in 2 files.\n";
    assert_failures(&drawn, &OF_TSC);
    assert_failures(
        "error TS18003: No inputs were found in config file.\n",
        &[(
            "error TS18003: No inputs were found in config file.",
            None,
            &[],
        )],
    );
}

#[test]
fn eslint_gives_its_errors_and_not_its_warnings_in_both_outputs() {
    let expected: [Expected<'_>; 3] = [
        (
            "'a' is assigned a value but never used (no-unused-vars)",
            Some(("/w/src/a.js", 1)),
            &[],
        ),
        (
            "'foo' is not defined (no-undef)",
            Some(("/w/src/b.js", 12)),
            &[],
        ),
        (
            "Parsing error: The keyword 'let' is reserved",
            Some(("/w/src/b.js", 14)),
            &[],
        ),
    ];
    assert_failures(
        "
/w/src/a.js
  1:5   error    'a' is assigned a value but never used  no-unused-vars
  1:18  warning  Expected '===' and instead saw '=='     eqeqeq

/w/src/b.js
  12:1  error  'foo' is not defined  no-undef
  14:1  error  Parsing error: The keyword 'let' is reserved

✖ 4 problems (3 errors, 1 warning)
  0 errors and 1 warning potentially fixable with the `--fix` option.

",
        &expected,
    );
    assert_failures(
        "/w/src/a.js: line 1, col 5, Error - 'a' is assigned a value but never used. (no-unused-vars)
/w/src/a.js: line 1, col 18, Warning - Expected '===' and instead saw '=='. (eqeqeq)
/w/src/b.js: line 12, col 1, Error - 'foo' is not defined. (no-undef)
/w/src/b.js: line 14, col 1, Error - Parsing error: The keyword 'let' is reserved

4 problems
",
        &expected,
    );
}

#[test]
fn pytest_gives_each_test_of_its_summary_the_place_and_message_above_it() {
    assert_failures(PYTEST, &OF_PYTEST);
    assert_counted(PYTEST, 4, 1);
}

#[test]
fn pytest_is_read_without_its_tracebacks_and_without_its_summary() {
    let (before, summary) = PYTEST
        .split_once("=========================== short")
        .unwrap();
    let only_summary = format!("F.sxFE  [100%]\n=========================== short{summary}")
        .replace("========== 2", "2")
        .replace("0.16s ==========", "0.16s");
    assert_failures(
        &only_summary,
        &[
            (
                "t/test_a.py::test_a[x - y]",
                None,
                &["AssertionError: assert 'x - y' == 'z'"],
            ),
            ("t/test_b.py::TestC::test_m", None, &["RuntimeError: deep"]),
            ("t/test_b.py::test_fx", None, &["KeyError: 'k'"]),
        ],
    );
    assert_counted(&only_summary, 4, 1);
    let cut = known(before);
    let named: Vec<_> = cut.failures.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(
        named,
        ["ERROR at setup of test_fx", "test_a[x - y]", "TestC.test_m"]
    );
}

fn drawn(mark: &str, title: &str) -> String {
    let around = 80 - title.len() - 2;
    let before = mark.repeat(around / 2);
    let after = mark.repeat(around - around / 2);
    format!("{before} {title} {after}\n")
}

fn pytest_with_two_failures_and_an_error(printed: &str, summary: &str) -> String {
    [
        &drawn("=", "test session starts"),
        "collected 4 items\n\nt/test_a.py FE                 [ 50%]\nt/test_b.py Fs                 [100%]\n\n",
        &drawn("=", "ERRORS"),
        &drawn("_", "ERROR at setup of test_fx"),
        "\n>   def fx(): raise KeyError(\"k\")\nE   KeyError: 'k'\n\nt/test_a.py:9: KeyError\n",
        &drawn("=", "FAILURES"),
        &drawn("_", "test_a"),
        "\n>       assert 1 == 2\nE       assert 1 == 2\n\nt/test_a.py:4: AssertionError\n",
        &drawn("-", "Captured stdout call"),
        printed,
        &drawn("_", "test_b"),
        "\n>       assert 3 == 4\nE       assert 3 == 4\n\nt/test_b.py:9: AssertionError\n",
        summary,
        &drawn("=", "2 failed, 1 skipped, 1 error in 0.02s"),
    ]
    .concat()
}

const SKIPPED: &str = "SKIPPED [1] t/test_b.py:3: later\n";
const FAILED: &str =
    "FAILED t/test_a.py::test_a - assert 1 == 2\nFAILED t/test_b.py::test_b - assert 3 == 4\n";
const ERROR: &str = "ERROR t/test_a.py::test_fx - KeyError: 'k'\n";

fn assert_two_failures_and_an_error(output: &str, [error, a, b]: [&str; 3]) {
    assert_failures(
        output,
        &[
            (error, Some(("t/test_a.py", 9)), &["KeyError: 'k'"]),
            (a, Some(("t/test_a.py", 4)), &["assert 1 == 2"]),
            (b, Some(("t/test_b.py", 9)), &["assert 3 == 4"]),
        ],
    );
    assert_counted(output, 2, 1);
}

#[test]
fn pytest_gives_the_failures_its_summary_was_not_asked_to_list() {
    for (listed, names) in [
        (SKIPPED, ["ERROR at setup of test_fx", "test_a", "test_b"]),
        (
            FAILED,
            [
                "ERROR at setup of test_fx",
                "t/test_a.py::test_a",
                "t/test_b.py::test_b",
            ],
        ),
        (ERROR, ["t/test_a.py::test_fx", "test_a", "test_b"]),
    ] {
        let summary = drawn("=", "short test summary info") + listed;
        let output = pytest_with_two_failures_and_an_error("", &summary);
        assert_two_failures_and_an_error(&output, names);
    }
}

#[test]
fn a_heading_a_failed_test_printed_hides_no_later_failure_of_pytest_and_is_none() {
    let of_other_widths = "===== step 1 =====\n____ step 2 ____\n=== FAILURES ===\n==== PASSES ====\n==== short test summary info ====\nFAILED t/x.py::no - no\n==== 1 failed in 0.02s ====\n1 failed in 0.02s\n";
    let as_wide = drawn("=", "step 1") + &drawn("_", "step 2");
    let summary = drawn("=", "short test summary info");
    for printed in ["===== step 1 =====\n", of_other_widths, &as_wide] {
        for (summary, names) in [
            (
                format!("{summary}{FAILED}{ERROR}"),
                [
                    "t/test_a.py::test_fx",
                    "t/test_a.py::test_a",
                    "t/test_b.py::test_b",
                ],
            ),
            (
                format!("{summary}{SKIPPED}"),
                ["ERROR at setup of test_fx", "test_a", "test_b"],
            ),
            (
                String::new(),
                ["ERROR at setup of test_fx", "test_a", "test_b"],
            ),
        ] {
            let output = pytest_with_two_failures_and_an_error(printed, &summary);
            assert_two_failures_and_an_error(&output, names);
        }
    }
}

#[test]
fn a_failure_of_pytest_without_a_traceback_is_kept_and_a_printed_heading_is_not() {
    let without_a_traceback = drawn("_", "test_c") + "just words\n";
    let output = pytest_with_two_failures_and_an_error(&drawn("_", "step 2"), &without_a_traceback)
        .replace("= 2 failed", "= 3 failed");
    let read = known(&output);
    let named: Vec<_> = read.failures.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(
        named,
        ["ERROR at setup of test_fx", "test_a", "test_b", "test_c"]
    );
}

#[test]
fn a_report_a_plugin_adds_after_the_failures_of_pytest_is_no_failure() {
    let report =
        drawn("=", "a report") + &drawn("_", "of a plugin") + "t/test_a.py   3   0   100%\n";
    let output = pytest_with_two_failures_and_an_error("", &report);
    assert_two_failures_and_an_error(&output, ["ERROR at setup of test_fx", "test_a", "test_b"]);
}

#[test]
fn pytest_gives_a_file_it_could_not_collect_and_a_failed_subtest() {
    assert_failures(
        "============================= test session starts ==============================
collected 1 item / 1 error

==================================== ERRORS ====================================
_________________________ ERROR collecting t/test_c.py _________________________
/usr/lib64/python3.13/ast.py:46: in parse
    return compile(source, filename, mode, flags,
E     File \"/w/t/test_c.py\", line 3
E       def f(:
E   SyntaxError: invalid syntax
=================================== FAILURES ===================================
_______________________________ test_s [m] (i=1) _______________________________
t/test_s.py:2: in test_s
    with subtests.test(\"m\", i=1): assert 0
E   assert 0
=========================== short test summary info ============================
ERROR t/test_c.py
SUBFAILED[m] (i=1) t/test_s.py::test_s - assert 0
=============================== 1 failed, 1 error in 0.21s ===============================
",
        &[
            (
                "t/test_c.py",
                Some(("t/test_c.py", 3)),
                &[
                    "File \"/w/t/test_c.py\", line 3",
                    "  def f(:",
                    "SyntaxError: invalid syntax",
                ],
            ),
            (
                "t/test_s.py::test_s [m] (i=1)",
                Some(("t/test_s.py", 2)),
                &["assert 0"],
            ),
        ],
    );
}

#[test]
fn ruff_gives_each_finding_in_every_form_its_versions_print() {
    let source: &[&str] = &["1 | import os", "  |        ^^"];
    let concise = "src/a.py:1:8: F401 [*] `os` imported but unused\nsrc/b.py:2:7: invalid-syntax: Expected a parameter\nFound 2 errors.\n[*] 1 fixable with the `--fix` option.\n";
    let drawn = "F401 [*] `os` imported but unused
 --> src/a.py:1:8
  |
1 | import os
  |        ^^
  |
help: Remove unused import: `os`

invalid-syntax: Expected a parameter
 --> src/b.py:2:7
  |

Found 2 errors.
";
    let drawn_after_its_place = "error: Failed to parse src/b.py:2:7: Expected a parameter
src/a.py:1:8: F401 [*] `os` imported but unused
  |
1 | import os
  |        ^^
  |
  = help: Remove unused import: `os`

src/b.py:2:7: invalid-syntax: Expected a parameter
  |

Found 2 errors.
";
    for (output, source) in [
        (concise, &[][..]),
        (drawn, source),
        (drawn_after_its_place, source),
    ] {
        assert_failures(
            output,
            &[
                (
                    "F401 `os` imported but unused",
                    Some(("src/a.py", 1)),
                    source,
                ),
                (
                    "invalid-syntax: Expected a parameter",
                    Some(("src/b.py", 2)),
                    &[],
                ),
            ],
        );
    }
}

fn side_by_side(first: &str, second: &str, prefixes: [&str; 2]) -> String {
    let mut lines = [first.lines(), second.lines()];
    let mut output = String::new();
    loop {
        let mut ended = true;
        for (lines, prefix) in lines.iter_mut().zip(prefixes) {
            for line in lines.take(3) {
                ended = false;
                output.push_str(&format!("{prefix}{line}\n"));
            }
        }
        if ended {
            return output;
        }
    }
}

#[test]
fn a_prefixed_output_of_two_packages_gives_each_failure_its_package() {
    let other = VITEST.replace("expected 2", "expected 7");
    let turbo = ["@w/a:test: ", "@w/b:test: "];
    let pnpm = ["packages/a test: ", "packages/b test: "];
    for (announced, prefixes, packages, ended) in [
        (
            "@w/b:test: cache miss, executing 2c2d\n@w/a:test: cache miss, executing 612197\n",
            turbo,
            ["@w/a", "@w/b"],
            "@w/a:test: npm error code 1\n@w/a#test:  ERROR  command (/w/a) npm run test exited (1)\n\n ERROR  run failed: command  exited (1)\n",
        ),
        (
            "packages/a test$ vitest run\npackages/b test$ vitest run\n",
            pnpm,
            ["packages/a", "packages/b"],
            "packages/a test: Failed\n[ELIFECYCLE] Test failed. See above for more details.\n",
        ),
    ] {
        let prefixed = side_by_side(VITEST, &other, prefixes);
        let read = known(&format!("{announced}{prefixed}{ended}"));
        assert_eq!((read.tests_ran, read.tests_skipped), (Some(6), 4));
        for (package, said) in packages.into_iter().zip(["expected 2", "expected 7"]) {
            let of_it: Vec<_> = read
                .failures
                .iter()
                .filter(|failure| failure.package.as_deref() == Some(package))
                .map(in_short)
                .collect();
            let [sum, deep] = of_it.as_slice() else {
                panic!("{package}: {of_it:?}");
            };
            assert_eq!(sum.0, OF_VITEST[0].0);
            assert_eq!(sum.2, OF_VITEST[0].1);
            assert!(sum.3[0].contains(said), "{package}: {sum:?}");
            assert_eq!((deep.0, deep.2), (OF_VITEST[1].0, OF_VITEST[1].1));
        }
        assert_eq!(read.failures.len(), 4);
    }
}

#[test]
fn a_passing_run_that_prints_errors_gives_no_failure() {
    let logged = "error: fine\nsrc/a.ts(1,7): error TS2322: not real\nsrc/a.py:1:8: F401 `os` imported but unused\nsrc/a.js: line 1, col 5, Error - not real (rule)\nFAIL a.spec.js\n  ● not › real\n FAIL  b.test.ts > c\nAssertionError: x\n";
    let vitest = |logged: &str| {
        format!(
            "\n RUN  v3.2.4 /w\n\nstderr | ok.test.ts > prints error\n{logged}\n ✓ ok.test.ts (2 tests | 1 skipped) 14ms\n   ✓ prints error 3ms\n\n Test Files  1 passed (1)\n      Tests  1 passed | 1 skipped (2)\n   Start at  10:00:00\n   Duration  351ms (tests 3ms)\n\n"
        )
    };
    let indented: String = logged
        .lines()
        .map(|line| format!("      {line}\n"))
        .collect();
    let jest = format!(
        "PASS ok/ok.spec.js\n  ● Console\n\n    console.error\n{indented}\n      at Object.error (ok/ok.spec.js:1:38)\n\nTest Suites: 1 passed, 1 total\nTests:       1 skipped, 1 passed, 2 total\n"
    );
    let pytest = format!(
        "============================= test session starts ==============================\ncollected 2 items\n\nt/test_a.py::test_error {logged}PASSED\n\n==================================== PASSES ====================================\n__________________________________ test_error __________________________________\n----------------------------- Captured stdout call -----------------------------\n{logged}========================= 1 passed, 1 skipped in 0.02s =========================\n"
    );
    for output in [vitest(logged), vitest(VITEST), jest, pytest] {
        let read = known(&output);
        assert_eq!(read.failures, [], "{output}");
        assert_eq!(
            (read.tests_ran, read.tests_skipped),
            (Some(1), 1),
            "{output}"
        );
    }
}

#[test]
fn a_whole_run_a_failed_test_printed_is_no_failure_and_counts_no_test() {
    let nested = PYTEST.replace(
        "FAILED t/test_z.py::test_printed - not real\n",
        &format!("{PYTEST}{VITEST}{JEST}{TSC}"),
    );
    assert_failures(&nested, &OF_PYTEST);
    assert_counted(&nested, 4, 1);
}

#[test]
fn an_output_with_type_errors_and_failed_tests_gives_both() {
    for (tests, of_tests, ran) in [
        (VITEST, &OF_VITEST[..], 3),
        (JEST, &OF_JEST[..], 3),
        (PYTEST, &OF_PYTEST[..], 4),
    ] {
        let both = [&OF_TSC[..], of_tests].concat();
        assert_failures(&format!("{TSC}\n{tests}npm error code 1\n"), &both);
        let after = [of_tests, &OF_TSC[..]].concat();
        let output = format!("{tests}{TSC}");
        assert_failures(&output, &after);
        assert_eq!(known(&output).tests_ran, Some(ran));
    }
}

#[test]
fn the_counts_of_runs_one_after_another_are_added() {
    assert_counted(&format!("{VITEST}{VITEST}{JEST}{PYTEST}{PYTEST}"), 17, 8);
}
