#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::ffi::OsString;

use proof::{Added, EVERY_TEST, NewTests, Reading, TestFiles, Why, new_tests, verdict};
use support::Fixture;

const OLD: &str = "answer = 1\n";
const FIXED: &str = "answer = 2\n";
const STANDS_IN: &str = r#"
echo run >> "$RUNS"
top=$(pwd -P)
jest_case() { printf '%s{"ancestorTitles":["cart"],"title":"%s","status":"%s"}' "$comma" "$3" "$4"; comma=,; }
jest_file() {
    file=$1; shift
    [ -e "$file" ] || return 0
    printf '%s{"name":"%s/%s","status":"passed","assertionResults":[' "$between" "$top" "$file"
    between=,; comma=
    while [ $# -gt 0 ]; do
        how=passed
        [ "$2" = tied ] && ! grep -qs 'answer = 2' src/answer.toml && how=failed
        [ "$2" = skipped ] && how=pending
        grep -qs -- "$1" "$file" && jest_case "$file" "" "$1" "$how"
        shift 2
    done
    printf ']}'
}
jest() { echo '> toy@1.0.0 test'; printf '{"numTotalTests":1,"testResults":['; between=; "$@"; echo ']}'; }
pytest_file() {
    file=$1; shift
    [ -e "$file" ] || return 0
    module=$(echo "${file%.py}" | tr / .)
    while [ $# -gt 0 ]; do
        inside=
        [ "$2" = tied ] && ! grep -qs 'answer = 2' src/answer.toml && inside='<failure message="assert 1 == 2">no</failure>'
        [ "$2" = skipped ] && inside='<skipped type="pytest.skip" message="x"/>'
        grep -qs -- "${1%%\[*}" "$file" && printf '<testcase classname="%s.TestCart" name="%s" time="0.1">%s</testcase>' "$module" "$1" "$inside"
        shift 2
    done
}
pytest() { echo '2 passed'; printf '<?xml version="1.0" encoding="utf-8"?><testsuites name="pytest tests"><testsuite name="pytest">'; "$@"; echo '</testsuite></testsuites>'; }
"#;

fn asked(fixture: &Fixture, script: &str, named: Option<&TestFiles>) -> Vec<Added> {
    let runs = fixture.dir.path().join("runs");
    let script = format!("RUNS='{}'\n{STANDS_IN}{script}", runs.display());
    let before = fixture.state();
    let found = new_tests(
        &fixture.root(),
        &NewTests {
            base: "base",
            test_files: named,
            command: &["sh", "-c", &script].map(OsString::from),
            show: |_| Ok(()),
        },
    )
    .unwrap();
    assert_eq!(fixture.state(), before, "the tree was not put back");
    found
}

fn runs(fixture: &Fixture) -> usize {
    std::fs::read_to_string(fixture.dir.path().join("runs"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn readings(found: &[Added]) -> Vec<(&str, &str, Reading)> {
    found
        .iter()
        .map(|test| {
            let file = test.file.to_str().unwrap();
            (file, test.name.as_str(), test.reading)
        })
        .collect()
}

fn jest_test(titles: &[&str]) -> String {
    let tests: Vec<String> = titles
        .iter()
        .map(|title| format!("  it('{title}', () => {{ check('{title}'); }});\n"))
        .collect();
    format!("describe('cart', () => {{\n{}}});\n", tests.concat())
}

fn pytest_test(names: &[&str]) -> String {
    let tests: Vec<String> = names
        .iter()
        .map(|name| format!("    def {name}(self):\n        check('{name}')\n"))
        .collect();
    format!("class TestCart:\n{}", tests.concat())
}

#[test]
fn a_test_tied_to_the_fix_and_an_unrelated_one_read_as_in_rust_in_each_tool() {
    for (file, source, script, tied, unrelated) in [
        (
            "src/cart.test.ts",
            jest_test(&["adds", "idles"]),
            "jest jest_file src/cart.test.ts adds tied idles free",
            "cart > adds",
            "cart > idles",
        ),
        (
            "pkg/test_cart.py",
            pytest_test(&["test_adds", "test_idles"]),
            "pytest pytest_file pkg/test_cart.py test_adds tied test_idles free",
            "TestCart::test_adds",
            "TestCart::test_idles",
        ),
    ] {
        let fixture = Fixture::new(
            &[("src/answer.toml", OLD)],
            &[("src/answer.toml", FIXED), (file, &source)],
        );
        let found = asked(&fixture, script, None);
        assert_eq!(
            readings(&found),
            [
                (file, tied, Reading::FailsWithout),
                (file, unrelated, Reading::PassesEitherWay),
            ]
        );
        assert_eq!(verdict(&found), 0);
        assert_eq!(runs(&fixture), 2, "{file}");
    }
}

#[test]
fn an_edited_test_file_costs_a_run_of_the_base_and_only_its_new_names_are_new() {
    for (file, before, after, script, name) in [
        (
            "src/cart.test.ts",
            jest_test(&["old"]),
            jest_test(&["old", "adds"]),
            "jest jest_file src/cart.test.ts old free adds tied",
            "cart > adds",
        ),
        (
            "tests/test_cart.py",
            pytest_test(&["test_old"]),
            pytest_test(&["test_old", "test_adds"]),
            "pytest pytest_file tests/test_cart.py test_old free test_adds tied",
            "TestCart::test_adds",
        ),
    ] {
        let base = [("src/answer.toml", OLD), (file, before.as_str())];
        let fixture = Fixture::new(&base, &[("src/answer.toml", FIXED), (file, &after)]);
        let found = asked(&fixture, script, None);
        assert_eq!(readings(&found), [(file, name, Reading::FailsWithout)]);
        assert_eq!(runs(&fixture), 3, "{file}");

        let only_edited = before.replace("check", "check_more");
        let fixture = Fixture::new(&base, &[("src/answer.toml", FIXED), (file, &only_edited)]);
        let found = asked(&fixture, script, None);
        assert_eq!(readings(&found), []);
        assert_eq!(verdict(&found), 1);
        assert_eq!(runs(&fixture), 2, "{file}");
    }
}

#[test]
fn tests_of_one_name_in_two_files_are_told_apart() {
    let (jest, pytest) = (jest_test(&["adds"]), pytest_test(&["test_adds"]));
    for (one, other, source, script, name) in [
        (
            "a/cart.test.ts",
            "b/cart.test.ts",
            &jest,
            "both() { jest_file a/cart.test.ts adds tied; jest_file b/cart.test.ts adds free; }; jest both",
            "cart > adds",
        ),
        (
            "a/test_cart.py",
            "b/test_cart.py",
            &pytest,
            "both() { pytest_file a/test_cart.py test_adds tied; pytest_file b/test_cart.py test_adds free; }; pytest both",
            "TestCart::test_adds",
        ),
    ] {
        let candidate = [("src/answer.toml", FIXED), (one, source), (other, source)];
        let fixture = Fixture::new(&[("src/answer.toml", OLD)], &candidate);
        assert_eq!(
            readings(&asked(&fixture, script, None)),
            [
                (one, name, Reading::FailsWithout),
                (other, name, Reading::PassesEitherWay),
            ]
        );
        let base = [("src/answer.toml", OLD), (one, source.as_str())];
        let fixture = Fixture::new(&base, &candidate);
        assert_eq!(
            readings(&asked(&fixture, script, None)),
            [(other, name, Reading::PassesEitherWay)],
            "a test of that name in another file of the base is another test"
        );
    }
}

#[test]
fn a_test_a_loop_makes_is_found_by_the_name_it_ran_under() {
    let looped = |numbers: &str| {
        format!(
            "describe('cart', () => {{ for (const n of [{numbers}]) it(`adds ${{n}}`, () => {{}}); }});\n"
        )
    };
    let table = |numbers: &str| {
        format!(
            "class TestCart:\n    @pytest.mark.parametrize('n', [{numbers}])\n    def test_adds(self, n): go()\n"
        )
    };
    for (file, base, candidate, script, name) in [
        (
            "cart.test.ts",
            looped("1"),
            looped("1, 2"),
            "one() { printf '{\"name\":\"%s/cart.test.ts\",\"assertionResults\":[{\"ancestorTitles\":[\"cart\"],\"title\":\"adds 1\",\"status\":\"passed\"}' \"$top\"; grep -q '1, 2' cart.test.ts && { grep -q 2 src/answer.toml && how=passed || how=failed; printf ',{\"ancestorTitles\":[\"cart\"],\"title\":\"adds 2\",\"status\":\"%s\"}' $how; }; printf ']}'; }; jest one",
            "cart > adds 2",
        ),
        (
            "test_cart.py",
            table("1"),
            table("1, 2"),
            "one() { pytest_file test_cart.py 'test_adds[1]' free; grep -q '1, 2' test_cart.py && pytest_file test_cart.py 'test_adds[2]' tied; }; pytest one",
            "TestCart::test_adds[2]",
        ),
    ] {
        let fixture = Fixture::new(
            &[("src/answer.toml", OLD), (file, &base)],
            &[("src/answer.toml", FIXED), (file, &candidate)],
        );
        let found = asked(&fixture, script, None);
        assert_eq!(readings(&found), [(file, name, Reading::FailsWithout)]);
    }
}

#[test]
fn a_changed_file_in_a_language_with_no_reader_is_named_and_gives_no_verdict() {
    for file in [
        "cart_test.go",
        "cart.go",
        "spec/cart_spec.rb",
        "test/Cart.t.sol",
        "spec/cart_spec.cr",
        "Cart.Tests.ps1",
        "src/Cart.vue",
        "cart.language-of-tomorrow",
        "bin/cart",
    ] {
        let fixture = Fixture::new(
            &[("src/answer.toml", OLD)],
            &[("src/answer.toml", OLD), (file, "#!/bin/sh\n")],
        );
        let found = asked(&fixture, "exit 1", None);
        let no_reader = Reading::CouldNotTell(Why::NoReaderForItsLanguage);
        assert_eq!(readings(&found), [(file, EVERY_TEST, no_reader)]);
        assert_eq!(verdict(&found), 75);
        assert_eq!(runs(&fixture), 0);
    }
}

#[test]
fn a_file_with_no_reader_is_named_beside_a_test_that_passes_either_way() {
    let rust = "#[test]\nfn unrelated() {}\n";
    for (file, is_named) in [
        ("cart_test.go", true),
        ("cart.go", true),
        ("src/test/java/CartIT.java", true),
        ("t/cart.pl", true),
        ("README.MD", false),
        ("yarn.lock", false),
        ("docs/cart.PNG", false),
        ("LICENSE", false),
        ("web/.gitignore", false),
    ] {
        let fixture = Fixture::new(
            &[("src/answer.toml", OLD)],
            &[
                ("src/answer.toml", FIXED),
                ("tests/it.rs", rust),
                (file, "new"),
            ],
        );
        let found = asked(&fixture, "echo 'test unrelated ... ok'", None);
        let named = found.iter().any(|test| test.file.to_str() == Some(file));
        assert_eq!(named, is_named, "{file}");
        assert_eq!(verdict(&found), if is_named { 75 } else { 1 }, "{file}");

        let tied =
            "grep -q 2 src/answer.toml && how=ok || how=FAILED; echo \"test unrelated ... $how\"";
        let found = asked(&fixture, tied, None);
        let named = found.iter().any(|test| test.file.to_str() == Some(file));
        assert_eq!(named, file == "cart_test.go", "{file}");
        assert_eq!(verdict(&found), 0, "{file}");
    }
}

#[test]
fn a_test_with_no_clear_result_is_listed_as_one_that_could_not_be_told() {
    let source = jest_test(&["adds"]);
    let file = "cart.test.ts";
    let not_loaded = "printf '{\"testResults\":[{\"name\":\"%s/cart.test.ts\",\"status\":\"failed\",\"message\":\"no such export\",\"assertionResults\":[]}]}\\n' \"$top\"";
    let base_only = "grep -q 'answer = 1' src/answer.toml";
    let run = "jest jest_file cart.test.ts adds free";
    let told = Reading::CouldNotTell;
    for (script, name, reading) in [
        (
            String::from("exit 1"),
            EVERY_TEST,
            told(Why::NoResultWithTheChange),
        ),
        (
            not_loaded.to_owned(),
            EVERY_TEST,
            told(Why::DoesNotPassWithTheChange),
        ),
        (
            String::from("jest jest_file cart.test.ts adds skipped"),
            "cart > adds",
            told(Why::DoesNotPassWithTheChange),
        ),
        (
            format!("{base_only} && exit 1; {run}"),
            "cart > adds",
            told(Why::UnclearWithoutTheChange),
        ),
        (
            format!("{base_only} && {{ {not_loaded}; exit 1; }}; {run}"),
            "cart > adds",
            Reading::DoesNotBuildWithout,
        ),
    ] {
        let fixture = Fixture::new(
            &[("src/answer.toml", OLD)],
            &[("src/answer.toml", FIXED), (file, &source)],
        );
        let found = asked(&fixture, &script, None);
        assert_eq!(readings(&found), [(file, name, reading)], "{script}");
    }

    let edited = jest_test(&["old", "adds"]);
    let fixture = Fixture::new(
        &[("src/answer.toml", OLD), (file, &jest_test(&["old"]))],
        &[("src/answer.toml", FIXED), (file, &edited)],
    );
    let found = asked(
        &fixture,
        &format!("{base_only} && exit 1; jest jest_file cart.test.ts old free adds free"),
        None,
    );
    let unknown = told(Why::NamesAtTheBaseUnknown);
    assert_eq!(
        readings(&found),
        [
            (file, "cart > adds", unknown),
            (file, "cart > old", unknown)
        ]
    );
}

#[test]
fn a_python_file_that_cannot_be_collected_without_the_change_does_not_build() {
    let file = "tests/test_cart.py";
    let source = pytest_test(&["test_adds"]);
    let fixture = Fixture::new(
        &[("src/answer.toml", OLD)],
        &[("src/answer.toml", FIXED), (file, &source)],
    );
    let found = asked(
        &fixture,
        "broken() { printf '<testcase classname=\"\" name=\"tests.test_cart\" time=\"0\"><error message=\"collection failure\">ImportError</error></testcase>'; }\ngrep -q 'answer = 1' src/answer.toml && pytest broken || pytest pytest_file tests/test_cart.py test_adds free",
        None,
    );
    let without = Reading::DoesNotBuildWithout;
    assert_eq!(readings(&found), [(file, "TestCart::test_adds", without)]);
}

#[test]
fn a_test_moved_unchanged_to_another_file_is_not_new_and_one_only_named_like_it_is() {
    let moved = jest_test(&["adds"]);
    let rewritten = moved.replace("check", "check_more");
    for (after, is_new) in [(&moved, false), (&rewritten, true)] {
        let fixture = Fixture::new(
            &[("src/answer.toml", OLD), ("old.test.ts", &moved)],
            &[("src/answer.toml", FIXED), ("new.test.ts", after)],
        );
        let found = asked(&fixture, "jest jest_file new.test.ts adds tied", None);
        assert_eq!(!found.is_empty(), is_new);
    }
}

#[test]
fn what_tests_share_is_kept_and_a_factory_can_name_its_own_test_files() {
    let source = pytest_test(&["test_adds"]);
    let fixture = Fixture::new(
        &[("src/answer.toml", OLD)],
        &[
            ("src/answer.toml", FIXED),
            ("pkg/conftest.py", "shared"),
            ("pkg/__snapshots__/a.snap", "shared"),
            ("pkg/test_cart.py", &source),
        ],
    );
    let script = "[ -e pkg/conftest.py ] && [ -e pkg/__snapshots__/a.snap ] || exit 1; pytest pytest_file pkg/test_cart.py test_adds tied";
    let found = asked(&fixture, script, None);
    assert_eq!(found[0].reading, Reading::FailsWithout);

    let source = jest_test(&["adds"]);
    let fixture = Fixture::new(
        &[("src/answer.toml", OLD)],
        &[
            ("src/answer.toml", FIXED),
            ("e2e/cart.ts", &source),
            ("e2e/cart.json", "{}"),
        ],
    );
    let script = "[ -e e2e/cart.json ] || exit 1; jest jest_file e2e/cart.ts adds tied";
    assert_eq!(asked(&fixture, script, None), []);
    let named = TestFiles::new(["e2e/**"]).unwrap();
    let found = asked(&fixture, script, Some(&named));
    assert_eq!(
        readings(&found),
        [("e2e/cart.ts", "cart > adds", Reading::FailsWithout)]
    );
    assert!(TestFiles::new(["e2e/["]).is_err());
}

#[test]
fn a_test_file_whose_tests_the_source_does_not_show_is_run_all_the_same() {
    let named = TestFiles::new(["e2e/**"]).unwrap();
    for (file, source, patterns) in [
        (
            "src/__tests__/cart.js",
            "for (const c of cases) it(c.name, c.run); // adds idles\n",
            None,
        ),
        (
            "e2e/cart.ts",
            "runCases(cases); // adds idles\n",
            Some(&named),
        ),
    ] {
        let fixture = Fixture::new(
            &[("src/answer.toml", OLD)],
            &[("src/answer.toml", FIXED), (file, source)],
        );
        let script = format!("jest jest_file {file} adds tied idles free");
        assert_eq!(
            readings(&asked(&fixture, &script, patterns)),
            [
                (file, "cart > adds", Reading::FailsWithout),
                (file, "cart > idles", Reading::PassesEitherWay),
            ]
        );
        let found = asked(&fixture, "jest true", patterns);
        let no_result = Reading::CouldNotTell(Why::NoResultWithTheChange);
        assert_eq!(readings(&found), [(file, EVERY_TEST, no_result)]);
        assert_eq!(verdict(&found), 75);
    }
}

#[test]
fn data_an_unrelated_test_reads_from_a_tests_folder_of_jest_is_kept() {
    let file = "src/__tests__/cart.test.ts";
    let data = "src/__tests__/fixtures/cart.json";
    let fixture = Fixture::new(
        &[("src/answer.toml", OLD)],
        &[
            ("src/answer.toml", FIXED),
            (file, &jest_test(&["reads"])),
            (data, "{}"),
        ],
    );
    let script = format!(
        "[ -e {data} ] && how=passed || how=failed\nprintf '{{\"testResults\":[{{\"name\":\"%s/{file}\",\"assertionResults\":[{{\"ancestorTitles\":[\"cart\"],\"title\":\"reads\",\"status\":\"%s\"}}]}}]}}\\n' \"$top\" $how"
    );
    let found = asked(&fixture, &script, None);
    assert_eq!(
        readings(&found),
        [(file, "cart > reads", Reading::PassesEitherWay)]
    );
    assert_eq!(verdict(&found), 1);
}
