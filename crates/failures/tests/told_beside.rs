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
    assert_eq!(only(&now, &other("src/a.rs")), Told::NoResultBefore);
    assert_eq!(only(&now, &error("src/b.rs", 9)), Told::NoResultBefore);
    assert_eq!(only(&now, "test a ... FAILED\n"), Told::NoResultBefore);
    assert_eq!(
        known(&now).told_beside(Before::Passed),
        [("error: unused variable: `x`", Told::New)]
    );
    let twice = now.clone() + &error("src/a.rs", 20);
    let told = told(&twice, &now);
    assert_eq!(told.len(), 2);
    assert!(
        told.iter()
            .all(|(_, told)| *told == Told::SeveralOfThatName),
        "{told:?}"
    );
}

#[test]
fn an_error_an_earlier_phase_of_the_build_may_have_hidden_is_not_called_new() {
    let unresolved =
        "error[E0425]: cannot find value `x` in this scope\n --> src/a.rs:3:5\n  |\n\n";
    let moved = "error[E0382]: use of moved value: `y`\n --> src/a.rs:9:5\n  |\n\n";
    assert_eq!(only(moved, unresolved), Told::NoResultBefore);
}

#[test]
fn an_error_of_a_step_after_the_tests_that_failed_before_is_not_called_new() {
    let tests = binary("one", THEN, "test a ... FAILED\ntest b ... ok\n", true);
    let lint = binary("one", NOW, "test a ... ok\ntest b ... ok\n", true)
        + "error: this could be a `const fn`\n --> src/a.rs:9:5\n  |\n\n";
    assert_eq!(only(&lint, &tests), Told::NoResultBefore);
}

fn ended_with(lines: &str, totals: &str) -> String {
    binary("one", NOW, lines, false) + &format!("\ntest result: {totals}; finished in 0.01s\n\n")
}

#[test]
fn a_test_that_a_filter_left_out_before_is_not_called_new() {
    let before = ended_with(
        "test quick::a ... FAILED\n",
        "FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 40 filtered out",
    );
    let slow = ended_with(
        "test slow::b ... FAILED\n",
        "FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 40 filtered out",
    );
    let now = ended_with(
        "test quick::a ... ok\n",
        "ok. 1 passed; 0 failed; 0 ignored; 0 measured; 40 filtered out",
    ) + &slow;
    assert_eq!(only(&now, &before), Told::NoResultBefore);
    assert_eq!(only(&slow, &before), Told::NoResultBefore);
}

#[test]
fn a_test_that_was_ignored_before_is_not_called_new() {
    let totals = "FAILED. 0 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out";
    let now = ended_with("test slow ... FAILED\n", totals);
    let named = ended_with("test a ... FAILED\ntest slow ... ignored, slow\n", totals);
    let counted = ended_with("test a ... FAILED\n", totals);
    let another = ended_with("test a ... FAILED\ntest b ... ignored\n", totals);
    assert_eq!(only(&now, &named), Told::NoResultBefore);
    assert_eq!(only(&now, &counted), Told::NoResultBefore);
    assert_eq!(only(&now, &another), Told::New);
}

#[test]
fn a_failure_in_a_second_run_of_a_binary_that_ran_once_before_is_not_called_new() {
    let whole = "0 ignored; 0 measured; 0 filtered out";
    let before = ended_with(
        "test a ... FAILED\ntest b ... ok\n",
        &format!("FAILED. 1 passed; 1 failed; {whole}"),
    );
    let first = ended_with(
        "test a ... ok\ntest b ... ok\n",
        &format!("ok. 2 passed; 0 failed; {whole}"),
    );
    let second = |failed: &str| {
        first.clone()
            + &ended_with(
                &format!("test {failed} ... FAILED\n"),
                &format!("FAILED. 0 passed; 1 failed; {whole}"),
            )
    };
    assert_eq!(
        only(&second("with_a_feature"), &before),
        Told::NoResultBefore
    );
    assert_eq!(only(&second("b"), &before), Told::SeveralOfThatName);
}
