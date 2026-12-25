#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use proof::{Seen, tests_run};
use support::Fixture;

const PRINTED_BY_THE_CHECK: &str =
    include_str!("../../../xtask/src/test_run/ran_and_passed_before.txt");

fn tests(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("#[test]\nfn {name}() {{ assert!({name:?}.len() > 1); }}\n"))
        .collect()
}

fn seen(candidate: &[(&str, &str)], outputs: &[&str]) -> anyhow::Result<Vec<(String, Seen)>> {
    let fixture = Fixture::new(&[("README.md", "base")], candidate);
    let outputs: Vec<String> = outputs.iter().copied().map(String::from).collect();
    let before = fixture.state();
    let found = tests_run(&fixture.root(), "base", "HEAD", &outputs);
    assert_eq!(fixture.state(), before, "reading what ran changed the tree");
    Ok(found?
        .into_iter()
        .map(|test| (format!("{}: {}", test.file, test.name), test.seen))
        .collect())
}

fn named(expected: &[(&str, Seen)]) -> Vec<(String, Seen)> {
    expected
        .iter()
        .map(|(test, seen)| ((*test).to_owned(), seen.clone()))
        .collect()
}

#[test]
fn what_the_check_prints_of_a_pass_an_ignored_a_flaky_and_an_earlier_test_is_read() {
    let found = seen(
        &[
            ("earlier/tests/earlier.rs", &tests(&["long_ago"])),
            ("flaky/tests/flaky.rs", &tests(&["passes_alone"])),
            (
                "plain/tests/plain.rs",
                &tests(&["quick", "panics", "slow", "left_out"]),
            ),
        ],
        &[PRINTED_BY_THE_CHECK],
    )
    .unwrap();
    assert_eq!(
        found,
        named(&[
            (
                "earlier/tests/earlier.rs: long_ago",
                Seen::ProgramPassedBefore {
                    program: String::from("earlier/tests/earlier.rs"),
                    at: String::from("2001-09-09 01:46"),
                }
            ),
            ("flaky/tests/flaky.rs: passes_alone", Seen::PassedOnlyAlone),
            ("plain/tests/plain.rs: quick", Seen::Passed),
            ("plain/tests/plain.rs: panics", Seen::Passed),
            ("plain/tests/plain.rs: slow", Seen::Ignored),
            ("plain/tests/plain.rs: left_out", Seen::NotInTheOutput),
        ])
    );
}

const TWO_CRATES: &str = "     Built from a/src/lib.rs: unittests src/lib.rs (/t/a-1)
     Built from a/tests/it.rs: tests/it.rs (/t/it-1)
     Built from b/src/lib.rs: unittests src/lib.rs (/t/b-1)
     Built from b/tests/it.rs: tests/it.rs (/t/it-2)
     Running unittests src/lib.rs (/t/b-1)
test ghost::works ... ok
     Running tests/it.rs (/t/it-2)
test ghost::works ... ok
test top ... ok
     Running unittests src/lib.rs (/t/a-1)
test seen::tests::works ... ok
test seen::tests::loud ... said
ok
     Running tests/it.rs (/t/it-1)
test support::helps ... FAILED
   Doc-tests a
test top ... ok
";

#[test]
fn an_undeclared_test_is_not_in_the_output_though_another_crate_passes_one_of_its_name() {
    let in_tests = |names: &[&str]| format!("mod tests {{\n{}}}\n", tests(names));
    let found = seen(
        &[
            ("a/src/ghost.rs", &tests(&["works"])),
            ("a/src/lib.rs", "mod seen;\n"),
            ("a/src/seen.rs", &in_tests(&["works", "loud"])),
            ("a/tests/ghost.rs", &tests(&["works"])),
            (
                "a/tests/it.rs",
                &format!("mod support;\n{}", tests(&["top"])),
            ),
            ("a/tests/support/mod.rs", &tests(&["helps"])),
            ("b/src/ghost.rs", &tests(&["works"])),
            ("b/src/lib.rs", "mod ghost;\n"),
            ("b/tests/it.rs", ""),
        ],
        &["no test runs here\n", TWO_CRATES],
    )
    .unwrap();
    assert_eq!(
        found,
        named(&[
            ("a/src/ghost.rs: works", Seen::InNoProgramOfTheOutput),
            ("a/src/seen.rs: tests::works", Seen::Passed),
            ("a/src/seen.rs: tests::loud", Seen::WithoutAResult),
            ("a/tests/ghost.rs: works", Seen::InNoProgramOfTheOutput),
            ("a/tests/it.rs: top", Seen::NotInTheOutput),
            ("a/tests/support/mod.rs: helps", Seen::Failed),
            ("b/src/ghost.rs: works", Seen::Passed),
        ])
    );
    for one in [&found[0], &found[4]] {
        assert!(one.1.to_string().starts_with("not in the output"));
    }
}

#[test]
fn an_output_that_does_not_say_what_its_programs_are_built_from_tells_nothing() {
    let candidate = [("tests/it.rs", tests(&["one"]))];
    let candidate = candidate.each_ref().map(|(file, text)| (*file, &**text));
    let ran = "     Running tests/it.rs (/t/it-1)\ntest one ... ok\n";
    let why = seen(&candidate, &[ran]).unwrap_err().to_string();
    assert!(why.contains("does not say which file"), "{why}");
    let elsewhere = format!("     Built from other/it.rs: tests/it.rs (/t/it-1)\n{ran}");
    let why = seen(&candidate, &[&elsewhere]).unwrap_err().to_string();
    assert!(why.contains("other/it.rs, which is no file"), "{why}");
}
