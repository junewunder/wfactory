#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::ffi::OsString;

use proof::{BaseTests, Report, base_tests};
use support::Fixture;

const PACKAGE: (&str, &str) = ("Cargo.toml", "[package]\nname = \"toy\"\n");
const COMPARES: &str = r#"
returned=$(sed -n 's/.*fn answer() -> u32 { \([0-9]*\) }.*/\1/p' src/lib.rs)
expected=$(cat src/lib.rs tests/*.rs 2>/dev/null | tr -d '\n ' | sed -n 's/.*assert_eq!(answer(),\([0-9]*\),*).*/\1/p')
if [ "$returned" = "$expected" ]; then echo "test $NAME ... ok"; else echo "test $NAME ... FAILED"; exit 101; fi
"#;

const REFORMATTED: &str = "    #[test]\n    fn answers() {\n        assert_eq!(\n            answer(),\n            1,\n        );\n    }\n";
const NOT_LOOM: &str = "#[cfg(all(test, not(loom)))]";
const ONE_MODULE: &str = r#"
if [ $(grep -c '^mod tests' src/lib.rs) != 1 ]; then
    printf 'error[E0428]: defined twice\n --> src/lib.rs:%s:1\n' $(grep -n '^mod tests' src/lib.rs | tail -n 1 | cut -d: -f1)
    exit 101
fi
"#;

impl Fixture {
    fn asks(&self, script: &str) -> Report {
        let before = self.state();
        let report = base_tests(
            &self.root(),
            &BaseTests {
                base: "base",
                command: &["sh", "-c", script].map(OsString::from),
            },
        )
        .unwrap();
        assert_eq!(self.state(), before, "the tree is not as it was");
        report
    }

    fn compares(&self, name: &str) -> Report {
        self.asks(&format!("NAME={name}\n{COMPARES}"))
    }
}

fn source(returns: u32, test: &str) -> String {
    format!(
        "pub fn answer() -> u32 {{ {returns} }}\n\n#[cfg(test)]\nmod tests {{\n    use super::*;\n\n{test}}}\n"
    )
}

fn expects(value: u32) -> String {
    format!("    #[test]\n    fn answers() {{\n        assert_eq!(answer(), {value});\n    }}\n")
}

fn assert_says(report: &Report, exit_code: u8, wanted: &[&str]) {
    let text = report.to_text();
    for wanted in wanted {
        assert!(text.contains(wanted), "{wanted:?} is not in:\n{text}");
    }
    assert_eq!(report.exit_code(), exit_code, "{text}");
}

#[test]
fn an_expected_value_edited_to_match_new_output_fails_on_the_candidate() {
    let fixture = Fixture::new(
        &[PACKAGE, ("src/lib.rs", &source(1, &expects(1)))],
        &[PACKAGE, ("src/lib.rs", &source(2, &expects(2)))],
    );
    let report = fixture.compares("tests::answers");
    assert_says(
        &report,
        1,
        &[
            "- fails on the candidate: tests::answers (src/lib.rs)",
            "no verdict on the work",
        ],
    );
}

#[test]
fn a_reformatted_test_still_passes_in_a_module_and_in_a_test_file() {
    let fixture = Fixture::new(
        &[PACKAGE, ("src/lib.rs", &source(1, &expects(1)))],
        &[PACKAGE, ("src/lib.rs", &source(1, REFORMATTED))],
    );
    let report = fixture.compares("tests::answers");
    assert_says(&report, 0, &["- still passes: tests::answers (src/lib.rs)"]);

    let code = ("src/lib.rs", "pub fn answer() -> u32 { 1 }\n");
    let fixture = Fixture::new(
        &[PACKAGE, code, ("tests/toy.rs", &expects(1))],
        &[PACKAGE, code, ("tests/toy.rs", REFORMATTED)],
    );
    let report = fixture.compares("answers");
    assert_says(&report, 0, &["- still passes: answers (tests/toy.rs)"]);
}

#[test]
fn a_candidate_that_changed_no_test_exits_0_without_running_the_command() {
    let added = format!("{}    #[test]\n    fn more() {{}}\n", expects(1));
    for (test, named) in [(expects(1), false), (added, true)] {
        let fixture = Fixture::new(
            &[PACKAGE, ("src/lib.rs", &source(1, &expects(1)))],
            &[PACKAGE, ("src/lib.rs", &source(2, &test))],
        );
        let ran = fixture.dir.path().join("ran");
        let report = fixture.asks(&format!("touch '{}'; exit 1", ran.display()));
        assert_says(&report, 0, &["was not run"]);
        assert!(!ran.exists());
        assert_eq!(
            report.to_text().contains("is not judged:\n- src/lib.rs"),
            named
        );
    }
}

#[test]
fn removed_tests_are_put_back_and_added_test_files_are_away() {
    let fixture = Fixture::new(
        &[
            PACKAGE,
            ("src/lib.rs", &source(2, &expects(1))),
            ("src/part.rs", "#[cfg(test)]\nmod tests;\n"),
            ("src/part/tests.rs", "#[test]\nfn deep() {}\n"),
            ("tests/gone.rs", "mod support;\n#[test]\nfn gone() {}\n"),
            ("tests/support/mod.rs", "old"),
        ],
        &[
            PACKAGE,
            ("src/lib.rs", "pub fn answer() -> u32 { 2 }\n"),
            ("src/part.rs", ""),
            ("src/part/tests/mod.rs", "#[test]\nfn new() {}\n"),
            ("tests/added.rs", "mod support;\n"),
            ("tests/support/mod.rs", "new"),
        ],
    );
    let report = fixture.asks(
        "grep -q 'mod tests;' src/part.rs && grep -q old tests/support/mod.rs && test ! -e tests/added.rs && test ! -e src/part/tests && echo 'test part::tests::deep ... ok' && echo 'test gone ... ok' && grep -q 'fn answers' src/lib.rs && echo 'test tests::answers ... FAILED'",
    );
    assert_says(
        &report,
        1,
        &[
            "- still passes: part::tests::deep (src/part/tests.rs)",
            "- still passes: gone (tests/gone.rs)",
            "- fails on the candidate: tests::answers (src/lib.rs)",
            "is not judged:\n- src/part.rs\n- tests/support/mod.rs\n",
        ],
    );
}

#[test]
fn a_test_whose_old_text_or_support_the_compiler_refuses_does_not_build() {
    let base = "mod support;\n#[test]\nfn one() {\n    old();\n}\n#[test]\nfn two() {\n    1;\n}\n";
    let new = "mod support;\n#[test]\nfn one() {\n    new();\n}\n#[test]\nfn two() {\n    2;\n}\n";
    let fixture = Fixture::new(
        &[
            PACKAGE,
            ("tests/toy.rs", base),
            ("tests/support/mod.rs", "old();"),
        ],
        &[
            PACKAGE,
            ("tests/toy.rs", new),
            ("tests/support/mod.rs", "new();"),
        ],
    );
    let refuses = |place: &str| {
        fixture.asks(&format!(
            "printf 'error[E0425]: cannot find it\\n  --> {place}:5\\n\\nerror: could not compile `toy` (test \"toy\") due to 1 previous error\\n' >&2; exit 101"
        ))
    };
    assert_says(
        &refuses("tests/toy.rs:4"),
        1,
        &[
            "- does not build on the candidate: one",
            "- could not tell: two (tests/toy.rs): the command printed no result for it, and the compiler stopped at tests/toy.rs:4",
        ],
    );
    for shared in ["tests/toy.rs:1", "tests/support/mod.rs:1"] {
        assert_says(
            &refuses(shared),
            1,
            &[
                "- does not build on the candidate: one",
                "- does not build on the candidate: two",
            ],
        );
    }
}

#[test]
fn an_error_in_the_candidates_own_source_is_no_answer_about_its_old_tests() {
    let fixture = Fixture::new(
        &[PACKAGE, ("src/lib.rs", &source(1, &expects(1)))],
        &[PACKAGE, ("src/lib.rs", &source(2, &expects(2)))],
    );
    let report = fixture.asks("printf 'error: no\\n --> src/lib.rs:1:1\\n'; exit 101");
    assert_says(&report, 75, &["- could not tell: tests::answers"]);
}

#[test]
fn without_a_clear_result_it_could_not_tell_even_when_the_command_passes() {
    let fixture = Fixture::new(
        &[PACKAGE, ("src/lib.rs", &source(1, &expects(1)))],
        &[PACKAGE, ("src/lib.rs", &source(1, &expects(2)))],
    );
    for (script, why) in [
        ("exit 0", "printed no result"),
        (
            "echo 'test other::tests::answers ... ok'",
            "printed no result",
        ),
        ("echo 'test tests::answers ... ignored'", "it is ignored"),
        (
            "echo 'test tests::answers ... ok'; echo 'test tests::answers ... FAILED'",
            "both passed and failed",
        ),
    ] {
        assert_says(
            &fixture.asks(script),
            75,
            &["- could not tell: tests::answers", why],
        );
    }
}

#[test]
fn a_name_two_packages_share_is_judged_only_when_their_results_agree() {
    let (old, new) = (source(1, &expects(1)), source(1, &expects(2)));
    let packages = [("a/Cargo.toml", PACKAGE.1), ("b/Cargo.toml", PACKAGE.1)];
    let fixture = Fixture::new(
        &[
            packages[0],
            packages[1],
            ("a/src/lib.rs", &old),
            ("b/src/lib.rs", &old),
        ],
        &[
            packages[0],
            packages[1],
            ("a/src/lib.rs", &new),
            ("b/src/lib.rs", &old),
        ],
    );
    let prints = |outcomes: &[&str]| {
        let lines = outcomes
            .iter()
            .map(|outcome| format!("echo 'test tests::answers ... {outcome}'\n"));
        fixture.asks(&lines.collect::<String>())
    };
    assert_says(
        &prints(&["ok", "ok"]),
        0,
        &["- still passes: tests::answers (a/src/lib.rs)"],
    );
    assert_says(
        &prints(&["FAILED", "FAILED"]),
        1,
        &["- fails on the candidate"],
    );
    for unclear in [&["ok"][..], &["ok", "FAILED"]] {
        assert_says(&prints(unclear), 75, &["tests in 2 files have this name"]);
    }
}

#[test]
fn a_changed_test_that_cannot_be_put_back_is_named_with_the_reason() {
    let early = |value: u32| format!("{}fn code() {{}}\n", source(1, &expects(value)));
    let gone = source(1, &expects(1));
    let fixture = Fixture::new(
        &[PACKAGE, ("src/lib.rs", &early(1)), ("src/gone.rs", &gone)],
        &[PACKAGE, ("src/lib.rs", &early(2))],
    );
    assert_says(
        &fixture.asks("exit 0"),
        75,
        &[
            "could not tell: tests::answers (src/lib.rs): only test modules that end a source file",
            "could not tell: gone::tests::answers (src/gone.rs): the candidate has no such source file",
            "was not run",
        ],
    );
}

#[test]
fn a_changed_test_inside_a_macro_is_named_as_not_judged_and_an_unchanged_one_is_not() {
    let holds = |value: u32| {
        format!(
            "proptest! {{\n    #[test]\n    fn answers(x in 0..10u32) {{ prop_assert_eq!(answer(x), {value}); }}\n}}\n"
        )
    };
    let trailing = |value: u32| format!("#[cfg(test)]\nmod tests {{\n{}}}\n", holds(value));
    let early = |value: u32| format!("{}fn code() {{}}\n", trailing(value));
    let calls = |value: u32| {
        format!(
            "macro_rules! cases {{ ($name:ident, $value:expr) => {{ #[test] fn $name() {{ assert_eq!(answer(), $value); }} }}; }}\ncases!(answers, {value});\n"
        )
    };
    for (path, old, new, named) in [
        ("tests/toy.rs", holds(1), Some(holds(2)), "proptest!"),
        ("tests/toy.rs", holds(1), None, "proptest!"),
        ("tests/toy.rs", calls(1), Some(calls(2)), "cases!"),
        ("src/part.rs", trailing(1), None, "part::tests::proptest!"),
        (
            "src/part.rs",
            trailing(1),
            Some(String::new()),
            "part::tests::proptest!",
        ),
        (
            "src/part.rs",
            early(1),
            Some(early(2)),
            "part::tests::proptest!",
        ),
    ] {
        let mut candidate = vec![PACKAGE];
        candidate.extend(new.as_deref().map(|new| (path, new)));
        let fixture = Fixture::new(&[PACKAGE, (path, &old)], &candidate);
        let report = fixture.asks("exit 0");
        assert_says(
            &report,
            75,
            &[
                &format!(
                    "- could not tell: {named} ({path}): its tests are written inside a macro"
                ),
                "was not run",
            ],
        );
        assert!(!report.to_text().contains("is not judged"));
    }

    let added = |value: u32| format!("{}// {value}\n", holds(1));
    let fixture = Fixture::new(
        &[PACKAGE, ("tests/toy.rs", &added(1))],
        &[PACKAGE, ("tests/toy.rs", &added(2))],
    );
    assert_says(
        &fixture.asks("exit 1"),
        0,
        &["was not run", "is not judged:\n- tests/toy.rs"],
    );
}

#[test]
fn a_changed_test_inside_a_macro_keeps_a_passing_one_from_exiting_0() {
    let both = |value: u32| {
        format!(
            "{}proptest! {{ #[test] fn other(x in 0..{value}u32) {{}} }}\n",
            expects(value)
        )
    };
    let fixture = Fixture::new(
        &[PACKAGE, ("tests/toy.rs", &both(1))],
        &[PACKAGE, ("tests/toy.rs", &both(2))],
    );
    assert_says(
        &fixture.asks("echo 'test answers ... ok'"),
        75,
        &[
            "- still passes: answers (tests/toy.rs)",
            "- could not tell: proptest! (tests/toy.rs)",
        ],
    );
}

#[test]
fn code_added_after_a_test_module_leaves_one_module_of_that_name() {
    let more = "pub fn more() {}\n";
    let other = "#[cfg(test)]\nmod other {}\n";
    for (base_ends, candidate_ends) in [
        (String::new(), more.to_owned()),
        (other.to_owned(), format!("{more}{other}")),
    ] {
        let base = format!("{}{base_ends}", source(1, &expects(1)));
        let candidate = format!("{}{candidate_ends}", source(1, REFORMATTED));
        let fixture = Fixture::new(
            &[PACKAGE, ("src/lib.rs", &base)],
            &[PACKAGE, ("src/lib.rs", &candidate)],
        );
        let report = fixture.asks(&format!(
            "NAME=tests::answers\ngrep -q 'fn more' src/lib.rs || exit 1\n{ONE_MODULE}\n{COMPARES}"
        ));
        assert_says(&report, 0, &["- still passes: tests::answers (src/lib.rs)"]);
    }
}

#[test]
fn a_trailing_test_module_with_a_negated_condition_beside_test_is_judged() {
    let limited = |returns, test: &str| source(returns, test).replace("#[cfg(test)]", NOT_LOOM);
    for (base, candidate, exit_code, says) in [
        (
            limited(1, &expects(1)),
            limited(2, &expects(2)),
            1,
            "fails on the candidate",
        ),
        (
            limited(1, &expects(1)),
            limited(1, REFORMATTED),
            0,
            "still passes",
        ),
        (
            source(1, &expects(1)),
            limited(1, REFORMATTED),
            0,
            "still passes",
        ),
        (
            limited(1, &expects(1)),
            source(1, REFORMATTED),
            0,
            "still passes",
        ),
    ] {
        let fixture = Fixture::new(
            &[PACKAGE, ("src/lib.rs", &base)],
            &[PACKAGE, ("src/lib.rs", &candidate)],
        );
        assert_says(
            &fixture.asks(&format!("NAME=tests::answers\n{ONE_MODULE}\n{COMPARES}")),
            exit_code,
            &[&format!("- {says}: tests::answers (src/lib.rs)")],
        );
    }
}

#[test]
fn a_trailing_module_that_is_also_built_outside_tests_stays_as_the_candidate_has_it() {
    for condition in [
        "feature = \"test-util\"",
        "feature = \"test\"",
        "any(test, feature = \"test-util\")",
    ] {
        let source = |returns: u32| {
            format!(
                "#[cfg({condition})]\npub mod testing {{\n    pub fn answer() -> u32 {{ {returns} }}\n}}\n"
            )
        };
        let fixture = Fixture::new(
            &[
                PACKAGE,
                ("src/lib.rs", &source(1)),
                ("tests/toy.rs", &expects(1)),
            ],
            &[
                PACKAGE,
                ("src/lib.rs", &source(2)),
                ("tests/toy.rs", &expects(2)),
            ],
        );
        assert_says(
            &fixture.compares("answers"),
            1,
            &["- fails on the candidate: answers (tests/toy.rs)"],
        );
    }
}

#[test]
fn an_old_module_whose_name_the_candidate_gave_to_other_code_is_not_put_back() {
    let fixture = Fixture::new(
        &[PACKAGE, ("src/lib.rs", &source(1, &expects(1)))],
        &[PACKAGE, ("src/lib.rs", "pub mod tests {}\n")],
    );
    assert_says(
        &fixture.asks("exit 0"),
        75,
        &[
            "- could not tell: tests::answers (src/lib.rs): the candidate has a module tests that is not only built in tests",
            "was not run",
        ],
    );
}

#[test]
fn an_old_inline_module_is_judged_when_the_candidate_moved_it_to_its_own_file() {
    let declares = "#[cfg(test)]\nmod tests;\n";
    let inline = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn answers() { 1; }\n    mod deep {\n        #[test]\n        fn one() { 1; }\n    }\n}\n";
    let moved = "mod deep;\n#[test]\nfn answers() { 2; }\n";
    let deep = "#[test]\nfn one() { 2; }\n";
    for (from, to, to_deep, inside) in [
        ("src/lib.rs", "src/tests.rs", "src/tests/deep.rs", ""),
        ("src/lib.rs", "src/tests/mod.rs", "src/tests/deep.rs", ""),
        (
            "src/part.rs",
            "src/part/tests.rs",
            "src/part/tests/deep.rs",
            "part::",
        ),
    ] {
        let fixture = Fixture::new(
            &[PACKAGE, (from, inline)],
            &[PACKAGE, (from, declares), (to, moved), (to_deep, deep)],
        );
        for (outcome, exit_code, says) in [
            ("ok", 0, "still passes"),
            ("FAILED", 1, "fails on the candidate"),
        ] {
            let report = fixture.asks(&format!(
                "echo 'test {inside}tests::answers ... {outcome}'; echo 'test {inside}tests::deep::one ... {outcome}'"
            ));
            assert_says(
                &report,
                exit_code,
                &[
                    &format!("- {says}: {inside}tests::answers ({from})"),
                    &format!("- {says}: {inside}tests::deep::one ({from})"),
                ],
            );
        }
    }
}

#[test]
fn a_moved_test_file_another_crate_root_still_declares_counts_as_sharing_the_name() {
    let declares = "#[cfg(test)]\nmod tests;\n";
    let fixture = Fixture::new(
        &[
            PACKAGE,
            ("src/lib.rs", &source(1, &expects(1))),
            ("src/main.rs", "fn main() {}\n"),
        ],
        &[
            PACKAGE,
            ("src/lib.rs", declares),
            ("src/main.rs", &format!("fn main() {{}}\n{declares}")),
            ("src/tests.rs", &expects(2)),
        ],
    );
    assert_says(
        &fixture.asks("echo 'test tests::answers ... ok'"),
        75,
        &["tests in 2 files have this name"],
    );
}
