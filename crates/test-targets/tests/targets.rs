use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use test_targets::{go_test, jest, pytest, vitest};
use wf::{JobTarget, anyhow};

const PASSES_WITH_NOTHING_RUN: &str = "A name that matches no test skips them all and still passes, so check in the output that the test ran";
const GO_TESTS: &str = "package sums\n\nfunc TestAdds(t *testing.T) {\n}\n\nfunc TestTakesAway(t *testing.T) {\n}\n\nfunc helps() {}\n";
const GO_MAIN_AND_HELPERS: &str = "package sums\n\nfunc TestMain(m *testing.M) {\n}\n\nfunc Testdata() {\n}\n\nfunc ExampleSilent() {\n}\n\nfunc ExampleShort() {}\n\nfunc ExampleAdds() {\n\tfmt.Println(1 + 1)\n\t// Output: 2\n}\n\nfunc ExampleParses() {\n\tparse(`{\n  \"a\": 1\n}\nfunc inside() {\n}`)\n\t// Output: 1\n}\n";

fn checkout_of(files: &[&str]) -> anyhow::Result<TempDir> {
    let dir = tempfile::tempdir()?;
    let init = Command::new("git")
        .current_dir(dir.path())
        .args(["init", "--quiet"])
        .status()?;
    assert!(init.success());
    for file in files {
        let text = if file.ends_with("_test.go") {
            GO_TESTS
        } else {
            ""
        };
        write(dir.path(), file, text)?;
    }
    Ok(dir)
}

fn write(root: &Path, file: &str, text: &str) -> anyhow::Result<()> {
    let file = root.join(file);
    std::fs::create_dir_all(file.parent().unwrap_or(root))?;
    std::fs::write(file, text)?;
    Ok(())
}

fn gives(takes: &JobTarget, root: &Path, target: &str, args: &[&str]) {
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    assert_eq!((takes.args)(root, target), Ok(args), "{target}");
}

fn refusal(takes: &JobTarget, root: &Path, target: &str) -> String {
    let given = (takes.args)(root, target);
    assert!(
        given.is_err(),
        "{} takes {target:?} as {given:?}",
        takes.job
    );
    given.err().unwrap_or_default()
}

#[test]
fn each_target_is_for_the_job_the_factory_names() {
    for named in [
        pytest,
        vitest,
        jest,
        go_test,
        test_targets::cargo::job_target,
    ] {
        assert_eq!(named("one_file").job, "one_file");
    }
}

#[test]
fn pytest_takes_a_file_and_one_test_in_it() -> anyhow::Result<()> {
    let dir = checkout_of(&[
        "tests/test_sums.py",
        "packages/a/tests/test_a.py",
        "packages/a/b c/words_test.py",
        "app/tests.py",
        "@odd/test_odd.py",
    ])?;
    let takes = pytest("test");
    for (target, arg) in [
        ("tests/test_sums.py", "tests/test_sums.py"),
        (
            "tests/test_sums.py::test_adds",
            "tests/test_sums.py::test_adds",
        ),
        (
            "tests/test_sums.py::TestSums::test_adds[1 + 1; $(true)]",
            "tests/test_sums.py::TestSums::test_adds[1 + 1; $(true)]",
        ),
        ("packages/a/tests/test_a.py", "packages/a/tests/test_a.py"),
        (
            "./packages/a/b c/words_test.py",
            "packages/a/b c/words_test.py",
        ),
        ("packages/../app/tests.py", "app/tests.py"),
        ("@odd/test_odd.py", "./@odd/test_odd.py"),
    ] {
        gives(&takes, dir.path(), target, &[arg]);
    }
    Ok(())
}

#[test]
fn jest_takes_the_path_as_a_path_and_the_name_as_no_pattern() -> anyhow::Result<()> {
    let dir = checkout_of(&["src/sums.test.ts", "packages/a/app/[id]/__tests__/page.jsx"])?;
    let takes = jest("test");
    gives(
        &takes,
        dir.path(),
        "src/sums.test.ts",
        &["--runTestsByPath", "src/sums.test.ts"],
    );
    gives(
        &takes,
        dir.path(),
        "packages/a/app/[id]/__tests__/page.jsx",
        &["--runTestsByPath", "packages/a/app/[id]/__tests__/page.jsx"],
    );
    gives(
        &takes,
        dir.path(),
        "src/sums.test.ts::sums › adds (1 + 1)",
        &[
            "--runTestsByPath",
            "src/sums.test.ts",
            "--testNamePattern",
            r"(?:^| )sums(?: [>›])? adds \(1 \+ 1\)$",
        ],
    );
    assert!(takes.description.contains(PASSES_WITH_NOTHING_RUN));
    Ok(())
}

#[test]
fn vitest_takes_a_file_and_one_test_in_it() -> anyhow::Result<()> {
    let dir = checkout_of(&["src/sums.test.ts", "packages/a/src/sums.spec.mts"])?;
    let takes = vitest("test");
    gives(
        &takes,
        dir.path(),
        "packages/a/src/sums.spec.mts",
        &["packages/a/src/sums.spec.mts"],
    );
    gives(
        &takes,
        dir.path(),
        "src/sums.test.ts::sums > adds",
        &[
            "src/sums.test.ts",
            "--testNamePattern",
            "(?:^| )sums(?: [>›])? adds$",
        ],
    );
    assert!(takes.description.contains("also runs"));
    assert!(takes.description.contains(PASSES_WITH_NOTHING_RUN));
    Ok(())
}

#[test]
fn go_takes_a_package_and_one_test_in_it() -> anyhow::Result<()> {
    let dir = checkout_of(&["go.mod", "top_test.go", "internal/sums/sums_test.go"])?;
    let takes = go_test("test");
    for (target, args) in [
        (".", &["."][..]),
        ("./internal/sums", &["./internal/sums"]),
        ("internal/sums/", &["./internal/sums"]),
        (
            "./internal/sums::TestAdds",
            &["-run", "^TestAdds$", "./internal/sums"],
        ),
        (
            "./internal/sums::TestAdds/one|two (big)",
            &["-run", r"^TestAdds$/^one\|two \(big\)$", "./internal/sums"],
        ),
    ] {
        gives(&takes, dir.path(), target, args);
    }
    Ok(())
}

#[test]
fn a_go_package_of_a_module_below_the_top_is_run_from_the_top_in_its_module() -> anyhow::Result<()>
{
    let dir = checkout_of(&[
        "go.mod",
        "tools/lint/go.mod",
        "tools/lint/lint_test.go",
        "tools/lint/rules/rules_test.go",
    ])?;
    let takes = go_test("test");
    gives(
        &takes,
        dir.path(),
        "./tools/lint",
        &["-C", "tools/lint", "."],
    );
    gives(
        &takes,
        dir.path(),
        "tools/lint/rules::TestAdds",
        &["-C", "tools/lint", "-run", "^TestAdds$", "./rules"],
    );
    assert!(
        takes
            .description
            .contains("The job must be go test with no flag of its own"),
        "Go refuses -C after another flag, so the description has to say so"
    );
    Ok(())
}

#[test]
fn go_refuses_what_is_no_package_with_tests_and_a_test_the_package_does_not_have()
-> anyhow::Result<()> {
    let dir = checkout_of(&["go.mod", "sums/sums_test.go", "words/words.go"])?;
    write(dir.path(), "sums/main_test.go", GO_MAIN_AND_HELPERS)?;
    let takes = go_test("test");
    for example in [
        "ExampleAdds",
        "ExampleParses",
        "ExampleSilent",
        "ExampleShort",
    ] {
        gives(
            &takes,
            dir.path(),
            &format!("./sums::{example}"),
            &["-run", &format!("^{example}$"), "./sums"],
        );
    }
    assert!(
        takes
            .description
            .contains("an Example with no Output comment, is not run and still passes"),
        "such an Example is accepted, so the description has to say that it is not run"
    );
    for (target, why, near) in [
        ("sums/sums_test.go", "is a file", "are ./sums"),
        ("./words", "holds no _test.go file", "are ./sums"),
        ("./sum", "does not exist", "are ./sums"),
        ("./...", "does not exist", "are ./sums"),
        ("./sums::TestAdd", "no test named", "are TestAdds, "),
        ("./sums::helps", "no test named", "TestAdds"),
        (
            "./sums::TestMain",
            "no test named",
            "are TestAdds, TestTakesAway, ExampleAdds",
        ),
        (
            "./sums::Testdata",
            "no test named",
            "are TestAdds, TestTakesAway, ExampleAdds",
        ),
        (
            "./sums::TestAdds|TestTakesAway",
            "no test named",
            "TestAdds",
        ),
    ] {
        let refused = refusal(&takes, dir.path(), target);
        assert!(refused.contains(why) && refused.contains(near), "{refused}");
    }
    Ok(())
}

#[test]
fn a_name_that_matches_nothing_is_refused_with_the_nearest_files() -> anyhow::Result<()> {
    let dir = checkout_of(&[
        "zoo/test_animals.py",
        "packages/a/tests/test_sums.py",
        "packages/b/tests/test_sums.py",
        "packages/a/tests/helpers.py",
        "ignored/test_sums.py",
        ".gitignore",
    ])?;
    write(dir.path(), ".gitignore", "ignored/\n")?;
    let takes = pytest("test");
    for target in ["tests/test_sums.py", "packages/a/tests/test_sum.py"] {
        let why = refusal(&takes, dir.path(), target);
        assert!(
            why.ends_with(
                "are packages/a/tests/test_sums.py, packages/b/tests/test_sums.py, zoo/test_animals.py"
            ),
            "{why}"
        );
    }
    for target in ["packages/a/tests/helpers.py", "packages/a/tests", ""] {
        refusal(&takes, dir.path(), target);
    }
    let none = refusal(&jest("test"), dir.path(), "src/sums.test.ts");
    assert!(none.ends_with("there are no test files to name"), "{none}");
    Ok(())
}

#[test]
fn an_option_a_way_out_of_the_checkout_and_a_line_feed_are_refused_by_every_tool()
-> anyhow::Result<()> {
    let around = tempfile::tempdir()?;
    let outside = around.path().join("outside");
    for file in ["a.test.js", "test_a.py", "a_test.go"] {
        write(&outside, file, GO_TESTS)?;
    }
    let dir = checkout_of(&[
        "go.mod",
        "--config=evil.test.js",
        "-ptest_evil.py",
        "-exec=evil/a_test.go",
        "in/a.test.js",
        "in/test_a.py",
        "in/a_test.go",
        "in\nto/a.test.js",
        "in\nto/test_a.py",
        "in\nto/a_test.go",
    ])?;
    std::os::unix::fs::symlink(&outside, dir.path().join("link"))?;
    for file in ["a.test.js", "test_a.py"] {
        std::os::unix::fs::symlink(
            outside.join(file),
            dir.path().join("in").join(format!("out_{file}")),
        )?;
    }
    let up = format!(
        "../../../../../../../../../../../..{}",
        outside.canonicalize()?.display()
    );
    let whole = outside.display().to_string();
    for (takes, file, option, inside_link) in [
        (
            vitest("test"),
            "/a.test.js",
            "--config=evil.test.js",
            "in/out_a.test.js",
        ),
        (
            jest("test"),
            "/a.test.js",
            "--config=evil.test.js",
            "in/out_a.test.js",
        ),
        (
            pytest("test"),
            "/test_a.py",
            "-ptest_evil.py",
            "link/test_a.py",
        ),
        (go_test("test"), "", "-exec=evil", "link"),
    ] {
        gives_something(&takes, dir.path(), &format!("in{file}"));
        for (target, why) in [
            (String::from("--config=evil.js"), "starts with a dash"),
            (option.to_owned(), "starts with a dash"),
            (format!("./{option}"), "starts with a dash"),
            (format!("in/../{option}"), "starts with a dash"),
            (format!("{up}{file}"), "leads out of the checkout"),
            (format!("{whole}{file}"), "leads out of the checkout"),
            (format!("link{file}"), "leads out of the checkout"),
            (inside_link.to_owned(), "leads out of the checkout"),
            (format!("in\nto{file}"), "a line feed"),
            (format!("in{file}\n"), "a line feed"),
            (format!("in{file}::one\n--config=evil.js"), "a line feed"),
            (format!("in{file}::"), "names no test"),
        ] {
            let refused = refusal(&takes, dir.path(), &target);
            assert!(refused.contains(why), "{target:?} gives {refused}");
        }
    }
    Ok(())
}

fn gives_something(takes: &JobTarget, root: &Path, target: &str) {
    assert!((takes.args)(root, target).is_ok(), "{target}");
}
