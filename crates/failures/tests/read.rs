#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use failures::{
    Failure, MESSAGE_LINE_CHARS, MESSAGE_LINES, Place, WhatFailed, first_panic, read,
    read_actions_log, tests_ran,
};

fn known(output: impl AsRef<[u8]>) -> WhatFailed {
    let output = output.as_ref();
    read(output)
        .unwrap()
        .unwrap_or_else(|| panic!("not recognised:\n{}", String::from_utf8_lossy(output)))
}

fn failure(name: &str, at: Option<(&str, u32)>, message: &[&str]) -> Failure {
    Failure {
        name: name.to_owned(),
        package: None,
        at: at.map(|(file, line)| Place {
            file: file.to_owned(),
            line,
        }),
        message: message.iter().map(|line| String::from(*line)).collect(),
    }
}

fn one_failed(krate: &str, test: &str, left: u32) -> String {
    format!(
        "     Running unittests src/lib.rs (target/debug/deps/{krate}-0123456789abcdef)

running 2 tests
test tests::holds ... ok
test {test} ... FAILED

failures:

---- {test} stdout ----
it printed this first

thread '{test}' (4242) panicked at crates/{krate}/src/lib.rs:7:9:
assertion `left == right` failed
  left: {left}
 right: 0
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    {test}

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.01s

error: test failed, to rerun pass `-p {krate} --lib`
"
    )
}

fn adds_up(krate: &str, left: u32) -> Failure {
    failure(
        "tests::adds_up",
        Some((&format!("crates/{krate}/src/lib.rs"), 7)),
        &[
            "assertion `left == right` failed",
            &format!("  left: {left}"),
            " right: 0",
        ],
    )
}

#[test]
fn a_failure_is_read_however_much_is_printed_after_it() {
    let output = one_failed("first", "tests::adds_up", 1) + &"more\n".repeat(20_000);
    let read = known(output);
    assert_eq!(read.failures, [adds_up("first", 1)]);
    assert_eq!(read.tests_ran, Some(2));
    assert_eq!(read.started_and_not_finished, Vec::<String>::new());
}

#[test]
fn tests_of_one_name_failing_in_two_crates_are_two_failures() {
    let output =
        one_failed("first", "tests::adds_up", 1) + &one_failed("second", "tests::adds_up", 2);
    let read = known(output);
    assert_eq!(read.failures, [adds_up("first", 1), adds_up("second", 2)]);
    assert_eq!(read.tests_ran, Some(4));
}

#[test]
fn a_failure_the_output_repeats_for_the_same_binary_is_one_failure() {
    let once = one_failed("first", "tests::adds_up", 1);
    assert_eq!(known(once.clone() + &once).failures, [adds_up("first", 1)]);
}

#[test]
fn colours_carriage_returns_and_bytes_that_are_no_utf_8_do_not_hide_a_failure() {
    let plain = one_failed("first", "tests::adds_up", 1);
    let expected = [adds_up("first", 1)];
    let coloured = plain
        .replace("FAILED", "\u{1b}[31mFAILED\u{1b}(B\u{1b}[m")
        .replace("---- ", "\u{1b}[1m---- ")
        .replace("thread '", "\u{1b}[33mthread '")
        .replace("failures:", "\u{1b}[1mfailures:\u{1b}[0m");
    assert_eq!(known(coloured), known(&plain));
    assert_eq!(known(&plain).failures, expected);
    assert_eq!(known(plain.replace('\n', "\r\n")).failures, expected);
    let overwritten = plain
        .replace("---- t", "\rBuilding 3/4\r---- t")
        .replace("thread '", "50%\rthread '");
    assert_eq!(known(overwritten).failures, expected);
    let mut bytes = b"\xff\xfe\x00 binary \xc3\n".to_vec();
    bytes.extend(plain.replace("printed this", "printed \u{0}").bytes());
    let at = bytes.windows(2).position(|pair| pair == b"it").unwrap();
    bytes.insert(at, 0xff);
    assert_eq!(known(bytes).failures, expected);
}

#[test]
fn coloured_verdicts_with_no_captured_output_are_read_as_the_plain_ones() {
    let coloured = |plain: &str| {
        plain
            .replace("FAILED", "\u{1b}[31mFAILED\u{1b}(B\u{1b}[m")
            .replace("ok", "\u{1b}[32mok\u{1b}(B\u{1b}[m")
    };
    for (plain, expected) in [
        (
            "running 2 tests\ntest a ... FAILED\ntest b has been running for over 60 seconds\n",
            WhatFailed {
                failures: vec![failure("a", None, &[])],
                started_and_not_finished: vec![String::from("b")],
                tests_ran: Some(1),
                tests_skipped: 0,
            },
        ),
        (
            "running 2 tests\ntest a ... FAILED\ntest b ... ok\n",
            WhatFailed {
                failures: vec![failure("a", None, &[])],
                started_and_not_finished: Vec::new(),
                tests_ran: Some(2),
                tests_skipped: 0,
            },
        ),
        (
            "running 1 test\n\nfailures:\n\nfailures:\n    only_listed\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n",
            WhatFailed {
                failures: vec![failure("only_listed", None, &[])],
                started_and_not_finished: Vec::new(),
                tests_ran: Some(1),
                tests_skipped: 0,
            },
        ),
    ] {
        assert_eq!(known(plain), expected, "{plain}");
        assert_eq!(known(coloured(plain)), expected, "{plain}");
    }
}

#[test]
fn an_output_in_no_known_format_is_not_recognised() {
    for output in [
        "",
        "error: made up\nfatal: also made up\n",
        "error: a tool with\nmore than one line\n\nfailures:\n    a list\n",
        "FAILED tests/test_a.py::test_b - assert 1 == 2\nsome failed, 3 passed in a while\n",
        " FAIL  src/a.test.ts > b\nAssertionError: no\n",
        "FAIL\tsome/package\t0.1s\n",
        "npm error code 1\nnpm error command sh -c vitest run\n[ELIFECYCLE] Test failed. See above for more details.\n",
        "ok\nFAILED\n",
        "     Running a script (quickly)\nit went wrong\n",
        "thread 'main' panicked at src/main.rs:2:5:\nno test here\n",
        "error: could not compile `a` (lib) due to 1 previous error\n",
    ] {
        assert_eq!(read(output.as_bytes()).unwrap(), None, "{output}");
    }
}

#[test]
fn a_run_whose_tests_all_passed_is_recognised_with_its_count_and_no_failure() {
    let read = known(
        "\nrunning 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ignored, slow\n\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
    );
    assert_eq!(
        read,
        WhatFailed {
            tests_ran: Some(2),
            tests_skipped: 1,
            ..WhatFailed::default()
        }
    );
}

#[test]
fn a_run_stopped_midway_names_the_tests_that_had_started_and_not_finished() {
    let side_by_side = known(
        "running 4 tests
test quick ... ok
test slow has been running for over 60 seconds
test slow_and_done has been running for over 60 seconds
test stuck has been running for over 60 seconds
test slow_and_done ... ok
",
    );
    assert_eq!(side_by_side.started_and_not_finished, ["slow", "stuck"]);
    assert_eq!(side_by_side.tests_ran, Some(2));
    assert_eq!(side_by_side.failures, []);
    let one_at_a_time = known(
        "running 3 tests\ntest quick ... it printed\nok\ntest broken ... FAILED\ntest stuck ... ",
    );
    assert_eq!(one_at_a_time.started_and_not_finished, ["stuck"]);
    assert_eq!(one_at_a_time.tests_ran, Some(2));
    assert_eq!(one_at_a_time.failures, [failure("broken", None, &[])]);
}

#[test]
fn a_test_binary_killed_by_a_signal_is_a_failure_and_names_what_it_was_running() {
    let read = known(
        "     Running tests/deep.rs (target/debug/deps/deep-0123456789abcdef)

running 2 tests
test fine ... ok
test deep ... 
thread 'main' (7) panicked at tests/deep.rs:9:5:
twice

error: test failed, to rerun pass `--test deep`

Caused by:
  process didn't exit successfully: `target/debug/deps/deep-0123456789abcdef` (signal: 6, SIGABRT: process abort signal)
",
    );
    assert_eq!(
        read.failures,
        [failure(
            "tests/deep.rs",
            Some(("tests/deep.rs", 9)),
            &[
                "twice",
                "process didn't exit successfully: `target/debug/deps/deep-0123456789abcdef` (signal: 6, SIGABRT: process abort signal)",
            ]
        )]
    );
    assert_eq!(read.started_and_not_finished, ["deep"]);
}

#[test]
fn the_message_of_a_failed_test_is_why_it_failed_wherever_that_stands_in_what_it_printed() {
    let block = |printed: &str| {
        known(format!(
            "running 1 test\ntest t ... FAILED\n\nfailures:\n\n---- t stdout ----\n{printed}\n\nfailures:\n    t\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n"
        ))
        .failures
    };
    let noise = "noise\n".repeat(100);
    for (printed, at, message) in [
        (
            format!(
                "{noise}thread 'worker' (3) panicked at src/worker.rs:1:1:\nin the worker\nthread 't' (2) panicked at src/t.rs:2:2:\nin the test\nstack backtrace:\n   0: main\n"
            ),
            Some(("src/t.rs", 2)),
            vec!["in the test"],
        ),
        (
            format!("{noise}thread '<unnamed>' panicked at src/worker.rs:1:1:\nin the worker\n"),
            Some(("src/worker.rs", 1)),
            vec!["in the worker"],
        ),
        (
            String::from("thread 't' panicked at 'the old way, with commas', src/t.rs:3:4\n"),
            Some(("src/t.rs", 3)),
            vec!["'the old way, with commas'"],
        ),
        (
            format!("{noise}Error: NotFound\n"),
            None,
            vec!["Error: NotFound"],
        ),
        (
            String::from("note: test did not panic as expected at src/t.rs:5:4\n"),
            None,
            vec!["note: test did not panic as expected at src/t.rs:5:4"],
        ),
        (
            String::from(
                "thread 't' (2) panicked at src/t.rs:2:2:\nnested:\ntest result: FAILED. 0 passed; 9 failed; 0 ignored\n",
            ),
            Some(("src/t.rs", 2)),
            vec![
                "nested:",
                "test result: FAILED. 0 passed; 9 failed; 0 ignored",
            ],
        ),
    ] {
        assert_eq!(block(&printed), [failure("t", at, &message)], "{printed}");
    }
}

const A_WHOLE_FAILED_RUN: &str = "     Running tests/broken.rs (/tmp/broken-01)

running 2 tests
test b ... FAILED
test c ... FAILED

failures:

---- b stdout ----

thread 'b' (9) panicked at tests/broken.rs:1:1:
why b
---- c stdout ----
error[E0308]: mismatched types
 --> src/c.rs:3:18


failures:
    b
    c

test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out

error: test failed, to rerun pass `--test broken`
";

fn a_run_with_two_failed(verdicts: &str, outer: &str) -> String {
    format!(
        "     Running unittests src/main.rs (/t/xtask-ab)

running 90 tests
{verdicts}
failures:

---- outer stdout ----
{outer}

---- outer2 stdout ----

thread 'outer2' (6) panicked at src/y.rs:9:14:
why outer2


failures:
    a_silent_one
    outer
    outer2

test result: FAILED. 87 passed; 3 failed; 0 ignored; 0 measured; 0 filtered out

     Running tests/next.rs (/t/next-cd)

running 1 test
test outer ... FAILED

failures:

---- outer stdout ----
why the next

failures:
    outer

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
"
    )
}

#[test]
fn a_whole_failed_run_that_a_failed_test_printed_is_no_failure_and_ends_nothing() {
    let named = "test outer ... FAILED\ntest a_silent_one ... FAILED\ntest outer2 ... FAILED\n";
    let quiet = "F.F.F\n";
    let panic = "thread 'outer' (5) panicked at src/x.rs:8:13:\nwrong names:";
    let quoted = A_WHOLE_FAILED_RUN;
    let mut in_the_message: Vec<&str> = quoted.lines().filter(|line| !line.is_empty()).collect();
    in_the_message.insert(0, "wrong names:");
    let ends_at = in_the_message
        .iter()
        .position(|line| line.starts_with("thread 'b'"))
        .unwrap();
    in_the_message.truncate(ends_at);
    for verdicts in [named, quiet] {
        for (outer, message) in [
            (format!("{panic}\n{quoted}"), in_the_message.as_slice()),
            (format!("{quoted}{panic}\n"), &["wrong names:"]),
            (
                format!("{quoted}{quoted}{panic}\n{quoted}"),
                in_the_message.as_slice(),
            ),
        ] {
            let output = a_run_with_two_failed(verdicts, &outer);
            let read = known(&output);
            let mut failures = read.failures;
            failures.sort_by_key(|failure| failure.name == "a_silent_one");
            assert_eq!(
                failures,
                [
                    failure("outer", Some(("src/x.rs", 8)), message),
                    failure("outer2", Some(("src/y.rs", 9)), &["why outer2"]),
                    failure("outer", None, &["why the next"]),
                    failure("a_silent_one", None, &[]),
                ],
                "{output}"
            );
            assert_eq!(read.tests_ran, Some(91), "{output}");
            assert_eq!(read.started_and_not_finished, Vec::<String>::new());
        }
    }
}

#[test]
fn a_run_cut_off_inside_a_failed_test_that_printed_a_failed_run_gives_only_the_real_ones() {
    let whole = a_run_with_two_failed(
        "test outer ... FAILED\ntest outer2 ... FAILED\n",
        A_WHOLE_FAILED_RUN,
    );
    let (cut, _) = whole.split_once("why outer2").unwrap();
    let read = known(cut);
    let names: Vec<&str> = read
        .failures
        .iter()
        .map(|failure| failure.name.as_str())
        .collect();
    assert_eq!(names, ["outer", "outer2"]);
    assert_eq!(read.tests_ran, Some(2));
}

#[test]
fn a_quoted_list_that_ends_in_text_stays_in_the_message() {
    let read = known(
        "running 1 test
test t ... FAILED

failures:

---- t stdout ----
thread 't' (2) panicked at src/t.rs:2:2:
wanted
failures:
    other
and got this


failures:
    t

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
",
    );
    assert_eq!(
        read.failures,
        [failure(
            "t",
            Some(("src/t.rs", 2)),
            &["wanted", "failures:", "    other", "and got this"]
        )]
    );
}

#[test]
fn a_test_whose_output_is_not_captured_keeps_its_panic() {
    let read = known(
        "running 2 tests
thread 'a' (3) panicked at src/a.rs:1:1:
why a
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
test a ... FAILED
test b ... ok

failures:

failures:
    a
    never_said_on_its_line

test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out
",
    );
    assert_eq!(
        read.failures,
        [
            failure("a", Some(("src/a.rs", 1)), &["why a"]),
            failure("never_said_on_its_line", None, &[]),
        ]
    );
    let one_at_a_time = known(
        "running 1 test\ntest a ... \nthread 'main' (3) panicked at src/a.rs:1:1:\nwhy a\nFAILED\n",
    );
    assert_eq!(
        one_at_a_time.failures,
        [failure("a", Some(("src/a.rs", 1)), &["why a"])]
    );
}

#[test]
fn what_a_passing_test_printed_is_no_failure() {
    let output = one_failed("first", "tests::adds_up", 1).replacen(
        "failures:",
        "successes:\n\n---- tests::holds stdout ----\nthread 'x' panicked at src/x.rs:1:1:\ncaught\n\nsuccesses:\n    tests::holds\n\nfailures:",
        1,
    );
    assert_eq!(known(output).failures, [adds_up("first", 1)]);
    let quoting = known(format!(
        "running 1 test\ntest t ... ok\n\nsuccesses:\n\n---- t stdout ----\n{A_WHOLE_FAILED_RUN}\n\nsuccesses:\n    t\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"
    ));
    assert_eq!(quoting.tests_ran, Some(1));
    let names: Vec<String> = quoting.failures.into_iter().map(|it| it.name).collect();
    assert_eq!(names, Vec::<String>::new());
}

#[test]
fn compiler_and_clippy_errors_are_read_and_their_summaries_and_warnings_are_not() {
    let clippy = "error: used `unwrap()` on an `Option` value
  --> src/b.rs:9:5
   |
9  |     x.unwrap();
   |     ^^^^^^^^^^
   |
   = note: requested on the command line with `-D clippy::unwrap-used`
";
    let output = format!(
        "   Compiling a v0.1.0 (/w/a)
warning: unused variable: `y`
 --> src/a.rs:1:1

error[E0308]: mismatched types
 --> crates/a/src/a.rs:3:18
  |
3 |     let x: u32 = \"\";
  |            ---   ^^ expected `u32`, found `&str`

{clippy}
{clippy}
error: linking with `cc` failed: exit status: 1
  |
  = note: ld: cannot find -lmade_up

error[E0463]: can't find crate for `made_up`

error: aborting due to 4 previous errors

error: could not compile `a` (lib) due to 4 previous errors
"
    );
    let read = known(output);
    let named: Vec<(&str, Option<(&str, u32)>)> = read
        .failures
        .iter()
        .map(|failure| {
            (
                failure.name.as_str(),
                failure.at.as_ref().map(|at| (at.file.as_str(), at.line)),
            )
        })
        .collect();
    assert_eq!(
        named,
        [
            (
                "error[E0308]: mismatched types",
                Some(("crates/a/src/a.rs", 3))
            ),
            (
                "error: used `unwrap()` on an `Option` value",
                Some(("src/b.rs", 9))
            ),
            ("error: linking with `cc` failed: exit status: 1", None),
            ("error[E0463]: can't find crate for `made_up`", None),
        ]
    );
    assert_eq!(
        read.failures[0].message,
        [
            "3 |     let x: u32 = \"\";",
            "  |            ---   ^^ expected `u32`, found `&str`"
        ]
    );
    assert_eq!(read.tests_ran, None);
}

#[test]
fn one_output_gives_what_both_formats_find_once_and_in_its_order() {
    let compile_error = "error[E0308]: mismatched types\n --> src/a.rs:3:18\n  |\n\n";
    let printed_by_the_test = one_failed("first", "tests::adds_up", 1)
        .replace("it printed this first\n", &format!("{compile_error}\n"));
    let read = known(format!(
        "{compile_error}{printed_by_the_test}error[E0425]: cannot find value `z`\n --> src/z.rs:1:1\n"
    ));
    let names: Vec<&str> = read
        .failures
        .iter()
        .map(|failure| failure.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "error[E0308]: mismatched types",
            "tests::adds_up",
            "error[E0425]: cannot find value `z`"
        ]
    );
}

#[test]
fn a_compiler_error_is_a_failure_only_where_no_test_printed_it() {
    let error =
        |folder: &str| format!("error[E0308]: mismatched types\n --> {folder}/src/lib.rs:3:18\n\n");
    let run_that_printed = |folder: &str| {
        one_failed("first", "tests::adds_up", 1).replace("it printed this first\n", &error(folder))
    };
    let twice = run_that_printed("/tmp/one") + &run_that_printed("/tmp/two");
    assert_eq!(known(&twice).failures, [adds_up("first", 1)]);
    let and_for_real = known(twice + &error("/tmp/two"));
    assert_eq!(
        and_for_real.failures,
        [
            adds_up("first", 1),
            failure(
                "error[E0308]: mismatched types",
                Some(("/tmp/two/src/lib.rs", 3)),
                &[]
            ),
        ]
    );
}

#[test]
fn a_message_keeps_its_first_lines_and_the_start_of_a_long_one() {
    let long = "é".repeat(MESSAGE_LINE_CHARS + 1);
    let read = known(format!(
        "running 1 test\n---- t stdout ----\nthread 't' (2) panicked at src/t.rs:2:2:\n{long}\n{}",
        "line\n".repeat(50)
    ));
    let message = &read.failures[0].message;
    assert_eq!(message.len(), MESSAGE_LINES);
    assert_eq!(message[0], "é".repeat(MESSAGE_LINE_CHARS) + "…");
}

#[test]
fn the_tests_that_ran_are_counted_over_the_whole_output() {
    let title = |name: &str| {
        format!("     Running tests/{name}.rs (target/debug/deps/{name}-0123456789abcdef)\n")
    };
    let none = "\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s\n\n";
    let three = "\nrunning 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\n\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n";
    let ignored = "\nrunning 1 test\ntest a ... ignored\n\ntest result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n";
    for (output, ran) in [
        (format!("{}{none}{}{none}", title("a"), title("b")), Some(0)),
        (format!("{}{ignored}", title("a")), Some(0)),
        (none.repeat(2), Some(0)),
        (
            format!("{}{none}{}{three}", title("a"), title("b")),
            Some(3),
        ),
        (
            format!("{}{three}{}{none}", title("a"), title("b")),
            Some(3),
        ),
        (
            format!("{}all good\n{}{none}", title("own_harness"), title("b")),
            None,
        ),
        (
            format!("{}{none}{}all good\n", title("a"), title("own_harness")),
            None,
        ),
        (
            format!("{}all good\n{}{three}", title("own_harness"), title("b")),
            Some(3),
        ),
        (
            String::from("error[E0308]: mismatched types\n --> src/a.rs:1:1\n"),
            None,
        ),
        (String::from("Finished in 2s\n"), None),
    ] {
        assert_eq!(tests_ran(output.as_bytes()).unwrap(), ran, "{output}");
    }
}

#[test]
fn the_first_panic_of_a_program_is_read_with_its_place_and_message() {
    for (output, expected) in [
        (
            "starting\n\nthread 'main' (7) panicked at src/main.rs:3:5:\nno such port\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\nclosing\nthread 'late' panicked at src/late.rs:9:1:\nanother\n",
            Some(failure(
                "thread 'main' panicked",
                Some(("src/main.rs", 3)),
                &["no such port"],
            )),
        ),
        (
            "thread 'a' panicked at src/a.rs:1:1:\none\nthread 'b' panicked at src/b.rs:2:2:\ntwo\n",
            Some(failure(
                "thread 'a' panicked",
                Some(("src/a.rs", 1)),
                &["one"],
            )),
        ),
        ("all quiet\n", None),
    ] {
        assert_eq!(
            first_panic(output.as_bytes()).unwrap(),
            expected,
            "{output}"
        );
    }
}

#[test]
fn an_error_line_of_an_actions_log_is_a_failure_unless_another_failure_holds_it() {
    let log = format!(
        "##[group]Run make\n##[error]no such lint\n##[error]no such lint\n##[error]src/a.ts(3,1): error TS1005: no\nmake: failed\n{}##[error]error: cannot link\n##[error]Process completed with exit code 101.\n",
        one_failed("first", "tests::adds_up", 1)
            .replace("it printed this first", "##[error]printed by the test")
    );
    let read = read_actions_log(log.lines()).unwrap();
    assert_eq!(
        read.failures,
        [
            failure("no such lint", None, &[]),
            failure("error TS1005: no", Some(("src/a.ts", 3)), &[]),
            adds_up("first", 1),
            failure("error: cannot link", None, &[]),
        ]
    );
}

#[test]
fn a_line_that_says_only_how_a_step_ended_is_no_failure() {
    for ended in [
        "Process completed with exit code 1.",
        "The operation was canceled.",
        "The process '/usr/bin/git' failed with exit code 128",
        "The action 'Run tests' has timed out after 5 minutes.",
    ] {
        for said in [ended.to_owned(), format!("Error: {ended}")] {
            assert_eq!(read_actions_log([&*format!("##[error]{said}")]), None);
        }
    }
}

#[test]
fn an_error_of_several_lines_is_one_failure_with_the_lines_after_its_first_as_its_message() {
    let messages = [
        "##[error]Deploy failed:\nno such host",
        "##[error]Deploy failed:\nno such host",
        "##[error]Deploy failed:\nno such user",
        "cleaning up",
    ];
    assert_eq!(
        read_actions_log(messages).unwrap().failures,
        [
            failure("Deploy failed:", None, &["no such host"]),
            failure("Deploy failed:", None, &["no such user"]),
        ]
    );
}
