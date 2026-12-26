#![allow(clippy::unwrap_used)]

use failures::{Verdict, verdict};

const FAILED: &str = "test result: FAILED. 3 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
const PASSED: &str = "test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
const RERUN: &str = "\nerror: test failed, to rerun pass `--lib`\n";

fn failed(failures: u64) -> Option<Verdict> {
    Some(Verdict::Failed {
        failures: Some(failures),
    })
}

#[test]
fn an_output_cut_to_its_last_lines_still_tells_how_many_failed() {
    let names = "failures:\n    a\n    b\n\n";
    let again = format!("{names}{FAILED}");
    for (output, expected) in [
        (format!("\n{FAILED}{RERUN}"), failed(2)),
        (format!("    b\n\n{FAILED}{RERUN}"), failed(2)),
        (format!("{names}{FAILED}{RERUN}"), failed(2)),
        (format!("{again}{again}"), failed(2)),
        (format!("test a ... FAILED\n{FAILED}"), failed(2)),
        (format!("{PASSED}{FAILED}{FAILED}"), failed(4)),
        (
            String::from(RERUN),
            Some(Verdict::Failed { failures: None }),
        ),
        (
            String::from("error: 2 targets failed:\n    `--lib`\n    `--test a`\n"),
            Some(Verdict::Failed { failures: None }),
        ),
        (
            String::from("error: could not compile `a` (lib) due to 3 previous errors\n"),
            failed(3),
        ),
        (
            String::from(
                "error[E0308]: mismatched types\n --> src/a.rs:3:18\n\nerror: could not compile `a` (lib) due to 1 previous error; 2 warnings emitted\n",
            ),
            failed(1),
        ),
    ] {
        assert_eq!(verdict(output.as_bytes()).unwrap(), expected, "{output}");
    }
}

#[test]
fn the_failures_of_other_tools_than_cargo_are_counted_too() {
    for (output, failures) in [
        (
            "=========================== short test summary info ============================\nFAILED tests/test_a.py::test_one - assert 1 == 2\nFAILED tests/test_b.py::test_two - assert 3 == 4\n========================= 2 failed, 3 passed in 0.02s ==========================\n",
            2,
        ),
        ("src/a.ts(3,1): error TS1005: ';' expected.\n", 1),
        (
            "@w/a:tsc: cache miss, executing 0f\n@w/a:tsc: src/a.ts(3,1): error TS1005: ';' expected.\n",
            1,
        ),
    ] {
        assert_eq!(
            verdict(output.as_bytes()).unwrap(),
            failed(failures),
            "{output}"
        );
    }
}

#[test]
fn a_pass_is_told_from_an_output_that_says_nothing() {
    for (output, expected) in [
        (PASSED, Some(Verdict::TestsPassed)),
        (
            "    Finished `dev` profile [unoptimized] target(s) in 0.1s\n",
            Some(Verdict::Built),
        ),
        ("", None),
        ("\n\n", None),
        ("   Compiling a v0.1.0 (/w/a)\n", None),
        ("running 5 tests\ntest a ... ok\n", None),
        ("FAILED\nerror: made up\n2 failed\n", None),
    ] {
        assert_eq!(verdict(output.as_bytes()).unwrap(), expected, "{output}");
    }
}
