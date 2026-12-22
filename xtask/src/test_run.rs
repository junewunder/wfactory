mod build;
mod pool;
mod rerun;

use std::path::Path;

use anyhow::bail;

use build::Executable;
use pool::{Ended, Ran, Shape};

const DOC_TESTS: [&str; 4] = ["test", "--workspace", "--doc", "--no-fail-fast"];

pub fn run(root: &Path) -> anyhow::Result<()> {
    let shape = Shape::of(std::thread::available_parallelism()?.get());
    run_in(root, &shape, &mut |text| print!("{text}"))
}

fn run_in(root: &Path, shape: &Shape, say: &mut dyn FnMut(&str)) -> anyhow::Result<()> {
    let executables = build::executables(root)?;
    say(&format!(
        "{} test executables, {} at a time with {} thread(s) each\n",
        executables.len(),
        shape.at_once,
        shape.threads
    ));
    let mut ran = pool::run_all(&executables, shape, say);
    let (docs, output) = pool::output_of(&mut crate::cargo(root, &DOC_TESTS), root)?;
    say(&output);
    rerun::forgive_what_passes_alone(&mut ran, docs.success(), say);
    judge(root, &ran, docs.success(), say)
}

fn judge(
    root: &Path,
    ran: &[Ran<'_>],
    docs_passed: bool,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let mut failures = Vec::new();
    for ran in ran {
        let test = in_the_workspace(root, ran.executable);
        match &ran.ended {
            Ended::Passed => continue,
            Ended::Failed(names) => {
                failures.extend(names.iter().map(|name| format!("{test}: {name}")));
            }
            Ended::Crashed(how) => failures.push(format!("{test}: {how}")),
        }
        say(&in_full(ran));
    }
    if !docs_passed {
        failures.push(String::from("a doc test, shown above"));
    }
    if failures.is_empty() {
        return Ok(());
    }
    bail!("{} failed:\n{}", failures.len(), failures.join("\n"))
}

fn in_the_workspace(root: &Path, executable: &Executable) -> String {
    executable
        .source
        .strip_prefix(root)
        .unwrap_or(&executable.source)
        .display()
        .to_string()
}

fn in_full(ran: &Ran<'_>) -> String {
    let crash = match &ran.ended {
        Ended::Crashed(how) => format!(
            "  process didn't exit successfully: `{}` ({how})\n",
            ran.executable.path.display()
        ),
        Ended::Passed | Ended::Failed(_) => String::new(),
    };
    format!(
        "     Running {}\n{}{crash}",
        ran.executable.title, ran.output
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use super::*;

    const TWO_AT_ONCE: Shape = Shape {
        at_once: 2,
        threads: 1,
    };

    fn failing(names: &[&str], alone: &str) -> String {
        let [verdicts, outputs, list] =
            ["test NAME ... FAILED", "---- NAME stdout ----", "    NAME"].map(|line| {
                names
                    .iter()
                    .map(|name| line.replace("NAME", name) + "\n")
                    .collect::<String>()
            });
        format!(
            "echo started >> starts\n[ \"$1\" = --exact ] && {{ {alone}; }}\ncat <<'END'\n{verdicts}\nfailures:\n\n{outputs}\nfailures:\n{list}\ntest result: FAILED. 0 passed; {} failed; 0 ignored\nEND\nexit 101\n",
            names.len()
        )
    }

    const PASSES_ALONE: &str = "echo 'test result: ok. 1 passed; 0 failed'; exit 0";
    const MATCHES_NOTHING_ALONE: &str = "echo 'test result: ok. 0 passed; 0 failed'; exit 0";
    const FAILS_ALONE: &str = "true";

    struct Programs {
        root: tempfile::TempDir,
        executables: Vec<Executable>,
    }

    impl Programs {
        fn new() -> Programs {
            Programs {
                root: tempfile::tempdir().unwrap(),
                executables: Vec::new(),
            }
        }

        fn with(mut self, name: &str, script: &str) -> Programs {
            let package = self.root.path().join(name);
            let source = package.join(format!("tests/{name}.rs"));
            std::fs::create_dir_all(package.join("tests")).unwrap();
            std::fs::write(&source, "x".repeat(self.executables.len())).unwrap();
            let path = self.root.path().join(format!("{name}-0123456789abcdef"));
            os::write_program(&path, format!("#!/bin/sh\n{script}")).unwrap();
            self.executables.push(Executable {
                title: format!("tests/{name}.rs ({})", path.display()),
                path,
                source,
                manifest: package.join("Cargo.toml"),
                programs: vec![(String::from("tool"), PathBuf::from("/t/tool"))],
            });
            self
        }

        fn judged(&self, shape: &Shape) -> (anyhow::Result<()>, String) {
            self.judged_beside_docs(shape, true)
        }

        fn judged_beside_docs(
            &self,
            shape: &Shape,
            docs_passed: bool,
        ) -> (anyhow::Result<()>, String) {
            let mut said = String::new();
            let mut say = |text: &str| said.push_str(text);
            let mut ran = pool::run_all(&self.executables, shape, &mut say);
            rerun::forgive_what_passes_alone(&mut ran, docs_passed, &mut say);
            let judged = judge(self.root.path(), &ran, docs_passed, &mut say);
            (judged, said)
        }

        fn starts(&self, name: &str) -> usize {
            std::fs::read_to_string(self.root.path().join(name).join("starts"))
                .unwrap()
                .lines()
                .count()
        }
    }

    #[test]
    fn every_failing_executable_is_reported_by_one_run_with_its_output_last() {
        let programs = Programs::new()
            .with("passes", "echo 'test fine ... ok'\n")
            .with("second", &failing(&["b"], FAILS_ALONE))
            .with("killed", "echo 'about to end'\nkill -KILL $$\n")
            .with("first", &failing(&["a"], FAILS_ALONE));
        let (judged, said) = programs.judged(&TWO_AT_ONCE);
        let why = judged.unwrap_err().to_string();
        assert!(why.starts_with("3 failed:\n"), "{why}");
        for failure in [
            "first/tests/first.rs: a",
            "second/tests/second.rs: b",
            "killed/tests/killed.rs: signal: 9",
        ] {
            assert!(why.contains(failure), "{why}");
        }
        let at = |text: &str| said.find(text).unwrap_or_else(|| panic!("{text}: {said}"));
        for output in [
            "test a ... FAILED",
            "test b ... FAILED",
            "about to end",
            "killed-0123456789abcdef` (signal: 9",
        ] {
            assert!(
                at("test fine ... ok") < at(output),
                "a check keeps only the end of its output, so failures belong there: {said}"
            );
        }
    }

    #[test]
    fn the_longest_source_starts_first_because_it_likely_runs_longest() {
        let programs = Programs::new()
            .with("short", "echo short\n")
            .with("longer", "echo longer\n")
            .with("longest", "echo longest\n");
        let one_at_a_time = Shape {
            at_once: 1,
            threads: 1,
        };
        let (_, said) = programs.judged(&one_at_a_time);
        let printed: Vec<&str> = said
            .lines()
            .filter(|line| !line.contains("Running"))
            .collect();
        assert_eq!(printed, ["longest", "longer", "short"]);
    }

    #[test]
    fn an_executable_gets_its_own_package_and_nothing_of_xtasks() {
        let programs = Programs::new().with(
            "asks",
            "pwd\necho \"$CARGO_MANIFEST_DIR\"\necho \"$CARGO_BIN_EXE_tool $RUST_TEST_THREADS\"\nenv | grep -c '^CARGO_PKG_'\nexit 0\n",
        );
        assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
        let (_, said) = programs.judged(&TWO_AT_ONCE);
        let package = programs
            .root
            .path()
            .canonicalize()
            .unwrap()
            .join("asks")
            .display()
            .to_string();
        let answers: Vec<&str> = said.lines().skip(1).collect();
        assert_eq!(answers, [&package, &package, "/t/tool 1", "0"]);
    }

    #[test]
    fn a_process_a_test_leaves_behind_does_not_hold_the_gate() {
        let programs = Programs::new().with("leaves", "sleep 600 &\necho \"left $!\"\n");
        let (judged, said) = programs.judged(&TWO_AT_ONCE);
        let left = said.lines().last().unwrap().strip_prefix("left ").unwrap();
        let ended = std::process::Command::new("kill")
            .arg(left)
            .status()
            .unwrap();
        assert!(judged.is_ok());
        assert!(
            ended.success(),
            "the pool must not wait for the process {left}"
        );
    }

    fn names_that_count_as_failed(said: &str) -> Vec<&str> {
        said.lines()
            .filter_map(|line| {
                line.strip_suffix(" ... FAILED")
                    .and_then(|line| line.strip_prefix("test "))
                    .or_else(|| {
                        line.strip_suffix(" stdout ----")
                            .and_then(|line| line.strip_prefix("---- "))
                    })
            })
            .collect()
    }

    #[test]
    fn up_to_three_tests_that_pass_alone_are_named_flaky_and_pass_the_gate() {
        let programs = Programs::new()
            .with("one", &failing(&["a", "b"], PASSES_ALONE))
            .with("other", &failing(&["c"], PASSES_ALONE));
        let (judged, said) = programs.judged(&TWO_AT_ONCE);
        judged.unwrap();
        for name in ["a", "b", "c"] {
            assert!(said.contains(&format!("flaky test: {name}\n")), "{said}");
        }
        assert_eq!(names_that_count_as_failed(&said), Vec::<&str>::new());
        assert!(!said.contains("test result: FAILED"), "{said}");
    }

    #[test]
    fn a_test_that_fails_again_or_matches_nothing_alone_fails_the_gate_beside_a_flaky_one() {
        for alone in [FAILS_ALONE, MATCHES_NOTHING_ALONE] {
            let programs = Programs::new()
                .with("flaky", &failing(&["a"], PASSES_ALONE))
                .with("broken", &failing(&["b"], alone));
            let (judged, said) = programs.judged(&TWO_AT_ONCE);
            assert_eq!(
                judged.unwrap_err().to_string(),
                "1 failed:\nbroken/tests/broken.rs: b"
            );
            let failed = names_that_count_as_failed(&said);
            assert!(
                !failed.is_empty() && failed.iter().all(|name| *name == "b"),
                "{said}"
            );
        }
    }

    #[test]
    fn four_failures_a_crash_or_a_failed_doc_test_start_no_rerun() {
        let four = Programs::new()
            .with("three", &failing(&["a", "b", "c"], PASSES_ALONE))
            .with("one", &failing(&["d"], PASSES_ALONE));
        let beside_a_crash = Programs::new()
            .with("one", &failing(&["d"], PASSES_ALONE))
            .with("killed", "kill -KILL $$\n");
        let beside_a_doc_test = Programs::new().with("one", &failing(&["d"], PASSES_ALONE));
        for (programs, docs_passed) in [
            (four, true),
            (beside_a_crash, true),
            (beside_a_doc_test, false),
        ] {
            let (judged, said) = programs.judged_beside_docs(&TWO_AT_ONCE, docs_passed);
            assert!(judged.is_err());
            assert_eq!(programs.starts("one"), 1, "{said}");
        }
    }

    fn workspace() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let manifest = |name: &str| {
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
        };
        for (path, contents) in [
            (
                "Cargo.toml",
                String::from("[workspace]\nresolver = \"3\"\nmembers = [\"one\", \"two\"]\n"),
            ),
            ("one/Cargo.toml", manifest("one")),
            (
                "one/src/lib.rs",
                String::from(
                    "/// ```\n/// assert!(one::yes());\n/// ```\npub fn yes() -> bool { true }\n#[test]\nfn in_the_library() {}\n#[test]\n#[should_panic]\nfn panics() { panic!() }\n",
                ),
            ),
            (
                "one/src/main.rs",
                String::from("fn main() {}\n#[test]\nfn in_the_program() {}\n"),
            ),
            (
                "one/tests/outside.rs",
                String::from(
                    "#[test]\nfn from_outside() { assert!(std::path::Path::new(\"tests/outside.rs\").exists()) }\n#[test]\n#[ignore]\nfn ignored() {}\n#[test]\nfn fails_once() { std::fs::File::open(\"ran\").map(drop).unwrap_or_else(|_| { std::fs::write(\"ran\", \"\").unwrap(); panic!() }) }\n",
                ),
            ),
            ("two/Cargo.toml", manifest("two")),
            (
                "two/src/lib.rs",
                String::from("#[test]\nfn in_the_second_package() {}\n"),
            ),
        ] {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        root
    }

    #[test]
    fn the_tests_run_are_those_cargo_test_runs_and_a_real_one_that_fails_once_is_flaky() {
        let root = workspace();
        let mut said = String::new();
        run_in(root.path(), &TWO_AT_ONCE, &mut |text| said.push_str(text)).unwrap();
        let flaky: Vec<&str> = said
            .lines()
            .filter_map(|line| line.strip_prefix("flaky test: "))
            .collect();
        assert_eq!(flaky, ["fails_once"], "{said}");
        assert_eq!(names_that_count_as_failed(&said), Vec::<&str>::new());
        let ran: BTreeSet<&str> = said
            .lines()
            .filter_map(|line| line.strip_prefix("test "))
            .filter_map(|line| line.split_once(" ... "))
            .map(|(name, _)| name.trim_end_matches(" - should panic"))
            .chain(flaky)
            .collect();
        let listed = crate::cargo(root.path(), &["test", "--workspace", "--", "--list"])
            .output()
            .unwrap();
        let listed = String::from_utf8(listed.stdout).unwrap();
        let listed: BTreeSet<&str> = listed
            .lines()
            .filter_map(|line| line.strip_suffix(": test"))
            .collect();
        assert_eq!(ran, listed, "{said}");
        assert_eq!(listed.len(), 8);
    }
}
