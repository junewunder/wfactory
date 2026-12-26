#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use failures::{Before, Results, Told, results};

fn known(output: &str) -> Results {
    results(output.as_bytes())
        .unwrap()
        .unwrap_or_else(|| panic!("not recognised:\n{output}"))
}

fn told(now: &str, before: &str) -> Vec<(String, Told)> {
    known(now)
        .told_beside(Before::Failed(&known(before)))
        .into_iter()
        .map(|(name, told)| (name.to_owned(), told))
        .collect()
}

fn only(now: &str, before: &str) -> Told {
    let told = told(now, before);
    assert_eq!(told.len(), 1, "{told:?}");
    told[0].1
}

fn binary(krate: &str, hash: &str, lines: &str, ended: bool) -> String {
    let end = match ended {
        true => {
            "\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n"
        }
        false => "",
    };
    format!(
        "     Running unittests src/lib.rs (/some/{hash}/target/debug/deps/{krate}-{hash})\n\nrunning 2 tests\n{lines}{end}"
    )
}

const NOW: &str = "0123456789abcdef";
const THEN: &str = "fedcba9876543210";

#[test]
fn a_test_failing_on_both_sides_is_earlier_and_one_that_passed_before_is_new() {
    assert_eq!(
        told(
            "test a ... FAILED\ntest b ... FAILED\ntest c ... ok\n",
            "test a ... FAILED\ntest b ... ok\ntest c ... FAILED\n",
        ),
        [
            (String::from("a"), Told::Earlier),
            (String::from("b"), Told::New)
        ]
    );
}

#[test]
fn a_run_that_passed_before_makes_every_failure_new() {
    let now = known("test a ... FAILED\ntest b ... FAILED\n");
    assert_eq!(
        now.told_beside(Before::Passed),
        [("a", Told::New), ("b", Told::New)]
    );
}

#[test]
fn a_test_of_the_same_name_in_another_crate_is_another_test_and_a_rebuilt_crate_is_the_same() {
    let fails = "test tests::adds ... FAILED\n";
    let passes = "test tests::adds ... ok\n";
    let now = binary("first", NOW, passes, true) + &binary("second", NOW, fails, true);
    let same = binary("first", THEN, passes, true) + &binary("second", THEN, fails, true);
    let other = binary("first", THEN, fails, true) + &binary("second", THEN, passes, true);
    assert_eq!(only(&now, &same), Told::Earlier);
    assert_eq!(only(&now, &other), Told::New);
}

#[test]
fn a_test_with_no_result_before_is_new_only_if_its_binary_ran_to_its_end_then() {
    let now = binary("one", NOW, "test added ... FAILED\n", true);
    let ended = binary("one", THEN, "test other ... FAILED\n", true);
    let stopped = binary("one", THEN, "test other ... FAILED\n", false);
    let another = binary("two", THEN, "test other ... FAILED\n", true);
    assert_eq!(only(&now, &ended), Told::New);
    assert_eq!(only(&now, &stopped), Told::NoResultBefore);
    assert_eq!(only(&now, &another), Told::NoResultBefore);
    let did_not_build = "error[E0425]: cannot find value `x` in this scope\n --> src/lib.rs:1:1\n";
    assert_eq!(only(&now, did_not_build), Told::NoResultBefore);
}

#[test]
fn a_name_that_fits_several_tests_before_is_not_told() {
    assert_eq!(
        only(
            "test a ... FAILED\n",
            "running 1 test\ntest a ... FAILED\n\nrunning 1 test\ntest a ... ok\n"
        ),
        Told::SeveralOfThatName
    );
}

#[test]
fn a_doc_test_that_moved_to_another_line_is_the_same_test() {
    let at = |line: u32| format!("test src/lib.rs - add (line {line}) ... FAILED\n");
    assert_eq!(only(&at(9), &at(3)), Told::Earlier);
}

#[test]
fn an_error_of_the_build_is_told_by_its_words_and_file_whatever_its_line() {
    let error =
        |file: &str, line: u32| format!("error: unused variable: `x`\n --> {file}:{line}:9\n\n");
    let other = |file: &str| format!("error: unused import: `y`\n --> {file}:1:5\n\n");
    let now = error("src/a.rs", 9);
    assert_eq!(only(&now, &error("src/a.rs", 3)), Told::Earlier);
    assert_eq!(only(&now, &other("src/a.rs")), Told::New);
    assert_eq!(only(&now, &error("src/b.rs", 9)), Told::NoResultBefore);
    assert_eq!(only(&now, "test a ... FAILED\n"), Told::New);
    let twice = now.clone() + &error("src/a.rs", 20);
    let told = told(&twice, &now);
    assert_eq!(told.len(), 2);
    assert!(
        told.iter()
            .all(|(_, told)| *told == Told::SeveralOfThatName),
        "{told:?}"
    );
}
