pub mod build;
pub mod pool;
mod rerun;
mod times;

use std::path::Path;

use anyhow::bail;

use build::Executable;
use pool::{Docs, Ended, Ran, Shape};
use times::Times;

const DOC_TESTS: [&str; 4] = ["test", "--workspace", "--doc", "--no-fail-fast"];
const LISTED_WHOLE: &str = "failed test: ";
const PACKAGE: &str = "-p";
const HOW_TO_NAME_TARGETS: &str =
    "name each as -p PACKAGE --test NAME, -p PACKAGE --lib or -p PACKAGE --bin NAME";

pub fn run(root: &Path) -> anyhow::Result<()> {
    let shape = Shape::of(std::thread::available_parallelism()?.get());
    run_in(root, &shape, &mut |text| print!("{text}"))
}

pub fn targets_in(words: &[String]) -> anyhow::Result<Vec<Vec<String>>> {
    let mut targets: Vec<Vec<String>> = Vec::new();
    for word in words {
        match targets.last_mut() {
            _ if word == PACKAGE => targets.push(vec![word.clone()]),
            Some(target) => target.push(word.clone()),
            None => bail!("{word:?} comes before any {PACKAGE}: {HOW_TO_NAME_TARGETS}"),
        }
    }
    if let Some(short) = targets.iter().find(|target| target.len() < 3) {
        bail!("{:?} is no target: {HOW_TO_NAME_TARGETS}", short.join(" "));
    }
    if targets.is_empty() {
        bail!("no target is named: {HOW_TO_NAME_TARGETS}");
    }
    Ok(targets)
}

pub fn run_targets(root: &Path, targets: &[Vec<String>]) -> anyhow::Result<()> {
    let shape = Shape::of(std::thread::available_parallelism()?.get());
    let mut executables: Vec<Executable> = Vec::new();
    for target in targets {
        for executable in build::executables(root, target)? {
            if !executables.iter().any(|one| one.path == executable.path) {
                executables.push(executable);
            }
        }
    }
    let say = &mut |text: &str| print!("{}", set_apart_from_the_list(text));
    let times = Times::of_the_last_run(root, &build::target_folder(root)?);
    let no_docs = || Docs {
        passed: true,
        output: String::new(),
    };
    let (mut ran, docs) = pool::run_all(&executables, &no_docs, &shape, &times, say);
    rerun::forgive_what_passes_alone(&mut ran, docs.passed, say);
    judge(root, &ran, &docs, say)
}

fn run_in(root: &Path, shape: &Shape, say: &mut dyn FnMut(&str)) -> anyhow::Result<()> {
    let executables = build::executables(root, &[String::from("--workspace")])?;
    say(&format!(
        "{} test executables, {} at a time with {} thread(s) each\n",
        executables.len(),
        shape.at_once,
        shape.threads
    ));
    let docs = || {
        let mut command = crate::cargo(root, &DOC_TESTS);
        command.env("RUST_TEST_THREADS", shape.threads.to_string());
        Docs::of(&mut command, root)
    };
    let times = Times::of_the_last_run(root, &build::target_folder(root)?);
    run_them(root, &executables, times, &docs, shape, say)
}

fn run_them(
    root: &Path,
    executables: &[Executable],
    times: Times,
    docs: &(dyn Fn() -> Docs + Sync),
    shape: &Shape,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let say = &mut |text: &str| say(&set_apart_from_the_list(text));
    let (mut ran, docs) = pool::run_all(executables, docs, shape, &times, say);
    if let Err(error) = times.keep(&ran) {
        say(&format!(
            "the times of this run could not be kept, so the next one starts its tests in an older order: {error}\n"
        ));
    }
    rerun::forgive_what_passes_alone(&mut ran, docs.passed, say);
    judge(root, &ran, &docs, say)
}

fn set_apart_from_the_list(printed: &str) -> String {
    printed
        .split_inclusive('\n')
        .flat_map(|line| {
            let quotes_the_list = line.starts_with(LISTED_WHOLE);
            [if quotes_the_list { "    " } else { "" }, line]
        })
        .collect()
}

fn judge(
    root: &Path,
    ran: &[Ran<'_>],
    docs: &Docs,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let mut tests = Vec::new();
    let mut without_a_test = Vec::new();
    for ran in ran {
        let test = in_the_workspace(root, ran.executable);
        match &ran.ended {
            Ended::Passed => continue,
            Ended::Failed(names) => {
                tests.extend(names.iter().map(|name| format!("{test}: {name}")));
            }
            Ended::Crashed(how) => without_a_test.push(format!("{test}: {how}")),
        }
        say(&in_full(ran));
    }
    if !docs.passed {
        say(&docs.output);
        without_a_test.push(String::from("a doc test, shown above"));
    }
    if without_a_test.is_empty() {
        for test in &mut tests {
            test.insert_str(0, LISTED_WHOLE);
        }
    }
    tests.append(&mut without_a_test);
    if tests.is_empty() {
        return Ok(());
    }
    bail!("{} failed:\n{}", tests.len(), tests.join("\n"))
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

        fn judged_beside_docs(&self, shape: &Shape, passed: bool) -> (anyhow::Result<()>, String) {
            self.judged_with_docs(shape, &|| Docs {
                passed,
                output: String::new(),
            })
        }

        fn judged_with_docs(
            &self,
            shape: &Shape,
            docs: &(dyn Fn() -> Docs + Sync),
        ) -> (anyhow::Result<()>, String) {
            let (judged, said) = self.judged_with_times(shape, docs);
            let but_the_times = said
                .split_inclusive('\n')
                .filter(|line| !line.starts_with(pool::TOOK))
                .collect();
            (judged, but_the_times)
        }

        fn judged_with_times(
            &self,
            shape: &Shape,
            docs: &(dyn Fn() -> Docs + Sync),
        ) -> (anyhow::Result<()>, String) {
            let mut said = String::new();
            let judged = run_them(
                self.root.path(),
                &self.executables,
                Times::of_the_last_run(self.root.path(), self.root.path()),
                docs,
                shape,
                &mut |text| said.push_str(text),
            );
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
    fn each_package_flag_begins_a_target_and_words_that_name_none_run_nothing() {
        let read = |line: &str| {
            let words: Vec<String> = line.split_whitespace().map(String::from).collect();
            targets_in(&words).map(|targets| {
                targets
                    .iter()
                    .map(|target| target.join(" "))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            read("-p lane --test check_runs -p wfactory --lib").unwrap(),
            ["-p lane --test check_runs", "-p wfactory --lib"]
        );
        for line in [
            "",
            "--workspace",
            "lane --lib",
            "-p lane",
            "-p lane -p os --lib",
        ] {
            let why = read(line).unwrap_err().to_string();
            assert!(why.contains(HOW_TO_NAME_TARGETS), "{line:?}: {why}");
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

    const SAMPLE: &str = "src/test_run/two_failed.txt";

    #[test]
    fn a_red_gate_still_prints_the_sample_the_harness_reads_failed_tests_from() {
        let programs = Programs::new()
            .with("flaky", &failing(&["passes_alone"], PASSES_ALONE))
            .with("first", &failing(&["tests::first_made_up"], FAILS_ALONE))
            .with("second", &failing(&["second_made_up"], FAILS_ALONE));
        let one_at_a_time = Shape {
            at_once: 1,
            threads: 1,
        };
        let (judged, said) = programs.judged(&one_at_a_time);
        let tests = crate::Step::builds("tests", run);
        let error = crate::reported_together(vec![(&tests, judged.unwrap_err())]).unwrap_err();
        let written = format!("xtask check: tests\n{said}{}\n", crate::told(&error))
            .replace(&programs.root.path().display().to_string(), "/w");
        let sample =
            std::fs::read_to_string(crate::workspace_root().unwrap().join("xtask").join(SAMPLE))
                .unwrap_or_default();
        assert!(
            written == sample,
            "a red gate no longer prints what xtask/{SAMPLE} holds, and WFACTORY_RED_BASE=compare finds failed tests by a pattern tried on that file: write this to it, then run cargo test -p wfactory red_base\n{written}"
        );
    }

    #[test]
    fn beside_a_crash_or_a_failed_doc_test_no_failed_test_is_listed_as_if_that_were_all() {
        let one = || Programs::new().with("one", &failing(&["a"], FAILS_ALONE));
        let listed = |(judged, _): (anyhow::Result<()>, String)| {
            let why = judged.unwrap_err().to_string();
            assert!(why.contains("one/tests/one.rs: a"), "{why}");
            why.contains(LISTED_WHOLE)
        };
        assert!(listed(one().judged(&TWO_AT_ONCE)));
        let crashed = one().with("killed", "kill -KILL $$\n");
        assert!(!listed(crashed.judged(&TWO_AT_ONCE)));
        assert!(
            !listed(one().judged_beside_docs(&TWO_AT_ONCE, false)),
            "a factory that compares with the merge base lands a change whose listed tests all fail there, so a list that leaves something out would hide it"
        );
    }

    #[test]
    fn the_doc_tests_run_beside_the_test_executables_so_they_add_no_time_at_the_end() {
        let programs = Programs::new().with(
            "waits",
            "echo started >> starts\nfor _ in $(seq 600); do [ -e docs_began ] && exit 0; sleep 0.1; done\nexit 1\n",
        );
        let package = programs.root.path().join("waits");
        let (judged, said) = programs.judged_with_docs(&TWO_AT_ONCE, &|| {
            std::fs::write(package.join("docs_began"), "").unwrap();
            let began = || package.join("starts").exists();
            for _ in 0..600 {
                if began() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Docs {
                passed: began(),
                output: String::new(),
            }
        });
        assert!(
            judged.is_ok(),
            "each waits for the other to begin, so one of them ran only after the other: {said}"
        );
    }

    #[test]
    fn a_failed_doc_test_prints_its_output_after_everything_that_passed() {
        let programs = Programs::new().with("passes", "echo 'test fine ... ok'\n");
        let one_at_a_time = Shape {
            at_once: 1,
            threads: 1,
        };
        let (judged, said) = programs.judged_with_docs(&one_at_a_time, &|| Docs {
            passed: false,
            output: String::from("why the doc test failed\n"),
        });
        assert_eq!(
            judged.unwrap_err().to_string(),
            "1 failed:\na doc test, shown above"
        );
        assert!(
            said.ends_with("test fine ... ok\nwhy the doc test failed\n"),
            "a check keeps only the end of its output, so failures belong there: {said}"
        );
    }

    #[test]
    fn a_test_that_quotes_a_listed_failure_cannot_stand_in_for_a_crash_beside_it() {
        let quotes = "echo 'failed test: q/tests/q.rs: quoted'";
        let programs = Programs::new()
            .with("passes", &format!("{quotes}\n"))
            .with(
                "fails",
                &format!("{quotes}\n{}", failing(&["a"], FAILS_ALONE)),
            )
            .with("killed", &format!("{quotes}\nkill -KILL $$\n"));
        let (judged, said) = programs.judged(&TWO_AT_ONCE);
        let printed = format!("{said}Error: {}", judged.unwrap_err());
        assert_eq!(printed.matches("q/tests/q.rs: quoted").count(), 3, "{said}");
        assert!(
            printed.lines().all(|line| !line.starts_with(LISTED_WHOLE)),
            "WFACTORY_RED_BASE=compare reads each line that starts with the marker as a failed test, so only the list may start one: {printed}"
        );
    }

    #[test]
    fn each_executables_time_is_printed_and_the_next_gate_starts_the_longest_first() {
        let programs = Programs::new()
            .with("slow", "sleep 0.5\n")
            .with("short", "true\n")
            .with("longest", &failing(&["a"], FAILS_ALONE));
        let started_in_order = || {
            let one_at_a_time = Shape {
                at_once: 1,
                threads: 1,
            };
            let (_, said) = programs.judged_with_times(&one_at_a_time, &|| Docs {
                passed: true,
                output: String::new(),
            });
            said.lines()
                .filter_map(|line| line.strip_prefix(pool::TOOK)?.split_once("s: tests/"))
                .map(|(seconds, title)| {
                    seconds.parse::<f64>().unwrap();
                    title.split_once(".rs").unwrap().0.to_owned()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            started_in_order(),
            ["longest", "short", "slow"],
            "with no times known, the longest source likely runs longest"
        );
        let kept = programs.root.path().join("xtask-test-times.json");
        let mut times: std::collections::BTreeMap<String, u64> =
            serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
        assert!(times["slow/tests/slow.rs"] >= 500, "{times:?}");
        times.insert(String::from("slow/tests/slow.rs"), 600_000);
        times.insert(String::from("short/tests/short.rs"), 300_000);
        std::fs::write(&kept, serde_json::to_vec(&times).unwrap()).unwrap();
        assert_eq!(started_in_order(), ["slow", "short", "longest"]);
    }

    #[test]
    fn an_executable_runs_in_its_own_package_and_is_told_its_programs() {
        let programs = Programs::new().with(
            "asks",
            "pwd\necho \"$CARGO_MANIFEST_DIR\"\necho \"$CARGO_BIN_EXE_tool $RUST_TEST_THREADS\"\n",
        );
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
        assert_eq!(answers, [&package, &package, "/t/tool 1"]);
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
                "1 failed:\nfailed test: broken/tests/broken.rs: b"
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
        let times = build::target_folder(root.path())
            .unwrap()
            .join("xtask-test-times.json");
        let times = std::fs::read_to_string(times).unwrap();
        assert!(
            times.contains("\"one/tests/outside.rs\":"),
            "each build puts an executable in a folder of its own, so times kept beside one are lost to the next gate: {times}"
        );
    }

    #[test]
    fn a_first_doc_test_in_a_crate_that_had_none_fails_the_gate_and_names_no_test() {
        let root = workspace();
        let without_a_doc_test = root.path().join("two/src/lib.rs");
        let source = std::fs::read_to_string(&without_a_doc_test).unwrap();
        std::fs::write(
            &without_a_doc_test,
            format!("{source}/// ```\n/// panic!();\n/// ```\npub fn documented() {{}}\n"),
        )
        .unwrap();
        let mut said = String::new();
        let judged = run_in(root.path(), &TWO_AT_ONCE, &mut |text| said.push_str(text));
        assert_eq!(
            judged.unwrap_err().to_string(),
            "2 failed:\none/tests/outside.rs: fails_once\na doc test, shown above"
        );
        assert!(
            said.contains("test two/src/lib.rs - documented (line 3) ... FAILED"),
            "{said}"
        );
    }
}
