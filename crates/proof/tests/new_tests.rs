#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::ffi::OsString;

use proof::{Added, NewTests, Reading, TestsAdded, Why, new_tests, tests_added, verdict};
use support::Fixture;

const OLD: &str = "fn answer() -> u8 { 1 }\n";
const FIXED: &str = "fn answer() -> u8 { 2 }\n";
const TIED: &str = "#[test]\nfn tied() { assert_eq!(answer(), 2); }\n";
const UNRELATED: &str = "#[test]\nfn unrelated() {}\n";
const COUNTS_ITS_RUNS: &str = "echo run >> \"$RUNS\"\n";
const STANDS_IN_FOR_CARGO_TEST: &str = r#"
result() {
    grep -rqs "fn $1()" src tests || return 0
    [ "$1" = tied ] && ! grep -qs '{ 2 }' src/lib.rs && { echo "test $2$1 ... FAILED"; return 0; }
    echo "test $2$1 ... ok"
}
"#;

fn in_a_module(tests: &str) -> String {
    format!("\n#[cfg(test)]\nmod tests {{\n{tests}}}\n")
}

fn asked(fixture: &Fixture, script: &str) -> anyhow::Result<Vec<Added>> {
    let runs = fixture.dir.path().join("runs");
    let script = format!(
        "RUNS='{}'\n{COUNTS_ITS_RUNS}{STANDS_IN_FOR_CARGO_TEST}{script}",
        runs.display()
    );
    let before = fixture.state();
    let found = new_tests(
        &fixture.root(),
        &NewTests {
            base: "base",
            command: &["sh", "-c", &script].map(OsString::from),
            show: |_| Ok(()),
        },
    );
    assert_eq!(fixture.state(), before, "the tree was not put back");
    found
}

fn runs(fixture: &Fixture) -> usize {
    std::fs::read_to_string(fixture.dir.path().join("runs"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn readings(found: &[Added]) -> Vec<(&str, Reading)> {
    found
        .iter()
        .map(|test| (test.name.as_str(), test.reading))
        .collect()
}

#[test]
fn a_test_tied_to_the_fix_and_an_unrelated_one_read_one_of_each() {
    let candidate = format!("{FIXED}{}", in_a_module(&format!("{TIED}{UNRELATED}")));
    let fixture = Fixture::new(&[("src/lib.rs", OLD)], &[("src/lib.rs", &candidate)]);
    let found = asked(
        &fixture,
        "result tied tests::; result unrelated tests::; exit 101",
    )
    .unwrap();
    assert_eq!(
        readings(&found),
        [
            ("tests::tied", Reading::FailsWithout),
            ("tests::unrelated", Reading::PassesEitherWay),
        ]
    );
    assert_eq!(verdict(&found), 0);
    assert_eq!(runs(&fixture), 2);
}

#[test]
fn tests_in_files_of_their_own_are_kept_while_everything_else_goes_back() {
    let declares = "\n#[cfg(test)]\nmod tests;\n";
    let fixture = Fixture::new(
        &[("src/lib.rs", OLD), ("gone.txt", "base")],
        &[
            ("src/lib.rs", &format!("{FIXED}{declares}")),
            ("src/tests.rs", TIED),
            ("tests/whole.rs", UNRELATED),
            ("added.txt", "candidate"),
        ],
    );
    let found = asked(
        &fixture,
        "result tied tests::; result unrelated\nif grep -q '{ 1 }' src/lib.rs; then grep -q 'mod tests;' src/lib.rs && test -e gone.txt && test ! -e added.txt || kill -9 $$; fi",
    )
    .unwrap();
    assert_eq!(
        readings(&found),
        [
            ("tied", Reading::FailsWithout),
            ("unrelated", Reading::PassesEitherWay),
        ]
    );
}

#[test]
fn a_candidate_whose_only_new_test_passes_either_way_has_none() {
    let candidate = format!("{FIXED}{}", in_a_module(UNRELATED));
    let fixture = Fixture::new(&[("src/lib.rs", OLD)], &[("src/lib.rs", &candidate)]);
    let found = asked(&fixture, "result unrelated tests::").unwrap();
    assert_eq!(
        readings(&found),
        [("tests::unrelated", Reading::PassesEitherWay)]
    );
    assert_eq!(verdict(&found), 1);
    assert_eq!(runs(&fixture), 2);
}

#[test]
fn a_test_without_a_result_line_in_the_second_run_does_not_build_and_never_passes() {
    let fixture = Fixture::new(
        &[("src/lib.rs", OLD)],
        &[("src/lib.rs", FIXED), ("tests/whole.rs", UNRELATED)],
    );
    let found = asked(
        &fixture,
        "grep -q '{ 1 }' src/lib.rs && { echo 'error: no such function'; exit 0; }; result unrelated",
    )
    .unwrap();
    assert_eq!(
        readings(&found),
        [("unrelated", Reading::DoesNotBuildWithout)]
    );
    assert_eq!(verdict(&found), 1);
}

#[test]
fn tests_the_base_has_or_that_only_moved_are_not_added_and_nothing_is_run() {
    let kept = in_a_module(UNRELATED);
    let fixture = Fixture::new(
        &[
            ("src/lib.rs", &format!("{OLD}{kept}")),
            ("tests/before.rs", TIED),
        ],
        &[
            ("src/lib.rs", &format!("{FIXED}{kept}")),
            ("tests/after.rs", TIED),
        ],
    );
    let found = asked(&fixture, "result tied").unwrap();
    assert_eq!(readings(&found), []);
    assert_eq!(verdict(&found), 1);
    assert_eq!(runs(&fixture), 0);
}

#[test]
fn the_tests_a_tree_adds_are_counted_from_git_alone() {
    let candidate = format!("{FIXED}{}", in_a_module(&format!("{TIED}{UNRELATED}")));
    let fixture = Fixture::new(&[("src/lib.rs", OLD)], &[("src/lib.rs", &candidate)]);
    let tree = fixture.git(&["rev-parse", "HEAD^{tree}"]);
    for (base, tests) in [("base", 2), ("HEAD", 0)] {
        assert_eq!(
            tests_added(&fixture.root(), base, &tree).unwrap(),
            TestsAdded {
                base: fixture.git(&["rev-parse", base]),
                tests,
            }
        );
    }
}

#[test]
fn a_candidate_that_changed_only_tests_passes_either_way_after_one_run() {
    let candidate = format!("{OLD}{}", in_a_module(UNRELATED));
    let fixture = Fixture::new(&[("src/lib.rs", OLD)], &[("src/lib.rs", &candidate)]);
    let found = asked(&fixture, "result unrelated tests::").unwrap();
    assert_eq!(
        readings(&found),
        [("tests::unrelated", Reading::PassesEitherWay)]
    );
    assert_eq!(runs(&fixture), 1);
}

#[test]
fn a_test_with_no_clear_pass_on_the_candidate_or_a_shared_name_cannot_be_told() {
    let candidate = format!("{FIXED}{}", in_a_module(UNRELATED));
    let fixture = Fixture::new(&[("src/lib.rs", OLD)], &[("src/lib.rs", &candidate)]);
    let base_only = "grep -q '{ 1 }' src/lib.rs &&";
    let ok = "echo 'test tests::unrelated ... ok'";
    for (script, why) in [
        (String::from("exit 1"), Why::NoResultWithTheChange),
        (
            String::from("echo 'test other::tests::unrelated ... ok'"),
            Why::NoResultWithTheChange,
        ),
        (
            String::from("echo 'test tests::unrelated ... FAILED'"),
            Why::DoesNotPassWithTheChange,
        ),
        (
            String::from("echo 'test tests::unrelated ... ignored'"),
            Why::DoesNotPassWithTheChange,
        ),
        (
            format!("{ok}; {base_only} exit 0; {ok}"),
            Why::SeveralOfThatName,
        ),
        (
            format!("{base_only} {{ echo 'test tests::unrelated ... said'; exit 0; }}; {ok}"),
            Why::UnclearWithoutTheChange,
        ),
    ] {
        let found = asked(&fixture, &script).unwrap();
        assert_eq!(
            readings(&found),
            [("tests::unrelated", Reading::CouldNotTell(why))],
            "{script}"
        );
        assert_eq!(verdict(&found), 75);
    }
}

#[test]
fn a_test_is_looked_for_under_its_files_module_path() {
    let base = [("src/lib.rs", OLD)];
    for (file, printed) in [
        ("crates/a/src/b/c.rs", "b::c::unrelated"),
        ("crates/a/src/b/mod.rs", "b::unrelated"),
        ("crates/a/src/b/tests.rs", "b::tests::unrelated"),
        ("src/main.rs", "unrelated"),
        ("src/bin/tool.rs", "unrelated"),
        ("src/bin/tool/main.rs", "unrelated"),
        ("src/bin/tool/part.rs", "part::unrelated"),
        ("tests/whole/main.rs", "unrelated"),
        ("tests/whole/part.rs", "part::unrelated"),
        ("tests/support/mod.rs", "support::unrelated"),
    ] {
        let fixture = Fixture::new(&base, &[("src/lib.rs", OLD), (file, UNRELATED)]);
        let script =
            format!("echo 'test {printed} ... ok'; echo 'test another::unrelated ... FAILED'");
        let found = asked(&fixture, &script).unwrap();
        assert_eq!(
            readings(&found),
            [("unrelated", Reading::PassesEitherWay)],
            "{file}"
        );
    }
}

#[test]
fn a_command_that_dies_in_the_second_run_gives_no_reading_and_the_tree_is_put_back() {
    let candidate = format!("{FIXED}{}", in_a_module(TIED));
    let fixture = Fixture::new(&[("src/lib.rs", OLD)], &[("src/lib.rs", &candidate)]);
    let died = asked(
        &fixture,
        "grep -q '{ 1 }' src/lib.rs && kill -9 $$; result tied tests::",
    );
    assert!(died.is_err());
    assert_eq!(runs(&fixture), 2);
}
