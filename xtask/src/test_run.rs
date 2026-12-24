pub mod budgets;
pub mod build;
mod keys;
mod outside;
mod passes;
pub mod pool;
mod rerun;
mod times;
mod unfinished;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::bail;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use budgets::{Budgets, RefusedIn};
use build::{Executable, Workspace};
use keys::Digests;
use outside::Seen;
use passes::Passes;
use pool::{Docs, Ended, Ran, Shape};
use times::Times;

const DOC_TESTS: [&str; 4] = ["test", "--workspace", "--doc", "--no-fail-fast"];
const LISTED_WHOLE: &str = "failed test: ";
const PASSED_BEFORE: &str = "     Passed before, at ";
const RUNS_EVERY_TIME: &str = "     Runs every time: ";
const PACKAGE: &str = "-p";
const NAME_ONE_TARGET: &str =
    "name one target, as -p PACKAGE --test NAME, -p PACKAGE --lib or -p PACKAGE --bin NAME";

pub fn run_what_changed(root: &Path) -> anyhow::Result<()> {
    run(root, false)
}

pub fn run_every_test(root: &Path) -> anyhow::Result<()> {
    run(root, true)
}

fn run(root: &Path, every_test: bool) -> anyhow::Result<()> {
    let shape = Shape::of(std::thread::available_parallelism()?.get());
    let refused_in = RefusedIn::this_check(root)?;
    run_in(root, &shape, every_test, refused_in, now(), &mut |text| {
        print!("{text}")
    })
}

#[expect(
    clippy::disallowed_methods,
    reason = "the check is a command of its own, so when it runs is read here, once"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

struct Kept {
    folder: PathBuf,
    now: Timestamp,
    every_test: bool,
    seen: Seen,
    budgets: Budgets,
}

fn names_one_target(words: &[String]) -> bool {
    matches!(words, [flag, _, which @ ..]
        if flag == PACKAGE && !which.is_empty() && !which.iter().any(|word| word == PACKAGE))
}

pub fn run_target(root: &Path, target: &[String]) -> anyhow::Result<()> {
    if !names_one_target(target) {
        bail!(
            "{:?} is not one target: {NAME_ONE_TARGET}",
            target.join(" ")
        );
    }
    let shape = Shape {
        at_once: 1,
        threads: std::thread::available_parallelism()?.get(),
        limit: pool::LONGER_THAN_ANY_TEST_PROGRAM,
    };
    let workspace = Workspace::of(root)?;
    let root = &workspace.root;
    let executables = build::executables(root, target)?;
    let say = &mut |text: &str| print!("{}", set_apart_from_the_list(text));
    let times = Times::of_the_last_run(root, &workspace.target_folder);
    let no_docs = || Docs {
        passed: true,
        output: String::new(),
    };
    let (mut ran, docs) = pool::run_all(&executables, &no_docs, &shape, &times, say);
    if let Err(error) = forget_what_failed(root, &workspace.target_folder, &ran, now()) {
        say(&format!(
            "the earlier passes of what failed could not be removed: {error}\n"
        ));
    }
    rerun::forgive_what_passes_alone(&mut ran, docs.passed, &shape, say);
    say(&pool::told_of_the_processor_time(root, &ran));
    judge(root, &ran, &docs, Vec::new(), say)
}

fn forget_what_failed(
    root: &Path,
    folder: &Path,
    ran: &[Ran<'_>],
    now: Timestamp,
) -> std::io::Result<()> {
    let mut failed = ran
        .iter()
        .filter(|ran| ran.ended != Ended::Passed)
        .peekable();
    if failed.peek().is_none() {
        return Ok(());
    }
    let mut passes = Passes::kept_in(folder);
    for ran in failed {
        passes.remove_all_of(&in_the_workspace(root, ran.executable));
    }
    passes.write(now)
}

fn run_in(
    root: &Path,
    shape: &Shape,
    every_test: bool,
    refused_in: RefusedIn,
    now: Timestamp,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let workspace = Workspace::of(root)?;
    let root = &workspace.root;
    let budgets = Budgets::of(root, refused_in)?;
    let built = build::built(root, &[String::from("--workspace")])?;
    say(&format!(
        "{} test executables, {} at a time with {} thread(s) each\n",
        built.tests.len(),
        shape.at_once,
        shape.threads
    ));
    let docs = || {
        let mut command = crate::cargo(root, &DOC_TESTS);
        command.env("RUST_TEST_THREADS", shape.threads.to_string());
        Docs::of(&mut command, root, shape.limit)
    };
    let files = keys::files_of_the_checkout(root).unwrap_or_default();
    let kept = Kept {
        seen: outside::seen_by_tests(&workspace, &built, &files),
        folder: workspace.target_folder.clone(),
        now,
        every_test,
        budgets,
    };
    run_them(root, built.tests, &kept, &docs, shape, say)
}

fn run_them(
    root: &Path,
    executables: Vec<Executable>,
    kept: &Kept,
    docs: &(dyn Fn() -> Docs + Sync),
    shape: &Shape,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let say = &mut |text: &str| say(&set_apart_from_the_list(text));
    let mut digests = Digests::default();
    let keys = kept.keys(root, &executables, &mut digests, say);
    let (passed_before, to_run) = kept.passed_before(root, executables, &keys, say);
    let times = Times::of_the_last_run(root, &kept.folder);
    let (mut ran, docs) = pool::run_all(&to_run, docs, shape, &times, say);
    if let Err(error) = times.keep(&ran, &passed_before) {
        say(&format!(
            "the times of this run could not be kept, so the next one starts its tests in an older order: {error}\n"
        ));
    }
    if let Err(error) = kept.keep_passes_of(root, &ran, &keys, &mut digests) {
        say(&format!(
            "what passed could not be kept, so the next run starts every test: {error}\n"
        ));
    }
    rerun::forgive_what_passes_alone(&mut ran, docs.passed, shape, say);
    let over_their_budget = kept.budgets.refused(
        root,
        &ran,
        |executable| pool::run(executable, shape, &[]),
        say,
    );
    say(&pool::told_of_the_processor_time(root, &ran));
    judge(root, &ran, &docs, over_their_budget, say)
}

fn in_parallel<T: Ord + Send + Sync, R: Send>(
    items: BTreeSet<T>,
    read: impl Fn(&T) -> R + Sync,
) -> BTreeMap<T, R> {
    let waiting: Vec<T> = items.into_iter().collect();
    let taken = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let readers: Vec<_> = (0..threads.min(waiting.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let at = taken.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = waiting.get(at) else {
                            break done;
                        };
                        done.push((at, read(item)));
                    }
                })
            })
            .collect();
        readers
            .into_iter()
            .flat_map(|reader| match reader.join() {
                Ok(done) => done,
                Err(panicked) => std::panic::resume_unwind(panicked),
            })
            .collect()
    });
    done.sort_by_key(|(at, _)| *at);
    waiting
        .into_iter()
        .zip(done.into_iter().map(|(_, result)| result))
        .collect()
}

impl Kept {
    fn keys(
        &self,
        root: &Path,
        executables: &[Executable],
        digests: &mut Digests,
        say: &mut dyn FnMut(&str),
    ) -> BTreeMap<PathBuf, String> {
        let within = executables
            .iter()
            .filter(|executable| !self.seen.reaching_outside.contains_key(&executable.path));
        keys::of(root, within, &self.seen.written_by_build_scripts, digests).unwrap_or_else(
            |error| {
                say(&format!(
                    "every test runs, and no pass is kept for the next run: {error}\n"
                ));
                BTreeMap::new()
            },
        )
    }

    fn passed_before(
        &self,
        root: &Path,
        executables: Vec<Executable>,
        keys: &BTreeMap<PathBuf, String>,
        say: &mut dyn FnMut(&str),
    ) -> (Vec<Executable>, Vec<Executable>) {
        if self.every_test {
            return (Vec::new(), executables);
        }
        let passes = Passes::kept_in(&self.folder);
        executables.into_iter().partition(|executable| {
            let title = &executable.title;
            if let Some(why) = self.seen.reaching_outside.get(&executable.path) {
                say(&format!("{RUNS_EVERY_TIME}{title}: {why}\n"));
            }
            let test = in_the_workspace(root, executable);
            let passed_at = keys
                .get(&executable.path)
                .and_then(|key| passes.still_counts(&test, key, self.now));
            if let Some(at) = passed_at {
                let at = at
                    .to_zoned_datetime(TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M");
                say(&format!("{PASSED_BEFORE}{at}: {title}\n"));
            }
            passed_at.is_some()
        })
    }

    fn keep_passes_of(
        &self,
        root: &Path,
        ran: &[Ran<'_>],
        keys: &BTreeMap<PathBuf, String>,
        digests: &mut Digests,
    ) -> std::io::Result<()> {
        let has_a_key = |ran: &&Ran<'_>| keys.contains_key(&ran.executable.path);
        let keyed = ran.iter().filter(has_a_key).map(|ran| ran.executable);
        let afterwards =
            keys::of(root, keyed, &self.seen.written_by_build_scripts, digests).unwrap_or_default();
        let mut passes = Passes::kept_in(&self.folder);
        for ran in ran {
            let test = in_the_workspace(root, ran.executable);
            let key = keys.get(&ran.executable.path);
            if ran.ended != Ended::Passed || !self.budgets.keep_a_pass_of(root, ran) {
                passes.remove_all_of(&test);
            } else if let Some(key) = key
                && afterwards.get(&ran.executable.path) == Some(key)
            {
                passes.add(test, key.clone(), self.now);
            }
        }
        passes.write(self.now)
    }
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
    over_their_budget: Vec<String>,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let mut tests = Vec::new();
    let mut without_a_test = over_their_budget;
    for ran in ran {
        let test = in_the_workspace(root, ran.executable);
        match &ran.ended {
            Ended::Passed => continue,
            Ended::Failed(names) => {
                tests.extend(names.iter().map(|name| format!("{test}: {name}")));
            }
            Ended::Crashed(how) => without_a_test.push(format!("{test}: {how}")),
            Ended::PastItsLimit(unfinished) => {
                without_a_test.push(format!("{test}: {unfinished}"));
            }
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
        Ended::PastItsLimit(unfinished) => format!("  {unfinished}\n"),
        Ended::Passed | Ended::Failed(_) => String::new(),
    };
    format!(
        "     Running {}\n{}{crash}",
        ran.executable.title, ran.output
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const NOON: Timestamp = Timestamp::constant(1_000_000_000, 0);

    const TWO_AT_ONCE: Shape = Shape {
        at_once: 2,
        threads: 1,
        limit: pool::LONGER_THAN_ANY_TEST_PROGRAM,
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
        target: tempfile::TempDir,
        executables: Vec<Executable>,
        with_no_line: Duration,
        listed: BTreeMap<String, u32>,
        changed_by_a_unit: Option<BTreeSet<String>>,
    }

    impl Programs {
        fn new() -> Programs {
            let root = tempfile::tempdir().unwrap();
            crate::files::tests::git(root.path(), &["init", "-q"]).unwrap();
            Programs {
                root,
                target: tempfile::tempdir().unwrap(),
                executables: Vec::new(),
                with_no_line: Duration::from_secs(3600),
                listed: BTreeMap::new(),
                changed_by_a_unit: None,
            }
        }

        fn with(mut self, name: &str, script: &str) -> Programs {
            let package = self.root.path().join(name);
            let source = package.join(format!("tests/{name}.rs"));
            std::fs::create_dir_all(package.join("tests")).unwrap();
            std::fs::write(&source, "x".repeat(self.executables.len())).unwrap();
            let path = self.target.path().join(format!("{name}-0123456789abcdef"));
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
            self.judged_while(true, NOON, shape, docs)
        }

        fn judged_while(
            &self,
            every_test: bool,
            now: Timestamp,
            shape: &Shape,
            docs: &(dyn Fn() -> Docs + Sync),
        ) -> (anyhow::Result<()>, String) {
            let kept = Kept {
                folder: self.target.path().to_path_buf(),
                now,
                every_test,
                seen: Seen::default(),
                budgets: Budgets {
                    with_no_line: self.with_no_line,
                    listed: self.listed.clone(),
                    refused_in: self
                        .changed_by_a_unit
                        .clone()
                        .map_or(RefusedIn::NoPackage, RefusedIn::PackagesOf),
                },
            };
            let mut said = String::new();
            let judged = run_them(
                self.root.path(),
                self.executables.clone(),
                &kept,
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
    fn words_that_do_not_name_one_target_run_nothing_and_are_told_how_to() {
        let words =
            |line: &str| -> Vec<String> { line.split_whitespace().map(String::from).collect() };
        for line in ["-p lane --test check_runs", "-p wfactory --lib"] {
            assert!(names_one_target(&words(line)), "{line}");
        }
        for line in [
            "",
            "--workspace",
            "lane --lib",
            "-p lane",
            "-p lane --lib -p os --lib",
        ] {
            let why = run_target(Path::new("/nowhere"), &words(line)).unwrap_err();
            assert!(why.to_string().contains(NAME_ONE_TARGET), "{line:?}: {why}");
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
    fn an_endless_program_is_ended_with_its_children_named_by_its_unfinished_tests_and_the_rest_go_on()
     {
        let programs = Programs::new()
            .with(
                "endless",
                "case \"$*\" in *--list*) printf 'quick: test\\nstands_still: test\\n'; exit 0;; esac\necho 'test quick ... ok'\nsh -c 'echo $$ > child; while :; do sleep 0.05; done'\n",
            )
            .with("passes", "echo 'test fine ... ok'\n")
            .with("fails", &failing(&["a"], FAILS_ALONE));
        let one_at_a_time_and_soon_ended = Shape {
            at_once: 1,
            limit: Duration::from_secs(2),
            ..TWO_AT_ONCE
        };
        let (judged, said) = programs.judged(&one_at_a_time_and_soon_ended);
        let why = judged.unwrap_err().to_string();
        assert!(why.starts_with("2 failed:\n"), "{why}");
        assert!(
            why.contains(
                "endless/tests/endless.rs: still running after 2s, so it was ended with these tests not finished: stands_still"
            ),
            "{why}"
        );
        assert!(
            why.contains("fails/tests/fails.rs: a") && !why.contains(LISTED_WHOLE),
            "{why}"
        );
        assert!(said.contains("test fine ... ok"), "{said}");
        let child = std::fs::read_to_string(programs.root.path().join("endless/child")).unwrap();
        let left = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", child.trim()])
            .output()
            .unwrap();
        let left = String::from_utf8(left.stdout).unwrap();
        assert!(left.is_empty() || left.starts_with('Z'), "{left}");
    }

    const SAMPLES: &str = "src/test_run";

    fn printed_by_a_gate(programs: &Programs, docs_passed: bool) -> String {
        let one_at_a_time = Shape {
            at_once: 1,
            ..TWO_AT_ONCE
        };
        let (judged, said) = programs.judged_beside_docs(&one_at_a_time, docs_passed);
        let tests = crate::Step::builds("tests", run_what_changed);
        let error = crate::reported_together(vec![(&tests, judged.unwrap_err())]).unwrap_err();
        format!("xtask check: tests\n{said}{}\n", crate::told(&error))
            .replace(&programs.target.path().display().to_string(), "/w")
    }

    #[test]
    fn a_red_gate_still_prints_the_samples_the_harness_reads_failed_tests_from() {
        let two_failed = Programs::new()
            .with("flaky", &failing(&["passes_alone"], PASSES_ALONE))
            .with("first", &failing(&["tests::first_made_up"], FAILS_ALONE))
            .with("second", &failing(&["second_made_up"], FAILS_ALONE));
        let beside_a_crash = Programs::new()
            .with("first", &failing(&["tests::first_made_up"], FAILS_ALONE))
            .with("killed", "kill -KILL $$\n");
        for (sample, written) in [
            ("two_failed.txt", printed_by_a_gate(&two_failed, true)),
            (
                "beside_a_crash.txt",
                printed_by_a_gate(&beside_a_crash, false),
            ),
        ] {
            let kept = crate::workspace_root()
                .unwrap()
                .join("xtask")
                .join(SAMPLES)
                .join(sample);
            assert!(
                written == std::fs::read_to_string(kept).unwrap_or_default(),
                "a red gate no longer prints what xtask/{SAMPLES}/{sample} holds, and the harness finds failed tests by patterns tried on that file, for WFACTORY_RED_BASE=compare and for wfactory handed-over: write this to it, then run cargo test -p wfactory red_base and cargo test -p wfactory handed_over\n{written}"
            );
        }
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
            ..TWO_AT_ONCE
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
                ..TWO_AT_ONCE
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
        let kept = programs.target.path().join("xtask-test-times.json");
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
    fn a_made_up_workspace_is_built_in_its_own_folder_where_cargo_is_told_to_share_one() {
        let root = workspace();
        let shared = tempfile::tempdir().unwrap();
        let config = root.path().join(".cargo/config.toml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let folder = shared.path().display();
        std::fs::write(
            config,
            format!("[build]\ntarget-dir = \"{folder}\"\nbuild-dir = \"{folder}\"\n"),
        )
        .unwrap();
        let metadata = crate::cargo(
            root.path(),
            &["metadata", "--no-deps", "--format-version", "1"],
        )
        .output()
        .unwrap();
        let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
        for kept_in in ["target_directory", "build_directory"] {
            assert_eq!(
                metadata[kept_in].as_str().map(Path::new),
                Some(root.path().join("target").as_path()),
                "{kept_in}: in a shared folder the tests that build overwrite each other's times and programs, so crate::cargo must set it under test"
            );
        }
    }

    #[test]
    fn the_tests_run_are_those_cargo_test_runs_and_a_real_one_that_fails_once_is_flaky() {
        let root = workspace();
        let mut said = String::new();
        run_in(
            root.path(),
            &TWO_AT_ONCE,
            false,
            RefusedIn::NoPackage,
            NOON,
            &mut |text| {
                said.push_str(text);
            },
        )
        .unwrap();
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
        let times = Workspace::of(root.path())
            .unwrap()
            .target_folder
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
        let judged = run_in(
            root.path(),
            &TWO_AT_ONCE,
            false,
            RefusedIn::NoPackage,
            NOON,
            &mut |text| {
                said.push_str(text);
            },
        );
        assert_eq!(
            judged.unwrap_err().to_string(),
            "2 failed:\none/tests/outside.rs: fails_once\na doc test, shown above"
        );
        assert!(
            said.contains("test two/src/lib.rs - documented (line 3) ... FAILED"),
            "{said}"
        );
    }

    fn six_hours_after(earlier: Timestamp) -> Timestamp {
        earlier + jiff::SignedDuration::from_hours(6)
    }

    fn passed_before(said: &str) -> Vec<&str> {
        let mut names: Vec<&str> = said
            .lines()
            .filter_map(|line| line.strip_prefix(PASSED_BEFORE))
            .filter_map(|line| line.split_once(": ")?.1.split_once(" ("))
            .map(|(name, _)| name)
            .collect();
        names.sort_unstable();
        names
    }

    impl Programs {
        fn passed_before_at(&self, now: Timestamp) -> Vec<String> {
            let docs = || Docs {
                passed: true,
                output: String::new(),
            };
            let (_, said) = self.judged_while(false, now, &TWO_AT_ONCE, &docs);
            passed_before(&said).into_iter().map(String::from).collect()
        }
    }

    #[test]
    fn a_pass_stands_for_six_hours_until_a_file_of_the_package_changes_and_never_in_another_tree() {
        let programs = Programs::new()
            .with("one", "echo started >> \"$0.starts\"\n")
            .with("other", "true\n");
        let both = ["tests/one.rs", "tests/other.rs"];
        assert!(programs.passed_before_at(NOON).is_empty());
        assert_eq!(programs.passed_before_at(NOON), both);
        programs.judged(&TWO_AT_ONCE).0.unwrap();
        let starts = programs.executables[0].path.display().to_string() + ".starts";
        let starts = std::fs::read_to_string(starts).unwrap();
        assert_eq!(
            starts.lines().count(),
            2,
            "the flag runs what passed before"
        );

        let elsewhere = tempfile::tempdir().unwrap();
        crate::files::tests::git(elsewhere.path(), &["init", "-q"]).unwrap();
        let mut copy = Programs {
            root: elsewhere,
            ..programs
        };
        let first_tree = PathBuf::from(copy.executables[0].package().parent().unwrap());
        for executable in &mut copy.executables {
            for path in [&mut executable.source, &mut executable.manifest] {
                *path = copy
                    .root
                    .path()
                    .join(path.strip_prefix(&first_tree).unwrap());
            }
            std::fs::create_dir_all(executable.source.parent().unwrap()).unwrap();
            std::fs::write(&executable.source, "").unwrap();
        }
        assert!(copy.passed_before_at(NOON).is_empty());
        assert_eq!(copy.passed_before_at(NOON), both);

        std::fs::write(copy.root.path().join("one/key.txt"), "new").unwrap();
        assert_eq!(copy.passed_before_at(NOON), ["tests/other.rs"]);
        assert_eq!(copy.passed_before_at(NOON), both);
        assert!(copy.passed_before_at(six_hours_after(NOON)).is_empty());
    }

    #[test]
    fn a_test_that_failed_crashed_or_passed_only_alone_keeps_no_pass_and_loses_an_earlier_one() {
        for fails in [
            failing(&["a"], FAILS_ALONE),
            failing(&["a"], PASSES_ALONE),
            String::from("kill -KILL $$\n"),
        ] {
            let programs =
                Programs::new().with("one", &format!("[ -e \"$0.fails\" ] || exit 0\n{fails}"));
            let broken = programs.executables[0].path.display().to_string() + ".fails";
            assert!(programs.passed_before_at(NOON).is_empty());
            assert_eq!(programs.passed_before_at(NOON), ["tests/one.rs"]);
            std::fs::write(&broken, "").unwrap();
            let _ = programs.judged(&TWO_AT_ONCE);
            std::fs::remove_file(&broken).unwrap();
            assert!(programs.passed_before_at(NOON).is_empty(), "{fails}");
            assert_eq!(programs.passed_before_at(NOON), ["tests/one.rs"]);
        }
    }

    #[test]
    fn a_test_that_fails_when_only_its_target_is_run_loses_its_earlier_pass() {
        let programs = Programs::new()
            .with("one", "[ -e \"$0.fails\" ] && kill -KILL $$\nexit 0\n")
            .with("other", "true\n");
        let (root, folder) = (programs.root.path(), programs.target.path());
        let broken = programs.executables[0].path.display().to_string() + ".fails";
        assert!(programs.passed_before_at(NOON).is_empty());
        std::fs::write(&broken, "").unwrap();
        let docs = || Docs {
            passed: true,
            output: String::new(),
        };
        let times = Times::of_the_last_run(root, folder);
        let (ran, _) = pool::run_all(
            &programs.executables,
            &docs,
            &TWO_AT_ONCE,
            &times,
            &mut |_| {},
        );
        forget_what_failed(root, folder, &ran, NOON).unwrap();
        std::fs::remove_file(&broken).unwrap();
        assert_eq!(programs.passed_before_at(NOON), ["tests/other.rs"]);
    }

    #[test]
    fn a_failure_removes_an_earlier_pass_also_when_git_cannot_list_the_files_any_more() {
        let programs = Programs::new().with(
            "one",
            "[ -e \"$0.fails\" ] || exit 0\nmv ../.git ../moved\nkill -KILL $$\n",
        );
        let broken = programs.executables[0].path.display().to_string() + ".fails";
        assert!(programs.passed_before_at(NOON).is_empty());
        std::fs::write(&broken, "").unwrap();
        let _ = programs.judged(&TWO_AT_ONCE);
        std::fs::remove_file(&broken).unwrap();
        let root = programs.root.path();
        std::fs::rename(root.join("moved"), root.join(".git")).unwrap();
        assert!(programs.passed_before_at(NOON).is_empty());
    }

    const BURNS_IN_A_CHILD: &str = "sh -c 'i=0; while [ $i -lt 400000 ]; do i=$((i+1)); done'";
    const FAR_LESS_THAN_THE_BURN: Duration = Duration::from_millis(50);

    fn that_burn_until_trimmed() -> Programs {
        let mut programs = Programs::new()
            .with(
                "burns",
                &format!(
                    "echo started >> \"$0.starts\"\n[ -e \"$0.trimmed\" ] || {BURNS_IN_A_CHILD}\n"
                ),
            )
            .with(
                "once",
                &format!("[ -e \"$0.ran\" ] || {BURNS_IN_A_CHILD}\ntouch \"$0.ran\"\n"),
            );
        programs.with_no_line = FAR_LESS_THAN_THE_BURN;
        programs
    }

    const NO_DOCS: fn() -> Docs = || Docs {
        passed: true,
        output: String::new(),
    };

    #[test]
    fn a_unit_that_changes_a_package_is_refused_again_until_its_file_costs_less() {
        let mut programs = that_burn_until_trimmed();
        programs.changed_by_a_unit = Some(
            ["burns/src/lib.rs", "once/tests/once.rs"]
                .map(String::from)
                .into(),
        );
        let burns = programs.executables[0].path.display().to_string();
        for round in 1..=2 {
            let (judged, said) = programs.judged_while(false, NOON, &TWO_AT_ONCE, &NO_DOCS);
            let why = judged.unwrap_err().to_string();
            assert!(
                why.starts_with("1 failed:\nburns/tests/burns.rs: took "),
                "{why}"
            );
            let starts = std::fs::read_to_string(format!("{burns}.starts")).unwrap();
            assert_eq!(starts.lines().count(), 2 * round, "{said}");
        }
        std::fs::write(format!("{burns}.trimmed"), "").unwrap();
        let (judged, _) = programs.judged_while(false, NOON, &TWO_AT_ONCE, &NO_DOCS);
        judged.unwrap();
        assert_eq!(
            programs.passed_before_at(NOON),
            ["tests/burns.rs", "tests/once.rs"]
        );
    }

    #[test]
    fn a_file_over_its_budget_passes_the_merge_and_a_unit_of_another_package_and_runs_once() {
        for changed in [None, Some([String::from("burns-more/src/lib.rs")].into())] {
            let mut programs = that_burn_until_trimmed();
            programs.changed_by_a_unit = changed;
            let burns = programs.executables[0].path.display().to_string();
            let (judged, said) = programs.judged_while(false, NOON, &TWO_AT_ONCE, &NO_DOCS);
            judged.unwrap();
            assert!(
                said.contains("     Over its budget: burns/tests/burns.rs: took "),
                "{said}"
            );
            assert_eq!(
                programs.passed_before_at(NOON),
                ["tests/burns.rs", "tests/once.rs"]
            );
            let starts = std::fs::read_to_string(format!("{burns}.starts")).unwrap();
            assert_eq!(starts.lines().count(), 1, "{said}");
        }
    }

    #[test]
    fn a_file_that_got_cheaper_fails_nothing_and_keeps_its_pass() {
        let mut programs = Programs::new().with("cheap", "true\n");
        programs
            .listed
            .insert(String::from("cheap/tests/cheap.rs"), 60);
        programs.changed_by_a_unit = Some([String::from("cheap/tests/cheap.rs")].into());
        let (judged, said) = programs.judged(&TWO_AT_ONCE);
        judged.unwrap();
        assert!(said.contains("less than half the 60s"), "{said}");
        assert_eq!(programs.passed_before_at(NOON), ["tests/cheap.rs"]);
    }

    #[test]
    fn beside_a_file_over_its_budget_no_failed_test_is_listed_as_if_that_were_all() {
        let mut programs = Programs::new()
            .with("burns", BURNS_IN_A_CHILD)
            .with("fails", &failing(&["a"], FAILS_ALONE));
        programs
            .listed
            .insert(String::from("fails/tests/fails.rs"), 60);
        programs.with_no_line = FAR_LESS_THAN_THE_BURN;
        programs.changed_by_a_unit = Some([String::from("burns/Cargo.toml")].into());
        let why = programs.judged(&TWO_AT_ONCE).0.unwrap_err().to_string();
        assert!(
            why.starts_with("2 failed:\nfails/tests/fails.rs: a\nburns/"),
            "{why}"
        );
    }

    #[test]
    fn what_changed_while_its_test_ran_keeps_no_pass() {
        let programs = Programs::new().with("edits", "echo more >> tests/edits.rs\n");
        for _ in 0..2 {
            assert!(programs.passed_before_at(NOON).is_empty());
        }
    }

    #[test]
    fn beside_a_kept_pass_every_failure_is_still_listed_for_the_comparison_with_the_base() {
        let programs = Programs::new()
            .with("passes", "echo 'failed test: quoted'\n")
            .with("fails", &failing(&["a", "b"], FAILS_ALONE));
        let mut listed = Vec::new();
        for kept in [&[][..], &["tests/passes.rs"]] {
            let docs = || Docs {
                passed: true,
                output: String::new(),
            };
            let (judged, said) = programs.judged_while(false, NOON, &TWO_AT_ONCE, &docs);
            assert_eq!(passed_before(&said), kept);
            assert!(said.lines().all(|line| !line.starts_with(LISTED_WHOLE)));
            listed.push(judged.unwrap_err().to_string());
        }
        assert_eq!(
            listed[0],
            "2 failed:\nfailed test: fails/tests/fails.rs: a\nfailed test: fails/tests/fails.rs: b"
        );
        assert_eq!(listed[0], listed[1]);
    }

    fn manifest_of_a_package(name: &str, needs: &str) -> String {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ndoctest = false\n[dependencies]\n{needs}"
        )
    }

    struct Checkout(tempfile::TempDir);

    impl Checkout {
        fn of_packages_that_depend_on_each_other() -> Checkout {
            let root = tempfile::tempdir().unwrap();
            crate::files::tests::git(root.path(), &["init", "-q"]).unwrap();
            let checkout = Checkout(root);
            let manifest = manifest_of_a_package;
            for (path, contents) in [
                (
                    "Cargo.toml",
                    "[workspace]\nresolver = \"3\"\nmembers = [\"low\", \"high\", \"apart\", \"tools\"]\n",
                ),
                (".gitignore", "target\n"),
                ("README.md", "one\n"),
                ("low/Cargo.toml", &manifest("low", "")),
                ("low/src/lib.rs", LOW),
                (
                    "high/Cargo.toml",
                    &manifest("high", "low = { path = \"../low\" }\n"),
                ),
                (
                    "high/src/lib.rs",
                    "#[test]\nfn high() { assert!(low::number() > 0) }\n",
                ),
                ("high/src/main.rs", "fn main() { println!(\"first\") }\n"),
                (
                    "high/tests/starts.rs",
                    "#[test]\nfn starts() { let run = std::process::Command::new(env!(\"CARGO_BIN_EXE_high\")).output().unwrap(); assert!(!run.stdout.starts_with(b\"broken\")) }\n",
                ),
                (
                    "apart/Cargo.toml",
                    &manifest(
                        "apart",
                        "kit = { package = \"tools\", path = \"../tools\" }\n",
                    ),
                ),
                ("tools/Cargo.toml", &manifest("tools", "")),
                ("tools/src/lib.rs", "pub mod files;\n"),
                (
                    "tools/src/files.rs",
                    "pub fn readme() -> String { std::fs::read_to_string(\"../README.md\").unwrap() }\n",
                ),
                ("apart/src/lib.rs", "#[test]\nfn apart() {}\n"),
                ("apart/tests/reads.rs", READS_THE_README),
            ] {
                checkout.write(path, contents);
            }
            checkout
        }

        fn write(&self, path: &str, contents: &str) {
            let path = self.0.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        fn checked(&self) -> (anyhow::Result<()>, Vec<String>, String) {
            let mut said = String::new();
            let judged = run_in(
                self.0.path(),
                &TWO_AT_ONCE,
                false,
                RefusedIn::NoPackage,
                NOON,
                &mut |text| {
                    said.push_str(text);
                },
            );
            let mut ran: Vec<String> = said
                .lines()
                .filter_map(|line| {
                    line.strip_prefix(pool::TOOK)?
                        .split_once("s: ")?
                        .1
                        .split_once("/target/")
                })
                .map(|(title, _)| title.split_once(" (").unwrap().0.to_owned())
                .collect();
            ran.sort();
            (judged, ran, said)
        }

        fn test_program(&self) -> Vec<u8> {
            let built = build::built(self.0.path(), &[String::from("--workspace")]).unwrap();
            let starts = built
                .tests
                .iter()
                .find(|test| test.source.ends_with("high/tests/starts.rs"));
            std::fs::read(&starts.unwrap().path).unwrap()
        }
    }

    const LOW: &str = "pub fn number() -> u8 { 1 }\n#[test]\nfn low() {}\n";
    const READS_THE_README: &str = "#[test]\nfn reads() { assert!(!std::fs::read_to_string(\"../README.md\").unwrap().contains(\"broken\")) }\n";

    const ASKS_GIT_FOR_THE_README: &str = r#"
use std::path::Path;
use std::process::{Command, Output};
fn git(dir: &Path, args: &[&str]) -> Output { Command::new("git").args(args).current_dir(dir).output().unwrap() }
#[test]
fn grepped() { assert_eq!(git(Path::new(env!("CARGO_MANIFEST_DIR")), &["grep", "--untracked", "-q", "broken", "--", ":/README.md"]).status.code(), Some(1)) }
"#;

    #[test]
    fn only_what_can_see_a_change_runs_again() {
        let checkout = Checkout::of_packages_that_depend_on_each_other();
        let (judged, ran, said) = checkout.checked();
        judged.unwrap();
        assert_eq!(ran.len(), 7, "a fresh tree runs everything: {said}");
        assert!(passed_before(&said).is_empty(), "{said}");

        let (judged, ran, said) = checkout.checked();
        judged.unwrap();
        assert_eq!(ran, ["tests/reads.rs", "unittests src/lib.rs"], "{said}");
        assert_eq!(passed_before(&said).len(), 5, "{said}");
        assert!(
            said.contains(": apart/tests/reads.rs:2 names ../README.md"),
            "{said}"
        );

        checkout.write("low/src/lib.rs", &LOW.replace("{ 1 }", "{ 2 }"));
        let (judged, ran, said) = checkout.checked();
        judged.unwrap();
        assert!(ran.contains(&"unittests src/lib.rs".into()), "{said}");
        let apart = said
            .lines()
            .any(|line| line.starts_with(PASSED_BEFORE) && line.contains("/apart"));
        assert!(apart, "{said}");
        for changed in ["/low", "/high"] {
            let ran = said
                .lines()
                .any(|line| line.starts_with(pool::TOOK) && line.contains(changed));
            assert!(ran, "{changed}: {said}");
        }

        let before = checkout.test_program();
        checkout.write("high/src/main.rs", "fn main() { println!(\"broken\") }\n");
        let (judged, _, said) = checkout.checked();
        assert!(
            before == checkout.test_program(),
            "the test itself is the same"
        );
        assert_eq!(
            judged.unwrap_err().to_string(),
            "1 failed:\nfailed test: high/tests/starts.rs: starts",
            "{said}"
        );
        checkout.write("high/src/main.rs", "fn main() {}\n");
        checkout.checked().0.unwrap();
    }

    #[test]
    fn a_test_added_later_that_a_library_leads_outside_its_package_runs_when_only_that_changed() {
        let checkout = Checkout::of_packages_that_depend_on_each_other();
        for (path, contents) in [
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"apart\", \"made\"]\n",
            ),
            (
                "apart/Cargo.toml",
                &manifest_of_a_package("apart", "made = { path = \"../made\" }\n"),
            ),
            (
                "apart/src/lib.rs",
                "pub fn here() -> &'static std::path::Path { std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")) }\n",
            ),
            ("made/Cargo.toml", &manifest_of_a_package("made", "")),
            (
                "made/build.rs",
                "fn main() { println!(\"cargo::rerun-if-changed=key.txt\"); let out = std::env::var(\"OUT_DIR\").unwrap(); std::fs::copy(\"key.txt\", out + \"/key.txt\").unwrap(); }\n",
            ),
            ("made/key.txt", "one\n"),
            (
                "made/src/lib.rs",
                "#[cfg(false)]\n#[path = \"../program/main.rs\"]\nmod compiled_by_the_build_script;\npub fn key() -> String { std::fs::read_to_string(concat!(env!(\"OUT_DIR\"), \"/key.txt\")).unwrap() }\npub fn number() -> u8 { 1 }\n",
            ),
            ("made/program/main.rs", "mod part;\nfn main() {}\n"),
            ("made/program/part.rs", ""),
            (
                "apart/tests/beside_a_build_script.rs",
                "#[test]\nfn beside() { assert_eq!(made::number(), 1) }\n",
            ),
            (
                "apart/tests/by_a_build_script.rs",
                "#[test]\nfn made() { assert!(!made::key().contains(\"broken\")) }\n",
            ),
            (
                "apart/tests/by_its_own_library.rs",
                "#[test]\nfn climbs() { let readme = apart::here().parent().unwrap().join(\"README.md\"); assert!(!std::fs::read_to_string(readme).unwrap().contains(\"broken\")) }\n",
            ),
        ] {
            checkout.write(path, contents);
        }
        checkout.checked().0.unwrap();
        let (judged, _, said) = checkout.checked();
        judged.unwrap();
        for passed in [
            "tests/beside_a_build_script.rs",
            "tests/by_a_build_script.rs",
        ] {
            assert!(passed_before(&said).contains(&passed), "{passed}: {said}");
        }
        for (only, listed) in [
            ("README.md", "by_its_own_library.rs: climbs"),
            ("made/key.txt", "by_a_build_script.rs: made"),
        ] {
            checkout.write(only, "broken\n");
            let (judged, _, said) = checkout.checked();
            let why = judged.map_or_else(|error| error.to_string(), |()| String::from("passed"));
            assert!(why.contains(listed), "{only}: {why}\n{said}");
            checkout.write(only, "one\n");
            checkout.checked().0.unwrap();
        }
    }

    #[test]
    fn a_script_that_reads_outside_its_package_runs_again_only_the_tests_that_reach_it() {
        let checkout = Checkout::of_packages_that_depend_on_each_other();
        let runs = |test: &str, script: &str| {
            format!(
                "#[test]\nfn {test}() {{ assert!(std::process::Command::new(\"sh\").arg(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{script}\")).current_dir(\"/\").status().unwrap().success()) }}\n"
            )
        };
        const LEADS: &str = "! grep -q broken \"$(dirname \"$0\")/../README.md\"\n";
        for (path, contents) in [
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"apart\", \"kit\"]\n",
            ),
            ("kit/Cargo.toml", &manifest_of_a_package("kit", "")),
            (
                "kit/src/lib.rs",
                "pub fn leads() -> bool { std::process::Command::new(\"sh\").arg(\"leads.sh\").status().unwrap().success() }\n",
            ),
            (
                "apart/Cargo.toml",
                &manifest_of_a_package("apart", "kit = { path = \"../kit\" }\n"),
            ),
            ("apart/leads.sh", LEADS),
            ("apart/first.sh", "sh \"$(dirname \"$0\")/leads.sh\"\n"),
            ("apart/tests/reads.rs", &runs("named", "leads.sh")),
            ("apart/tests/by_a_script.rs", &runs("relayed", "first.sh")),
            (
                "apart/tests/by_a_library.rs",
                "#[test]\nfn helped() { assert!(kit::leads()) }\n",
            ),
            (
                "apart/tests/by_its_folder.rs",
                "#[test]\nfn listed() { for found in std::fs::read_dir(\".\").unwrap() { let found = found.unwrap().path(); if found.extension().is_some_and(|of| of == \"sh\") { assert!(std::process::Command::new(\"sh\").arg(found).status().unwrap().success()) } } }\n",
            ),
            (
                "apart/tests/by_nobody.rs",
                "#[test]\nfn unnamed() { assert!(!std::fs::read_to_string(\"src/lib.rs\").unwrap().is_empty()) }\n",
            ),
        ] {
            checkout.write(path, contents);
        }
        let reach_it = [
            "by_a_library.rs: helped",
            "by_a_script.rs: relayed",
            "by_its_folder.rs: listed",
            "reads.rs: named",
        ];
        checkout.checked().0.unwrap();
        let (judged, ran, said) = checkout.checked();
        judged.unwrap();
        assert_eq!(
            ran,
            reach_it.map(|test| format!("tests/{}", test.split_once(':').unwrap().0)),
            "{said}"
        );
        for (changed, broken, mended) in [
            ("README.md", "broken\n", "one\n"),
            ("apart/leads.sh", "exit 1\n", LEADS),
        ] {
            checkout.write(changed, broken);
            let (judged, _, said) = checkout.checked();
            let why = judged.unwrap_err().to_string();
            assert_eq!(why.lines().count(), 1 + reach_it.len(), "{why}\n{said}");
            for test in reach_it {
                assert!(why.contains(test), "{changed}: {why}");
            }
            checkout.write(changed, mended);
            checkout.checked().0.unwrap();
        }
    }

    #[test]
    fn a_test_added_later_that_reads_outside_its_package_runs_when_only_that_file_changed() {
        let checkout = Checkout::of_packages_that_depend_on_each_other();
        checkout.checked().0.unwrap();
        checkout.write(
            "apart/tests/later.rs",
            &READS_THE_README.replace("reads()", "later()"),
        );
        checkout.write(
            "apart/tests/by_a_library.rs",
            "#[test]\nfn helped() { assert!(!kit::files::readme().contains(\"broken\")) }\n",
        );
        checkout.write("apart/tests/by_git.rs", ASKS_GIT_FOR_THE_README);
        checkout.checked().0.unwrap();
        checkout.write("README.md", "broken\n");
        let (judged, _, said) = checkout.checked();
        assert!(
            said.contains(": tools/src/files.rs:1 names ../README.md"),
            "{said}"
        );
        let why = judged.unwrap_err().to_string();
        for test in [
            "later.rs: later",
            "by_a_library.rs: helped",
            "by_git.rs: grepped",
            "reads.rs: reads",
        ] {
            assert!(why.contains(test), "{why}");
        }
    }
}
