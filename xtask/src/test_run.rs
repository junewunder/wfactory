mod as_cargo_test;
mod at_base;
pub mod budgets;
pub mod build;
pub mod keys;
mod managers;
pub mod named;
pub mod needs_linux;
mod outside;
pub mod passes;
pub mod pool;
pub mod repeat;
mod rerun;
pub mod services;
pub mod silence;
mod targets;
mod times;
mod unfinished;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{anyhow, bail};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use os::System;

use at_base::Base;
use budgets::{Budgets, RefusedIn};
use build::{Built, Executable, Workspace};
use keys::{Checkout, Digests};
use managers::Managers;
use needs_linux::NeedsLinux;
use outside::Seen;
use passes::Passes;
use pool::{Docs, Ended, Ran, Shape};
use rerun::FailedAgain;
use silence::{ManagerWasSilent, Silence};
use targets::Targets;
use times::Times;

const DOC_TESTS: [&str; 4] = ["test", "--workspace", "--doc", "--no-fail-fast"];
const LISTED_WHOLE: &str = "failed test: ";
const REFUSED: &str = "refused: ";
pub const PASSED_BEFORE: &str = "     Passed before, at ";
const BUILT_FROM: &str = "     Built from ";
const RUNS_EVERY_TIME: &str = "     Runs every time: ";
const CHANGED_WHILE_BUILDING: &str = "a file of the checkout changed while the tests were built, so what passes now is no pass for the files as they are\n";
const NO_PASS_TO_RELY_ON: &str = "every test runs, and no pass is kept for the next run: ";
const NO_PASS_WAS_KEPT: &str = "     No earlier pass counted, and the next run starts every test again, since no pass could be kept: ";
const PACKAGE: &str = "-p";
const NAME_TARGETS: &str = "name each target as -p PACKAGE --test NAME, -p PACKAGE --lib or -p PACKAGE --bin NAME, and after it at most one word, to run only the tests with that word in their name. The form cargo test takes works too: every -p PACKAGE first, then every --lib, --test NAME and --bin NAME, and --no-fail-fast, which changes nothing here";

pub fn run_what_changed(root: &Path) -> anyhow::Result<()> {
    run(root, false)
}

pub fn run_every_test(root: &Path) -> anyhow::Result<()> {
    run(root, true)
}

fn run(root: &Path, every_test: bool) -> anyhow::Result<()> {
    let shape = Shape::of(std::thread::available_parallelism()?.get());
    let refused_in = RefusedIn::this_check(root)?;
    run_in(
        root,
        &shape,
        Asked {
            every_test,
            system: System::HERE,
        },
        refused_in,
        now(),
        Managers::here,
        &mut |text| print!("{text}"),
    )
}

#[expect(
    clippy::disallowed_methods,
    reason = "the check is a command of its own, so when it runs is read here, once"
)]
pub fn now() -> Timestamp {
    Timestamp::now()
}

pub fn in_words(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

struct Keys {
    of_what_it_sees: Option<String>,
    on_these_files: Option<String>,
}

#[derive(Clone, Copy)]
struct Asked {
    every_test: bool,
    system: System,
}

struct Kept {
    folder: PathBuf,
    now: Timestamp,
    every_test: bool,
    seen: Seen,
    budgets: Budgets,
    managers: Managers,
    targets: Option<Targets>,
    left_out: NeedsLinux,
    before_the_build: Option<Checkout>,
}

struct Named<'a> {
    words: &'a [String],
    on_the_base_of: Option<&'a str>,
}

#[cfg(test)]
impl Named<'_> {
    fn on_no_base(words: &[String]) -> Named<'_> {
        Named {
            words,
            on_the_base_of: None,
        }
    }
}

pub fn run_targets(root: &Path, words: &[String]) -> anyhow::Result<()> {
    let change = std::env::var(at_base::SET_AT_THE_BASE_OF_A_CHANGE).ok();
    let refused_in = || RefusedIn::this_check(root);
    let cores = std::thread::available_parallelism()?.get();
    run_targets_in(
        root,
        &Named {
            words,
            on_the_base_of: change.as_deref(),
        },
        cores,
        refused_in,
        now(),
        Managers::here,
        &mut |text| print!("{text}"),
    )
}

fn run_targets_in(
    root: &Path,
    named: &Named<'_>,
    cores: usize,
    refused_in: impl FnOnce() -> anyhow::Result<RefusedIn>,
    now: Timestamp,
    managers: impl FnOnce() -> Managers,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let Some(asked) = targets::asked_for(named.words) else {
        bail!(
            "{:?} names no targets: {NAME_TARGETS}",
            named.words.join(" ")
        );
    };
    let workspace = Workspace::of(root)?;
    let root = &workspace.root;
    let budgets = Budgets::of(root, refused_in()?)?;
    let (mut targets, which) = Targets::of(&workspace, &asked, Shape::of(cores));
    if let Some(change) = named.on_the_base_of
        && !targets.lacking.is_empty()
    {
        let changed =
            at_base::workspace_at(root, &workspace.target_folder, change).map_err(|error| {
                crate::Failed {
                    a_lint: false,
                    says_nothing_of_the_change: true,
                    every_message: format!("cannot tell which targets {change} adds: {error:#}"),
                }
            })?;
        for added in targets.leave_out_what_is_in(&changed, &asked) {
            say(&format!(
                "no target {added} here, at the base of {change}, which adds it, so nothing of it runs\n"
            ));
        }
        if which.is_empty() && targets.lacking.is_empty() {
            return Ok(());
        }
    }
    let before_the_build = Checkout::read(root, &mut Digests::default()).ok();
    let mut built = if which.is_empty() {
        Built::default()
    } else {
        build::built(root, &which)?
    };
    built.tests.retain(|test| targets.have(test));
    let managers = managers();
    say(&managers.told());
    let kept = Kept {
        seen: Seen::default(),
        folder: workspace.target_folder.clone(),
        now,
        every_test: false,
        budgets,
        managers,
        targets: Some(targets),
        left_out: NeedsLinux::default(),
        before_the_build,
    };
    let no_docs = || Docs {
        passed: true,
        output: String::new(),
    };
    let shape = Shape::of_targets(cores, built.tests.len());
    run_them(root, built.tests, &kept, &no_docs, &shape, say)
}

fn settle(
    root: &Path,
    (mut ran, docs): (Vec<Ran<'_>>, Docs),
    kept: &Kept,
    shape: &Shape,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let targets = kept.targets.as_ref();
    let shape_of_the_check = targets.map_or(shape, |targets| &targets.shape_of_the_check);
    let managers = &kept.managers;
    let failed_again =
        rerun::forgive_what_passes_alone(&mut ran, docs.passed, shape_of_the_check, managers, say);
    let base = OnceCell::new();
    let mut over_their_budget = kept.budgets.refused(
        root,
        &ran,
        |executable| kept.words_for(executable).is_empty(),
        |executable| {
            let words = kept.words_for(executable);
            pool::run(executable, shape_of_the_check, managers, &words)
        },
        |executable| {
            let words = kept.words_for(executable);
            base.get_or_init(|| Base::of(root, &kept.folder))
                .as_ref()
                .map_err(|error| anyhow!("{error:#}"))?
                .cost_beside(
                    &in_the_workspace(root, executable),
                    executable,
                    managers.count_jobs(),
                    |one| pool::run(one, shape_of_the_check, managers, &words),
                )
        },
        say,
    );
    over_their_budget.extend(kept.budgets.services.refused(
        root,
        &ran,
        |executable| {
            let words = kept.words_for(executable);
            pool::run(executable, shape_of_the_check, managers, &words)
        },
        say,
    ));
    say(&pool::told_of_the_processor_time(root, &ran));
    say(&kept.budgets.services.told(root, &ran));
    let lacking = targets.map_or(&[][..], |targets| &targets.lacking);
    judge(
        root,
        &ran,
        &docs,
        &failed_again,
        over_their_budget,
        lacking,
        say,
    )
}

fn forget_passes_of<'r>(
    root: &Path,
    folder: &Path,
    failed: impl IntoIterator<Item = &'r Ran<'r>>,
    now: Timestamp,
) -> std::io::Result<()> {
    let mut passes = Passes::kept_in(folder);
    for ran in failed {
        passes.remove_all_of(&in_the_workspace(root, ran.executable));
    }
    passes.write(now)
}

fn run_in(
    root: &Path,
    shape: &Shape,
    asked: Asked,
    refused_in: RefusedIn,
    now: Timestamp,
    managers: impl FnOnce() -> Managers,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let workspace = Workspace::of(root)?;
    let root = &workspace.root;
    let budgets = Budgets::of(root, refused_in)?;
    let left_out = NeedsLinux::left_out_on(asked.system, root)?;
    let before_the_build = Checkout::read(root, &mut Digests::default()).ok();
    let built = build::built(root, &[String::from("--workspace")])?;
    say(&format!(
        "{} test executables, {} at a time with {} thread(s) each\n",
        built.tests.len(),
        shape.at_once,
        shape.threads
    ));
    let managers = managers();
    say(&managers.told());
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
        every_test: asked.every_test,
        budgets,
        managers,
        targets: None,
        left_out,
        before_the_build,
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
    for executable in &executables {
        let file = in_the_workspace(root, executable);
        say(&format!("{BUILT_FROM}{file}: {}\n", executable.title));
    }
    let (executables, told_of_the_left_out) = kept.left_out.leave_out(root, executables);
    let mut digests = kept
        .before_the_build
        .as_ref()
        .map_or_else(Digests::default, Checkout::digests);
    let (keys, told_of_no_pass_kept) = kept.keys(root, &executables, &mut digests, say);
    let (passed_before, to_run) = kept.passed_before(root, executables, &keys, say);
    let times = Times::of_the_last_run(root, &kept.folder);
    let words = |executable: &Executable| kept.words_for(executable);
    let (ran, docs) = pool::run_all(&to_run, &words, docs, shape, &kept.managers, &times, say);
    if kept.targets.is_none()
        && let Err(error) = times.keep(&ran, &passed_before)
    {
        say(&format!(
            "the times of this run could not be kept, so the next one starts its tests in an older order: {error}\n"
        ));
    }
    if let Err(error) = kept.keep_passes_of(root, &ran, &keys, &mut digests) {
        say(&format!(
            "what passed could not be kept, so the next run starts every test: {error}\n"
        ));
    }
    let settled = settle(root, (ran, docs), kept, shape, say);
    say(&told_of_no_pass_kept);
    say(&told_of_the_left_out);
    settled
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
    fn words_for(&self, executable: &Executable) -> Vec<&str> {
        let targets = self.targets.as_ref();
        targets.map_or_else(Vec::new, |targets| targets.words_for(executable))
    }

    fn key_of_what_runs(&self, executable: &Executable, on_these_files: &str) -> String {
        match self.words_for(executable).as_slice() {
            [] => on_these_files.to_owned(),
            words => format!("{on_these_files} of the tests with {words:?}"),
        }
    }

    fn keys(
        &self,
        root: &Path,
        executables: &[Executable],
        digests: &mut Digests,
        say: &mut dyn FnMut(&str),
    ) -> (BTreeMap<PathBuf, Keys>, String) {
        let mut keys = match self.keys_of(root, executables, digests) {
            Ok(keys) => keys,
            Err(error) => {
                say(&format!("{NO_PASS_TO_RELY_ON}{error}\n"));
                return (BTreeMap::new(), format!("{NO_PASS_WAS_KEPT}{error}\n"));
            }
        };
        if !keys.is_empty() && !self.built_from_the_files_as_they_are(root, digests) {
            say(CHANGED_WHILE_BUILDING);
            for keys in keys.values_mut() {
                keys.on_these_files = None;
            }
        }
        (keys, String::new())
    }

    fn built_from_the_files_as_they_are(&self, root: &Path, digests: &mut Digests) -> bool {
        Checkout::read(root, digests).is_ok_and(|now| self.before_the_build == Some(now))
    }

    fn keys_of<'e>(
        &self,
        root: &Path,
        executables: impl IntoIterator<Item = &'e Executable>,
        digests: &mut Digests,
    ) -> anyhow::Result<BTreeMap<PathBuf, Keys>> {
        let executables: Vec<&Executable> = executables.into_iter().collect();
        let within = executables.iter().copied().filter(|executable| {
            self.targets.is_none() && !self.seen.reaching_outside.contains_key(&executable.path)
        });
        let written = &self.seen.written_by_build_scripts;
        let mut of_what_it_sees = keys::of(root, within, written, digests)?;
        let on_these_files = keys::of_the_whole_checkout(root, executables, digests)?;
        Ok(on_these_files
            .into_iter()
            .map(|(path, on_these_files)| {
                let keys = Keys {
                    of_what_it_sees: of_what_it_sees.remove(&path),
                    on_these_files: Some(on_these_files),
                };
                (path, keys)
            })
            .collect())
    }

    fn passed_before(
        &self,
        root: &Path,
        executables: Vec<Executable>,
        keys: &BTreeMap<PathBuf, Keys>,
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
            let counts = |key: &str| passes.still_counts(&test, key, self.now);
            let passed_at = keys.get(&executable.path).and_then(|keys| {
                if self.targets.is_none() {
                    return counts(keys.of_what_it_sees.as_ref()?);
                }
                let whole = keys.on_these_files.as_ref()?;
                counts(whole).or_else(|| counts(&self.key_of_what_runs(executable, whole)))
            });
            if let Some(at) = passed_at {
                say(&format!("{PASSED_BEFORE}{}: {title}\n", in_words(at)));
            }
            passed_at.is_some()
        })
    }

    fn keep_passes_of(
        &self,
        root: &Path,
        ran: &[Ran<'_>],
        keys: &BTreeMap<PathBuf, Keys>,
        digests: &mut Digests,
    ) -> std::io::Result<()> {
        let has_a_key = |ran: &&Ran<'_>| keys.contains_key(&ran.executable.path);
        let keyed = ran.iter().filter(has_a_key).map(|ran| ran.executable);
        let afterwards = self.keys_of(root, keyed, digests).unwrap_or_default();
        let mut passes = Passes::kept_in(&self.folder);
        for ran in ran {
            let test = in_the_workspace(root, ran.executable);
            let keys = keys.get(&ran.executable.path);
            if ran.ended != Ended::Passed || !self.budgets.keep_a_pass_of(root, ran) {
                passes.remove_all_of(&test);
            } else if let (Some(before), Some(after)) = (keys, afterwards.get(&ran.executable.path))
            {
                let on_these_files = |keys: &Keys| {
                    let whole = keys.on_these_files.as_ref()?;
                    Some(self.key_of_what_runs(ran.executable, whole))
                };
                for (before, after) in [
                    (
                        before.of_what_it_sees.clone(),
                        after.of_what_it_sees.clone(),
                    ),
                    (on_these_files(before), on_these_files(after)),
                ] {
                    if let Some(key) = before.filter(|key| Some(key) == after.as_ref()) {
                        passes.add(test.clone(), key, self.now);
                    }
                }
            }
        }
        passes.write(self.now)
    }
}

pub fn set_apart_from_the_list(printed: &str) -> String {
    printed
        .split_inclusive('\n')
        .flat_map(|line| {
            let quotes_the_list = [LISTED_WHOLE, REFUSED]
                .iter()
                .any(|tag| line.starts_with(tag));
            [if quotes_the_list { "    " } else { "" }, line]
        })
        .collect()
}

fn judge(
    root: &Path,
    ran: &[Ran<'_>],
    docs: &Docs,
    failed_again: &FailedAgain,
    over_their_budget: Vec<String>,
    lacking: &[String],
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let fails_the_change = failed_again.while_the_manager_answered || !over_their_budget.is_empty();
    let mut tests = Vec::new();
    let mut refused = over_their_budget;
    let mut without_a_test = Vec::new();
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
    let named_apart_from_a_lack_at_the_base = lacking
        .iter()
        .map(|target| format!("{}: has no target {target}", root.display()));
    tests.extend(named_apart_from_a_lack_at_the_base);
    if !docs.passed {
        say(&docs.output);
        without_a_test.push(String::from("a doc test, shown above"));
    }
    let silences: Vec<Silence> = ran
        .iter()
        .flat_map(|ran| ran.silences.iter().copied())
        .collect();
    if !silences.is_empty() && !fails_the_change && !(tests.is_empty() && without_a_test.is_empty())
    {
        tests.append(&mut without_a_test);
        return Err(ManagerWasSilent {
            silences,
            failed: tests,
        }
        .into());
    }
    if without_a_test.is_empty() {
        for (tag, listed) in [(LISTED_WHOLE, &mut tests), (REFUSED, &mut refused)] {
            for one in listed {
                one.insert_str(0, tag);
            }
        }
    }
    tests.append(&mut refused);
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
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use super::*;
    use services::Numbers;
    use silence::Questions;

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
        added_by_a_unit: BTreeSet<String>,
        counts_jobs: bool,
        services: BTreeMap<String, usize>,
        systemctl: Option<PathBuf>,
    }

    fn no_managers() -> Managers {
        Managers::none(String::from("this test needs none"))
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
                added_by_a_unit: BTreeSet::new(),
                counts_jobs: false,
                services: BTreeMap::new(),
                systemctl: None,
            }
        }

        fn asking(mut self, answers: &str) -> Programs {
            let systemctl = self.target.path().join("systemctl");
            os::write_program(&systemctl, format!("#!/bin/sh\n{answers}\n")).unwrap();
            self.systemctl = Some(systemctl);
            self
        }

        fn exit_of_a_check_beside(
            &self,
            beside: &[crate::Step],
            docs_passed: bool,
        ) -> (std::process::ExitCode, String) {
            let (judged, said) = self.judged_beside_docs(&TWO_AT_ONCE, docs_passed);
            let tests = crate::Step::builds(crate::TESTS, run_what_changed);
            let mut failed: Vec<_> = beside
                .iter()
                .filter_map(|step| Some((step, (step.run)(self.root.path()).err()?)))
                .collect();
            failed.extend(judged.err().map(|error| (&tests, error)));
            match crate::reported_together(failed) {
                Ok(()) => (std::process::ExitCode::SUCCESS, said),
                Err(error) => (
                    crate::error_exit(&error),
                    format!("{said}{}", crate::told(&error)),
                ),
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
            let kept = self.kept(every_test, now, None);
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

        fn kept(&self, every_test: bool, now: Timestamp, targets: Option<Targets>) -> Kept {
            Kept {
                folder: self.target.path().to_path_buf(),
                now,
                every_test,
                seen: Seen::default(),
                budgets: self.budgets(),
                managers: self.managers(),
                targets,
                left_out: NeedsLinux::default(),
                before_the_build: keys::Checkout::read(self.root.path(), &mut Digests::default())
                    .ok(),
            }
        }

        fn budgets(&self) -> Budgets {
            Budgets {
                with_no_line: self.with_no_line,
                listed: self.listed.clone(),
                refused_in: self.changed_by_a_unit.clone().map_or(
                    RefusedIn::NoPackage,
                    |changed| RefusedIn::PackagesOf {
                        changed,
                        added: self.added_by_a_unit.clone(),
                    },
                ),
                services: Numbers(self.services.clone()),
            }
        }

        fn managers(&self) -> Managers {
            if self.counts_jobs {
                return Managers::here();
            }
            let none = no_managers();
            match &self.systemctl {
                Some(systemctl) => none.asked(Questions {
                    systemctl: systemctl.clone(),
                    answers_within: Duration::from_secs(1),
                    between: Duration::from_millis(100),
                }),
                None => none,
            }
        }

        fn judged_as_targets(&self, shape: &Shape) -> anyhow::Result<()> {
            self.judged_as(shape, Targets::whole(&self.executables, Shape::of(24)))
                .0
        }

        fn judged_as(&self, shape: &Shape, targets: Targets) -> (anyhow::Result<()>, String) {
            let kept = self.kept(false, NOON, Some(targets));
            let mut said = String::new();
            let judged = run_them(
                self.root.path(),
                self.executables.clone(),
                &kept,
                &NO_DOCS,
                shape,
                &mut |text| said.push_str(text),
            );
            (judged, said)
        }

        fn checked_on(&self, system: System) -> (anyhow::Result<()>, String) {
            let kept = Kept {
                left_out: NeedsLinux::left_out_on(system, self.root.path()).unwrap(),
                ..self.kept(true, NOON, None)
            };
            let mut said = String::new();
            let judged = run_them(
                self.root.path(),
                self.executables.clone(),
                &kept,
                &NO_DOCS,
                &TWO_AT_ONCE,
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
    fn a_mac_leaves_out_what_is_listed_and_tells_each_reason_once_and_linux_runs_it_all() {
        const ALL: [&str; 5] = ["lanes", "lander", "terminal", "portable", "new"];
        let programs = ALL.into_iter().fold(Programs::new(), |programs, name| {
            programs.with(name, &format!("echo 'test of_{name} ... ok'\n"))
        });
        std::fs::create_dir(programs.root.path().join("xtask")).unwrap();
        std::fs::write(
            programs.root.path().join(needs_linux::LISTED_IN),
            "\"runs lanes\" = [\"lanes/tests/lanes.rs\", \"lander/tests/lander.rs\"]\n\"opens a terminal\" = [\"terminal/tests/terminal.rs\"]\n",
        )
        .unwrap();
        let ran_on = |system: System| {
            let (judged, said) = programs.checked_on(system);
            judged.unwrap();
            let ran = ALL.map(|name| said.contains(&format!("test of_{name} ... ok")));
            (ran, said)
        };
        let (ran, said) = ran_on(System::MacOs);
        assert_eq!(ran, [false, false, false, true, true], "{said}");
        assert!(
            said.ends_with(
                "     Left out 3 of 5 test file(s), which xtask/needs_linux.toml says need Linux:\n     Left out 1: opens a terminal\n         terminal/tests/terminal.rs\n     Left out 2: runs lanes\n         lander/tests/lander.rs\n         lanes/tests/lanes.rs\n"
            ),
            "{said}"
        );
        let (ran, said) = ran_on(System::Linux);
        assert_eq!(ran, [true; 5], "{said}");
        assert!(!said.contains("Left out"), "{said}");
    }

    #[test]
    fn words_that_do_not_name_targets_run_nothing_and_are_told_how_to() {
        for line in [
            "",
            "--workspace",
            "lane --lib",
            "-p lane",
            "-p lane --test",
            "-p lane --lib -p os",
            "-p lane --lib a b",
            "-p lane --lib a -p os --lib a b",
            "-p lane --lib --ignored",
            "-p lane -p os",
            "--no-fail-fast",
            "--no-fail-fast --lib",
            "-p lane -p os --lib --test",
            "-p lane -p os --lib -- --ignored",
            "-p lane --lib --test check_runs -p os --lib",
        ] {
            let words: Vec<String> = line.split_whitespace().map(String::from).collect();
            let why = run_targets(Path::new("/nowhere"), &words).unwrap_err();
            assert!(why.to_string().contains(NAME_TARGETS), "{line:?}: {why}");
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
    fn a_green_gate_still_prints_the_sample_a_reviewer_is_told_from_which_new_tests_ran() {
        const SAMPLE: &str = "ran_and_passed_before.txt";
        let one_at_a_time = Shape {
            at_once: 1,
            ..TWO_AT_ONCE
        };
        let docs = || Docs {
            passed: true,
            output: String::new(),
        };
        let earlier = Programs::new().with("earlier", "echo 'test long_ago ... ok'\n");
        earlier
            .judged_while(false, NOON, &one_at_a_time, &docs)
            .0
            .unwrap();
        let programs = earlier
            .with(
                "plain",
                "echo 'test quick ... ok'\necho 'test panics - should panic ... ok'\necho 'test slow ... ignored, takes a minute'\n",
            )
            .with("flaky", &failing(&["passes_alone"], PASSES_ALONE));
        let (judged, said) = programs.judged_while(false, NOON, &one_at_a_time, &docs);
        judged.unwrap();
        let written: String = said
            .split_inclusive('\n')
            .filter(|line| !line.starts_with(pool::TOOK))
            .collect::<String>()
            .replace(&programs.target.path().display().to_string(), "/w")
            .replace(&in_words(NOON), "2001-09-09 01:46");
        let kept = crate::workspace_root()
            .unwrap()
            .join("xtask")
            .join(SAMPLES)
            .join(SAMPLE);
        assert!(
            written == std::fs::read_to_string(kept).unwrap_or_default(),
            "a green gate no longer prints what xtask/{SAMPLES}/{SAMPLE} holds, and a reviewer is told which new tests ran by a reader tried on that file: write this to it, then run cargo test -p proof --test tests_run\n{written}"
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
        let mut refused_and_crashed = one()
            .with("killed", "kill -KILL $$\n")
            .with("burns", "true\n");
        refused_and_crashed.with_no_line = Duration::ZERO;
        refused_and_crashed.changed_by_a_unit = Some([String::from("burns/src/lib.rs")].into());
        let why = refused_and_crashed
            .judged(&TWO_AT_ONCE)
            .0
            .unwrap_err()
            .to_string();
        assert!(
            why.starts_with("3 failed:\n") && !why.contains(REFUSED),
            "a refused file named beside a crash that is not hides the crash: {why}"
        );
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
        let answers: Vec<&str> = said.lines().skip(2).collect();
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

    const STALLS: &str = "exec sleep 600";
    const ANSWERS: &str = "echo Version=258";
    const SAYS_IT_WAS_SILENT: &str =
        "echo 'the service manager gave no answer: systemctl did not answer within 5s'\n";
    const NO_VERDICT: u8 = 75;

    #[test]
    fn tests_that_fail_while_the_service_manager_is_silent_give_no_verdict() {
        let four = failing(&["a", "b", "c", "d"], FAILS_ALONE);
        for (fails, docs_passed, named) in [
            (failing(&["a"], FAILS_ALONE), true, "one/tests/one.rs: a"),
            (four, true, "one/tests/one.rs: d"),
            (
                String::from("kill -KILL $$\n"),
                true,
                "one/tests/one.rs: signal: 9",
            ),
            (String::from("true\n"), false, "a doc test, shown above"),
        ] {
            let programs = Programs::new().with("one", &fails).asking(STALLS);
            let (exit, told) = programs.exit_of_a_check_beside(&[], docs_passed);
            assert_eq!(exit, NO_VERDICT.into(), "{told}");
            assert!(
                told.contains("the service manager gave no answer from ") && told.contains(named),
                "{told}"
            );
            assert!(
                told.lines().all(|line| !line.starts_with(LISTED_WHOLE)),
                "a listed test counts as one that failed the change: {told}"
            );
        }
    }

    #[test]
    fn the_same_failures_fail_the_change_when_the_manager_answered_whatever_a_test_prints() {
        for names in [&["a"][..], &["a", "b", "c", "d"]] {
            let fails = format!("{SAYS_IT_WAS_SILENT}{}", failing(names, FAILS_ALONE));
            let programs = Programs::new().with("one", &fails).asking(ANSWERS);
            let (exit, told) = programs.exit_of_a_check_beside(&[], true);
            assert_eq!(exit, std::process::ExitCode::FAILURE, "{told}");
            assert!(told.contains("failed test: one/tests/one.rs: a"), "{told}");
        }
    }

    #[test]
    fn a_test_that_fails_again_alone_fails_the_change_only_if_the_manager_answers_by_then() {
        const SILENT_UNTIL_THE_FIRST_RUN_ENDS: [&str; 2] = [
            "[ -e \"$0.turned\" ] && exit 0; touch \"$0.silent\"; exec sleep 600",
            "for _ in $(seq 600); do [ -e SYSTEMCTL.silent ] && break; sleep 0.1; done; touch SYSTEMCTL.turned",
        ];
        const SILENT_FROM_THE_RUN_ALONE_ON: [&str; 2] = [
            "[ -e \"$0.turned\" ] || exit 0; exec sleep 600",
            "[ \"$1\" = --exact ] && touch SYSTEMCTL.turned",
        ];
        for ([answers, turns], exit) in [
            (
                SILENT_UNTIL_THE_FIRST_RUN_ENDS,
                std::process::ExitCode::FAILURE,
            ),
            (SILENT_FROM_THE_RUN_ALONE_ON, NO_VERDICT.into()),
        ] {
            let programs = Programs::new().asking(answers);
            let systemctl = programs.target.path().join("systemctl");
            let turns = turns.replace("SYSTEMCTL", &systemctl.display().to_string());
            let programs =
                programs.with("one", &format!("{turns}\n{}", failing(&["a"], FAILS_ALONE)));
            let (ended, told) = programs.exit_of_a_check_beside(&[], true);
            assert_eq!(ended, exit, "{answers}: {told}");
        }
    }

    #[test]
    fn a_silent_manager_takes_no_finding_back_and_fails_nothing_that_passed() {
        let clippy = crate::Step::builds("cargo clippy", |_| bail!("cargo clippy found warnings"));
        let passes = || Programs::new().with("passes", "true\n").asking(STALLS);
        let fails = || passes().with("one", &failing(&["a"], FAILS_ALONE));
        let failure = std::process::ExitCode::FAILURE;
        let success = std::process::ExitCode::SUCCESS;
        let (exit, told) = passes().exit_of_a_check_beside(&[], true);
        assert_eq!(exit, success, "{told}");
        for programs in [passes(), fails()] {
            let (exit, told) = programs.exit_of_a_check_beside(std::slice::from_ref(&clippy), true);
            assert_eq!(exit, failure, "{told}");
            assert!(told.contains("cargo clippy found warnings"), "{told}");
        }
        let flaky = passes().with("one", &failing(&["a"], PASSES_ALONE));
        let (exit, told) = flaky.exit_of_a_check_beside(&[], true);
        assert_eq!(exit, success, "{told}");
        let mut costly = fails().with("burns", &burns_in_a_child());
        costly.with_no_line = FAR_LESS_THAN_THE_BURN;
        costly.changed_by_a_unit = Some([String::from("burns/Cargo.toml")].into());
        let (exit, told) = costly.exit_of_a_check_beside(&[], true);
        assert_eq!(exit, failure, "{told}");
    }

    fn workspace_of(members: &[&str]) -> String {
        format!(
            "[workspace]\nresolver = \"3\"\nmembers = {members:?}\n[profile.dev]\ndebug = false\n"
        )
    }

    fn workspace() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let manifest = |name: &str| {
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
        };
        for (path, contents) in [
            ("Cargo.toml", workspace_of(&["one", "two"])),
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
    fn the_tests_run_are_those_cargo_test_runs_and_a_first_doc_test_in_a_crate_fails_the_gate() {
        let root = workspace();
        std::fs::create_dir(root.path().join("xtask")).unwrap();
        std::fs::write(
            root.path().join(needs_linux::LISTED_IN),
            "\"runs lanes\" = [\"two/src/lib.rs\"]\n",
        )
        .unwrap();
        let changed_on = |system: System| Asked {
            every_test: false,
            system,
        };
        let mut said = String::new();
        run_in(
            root.path(),
            &TWO_AT_ONCE,
            changed_on(System::Linux),
            RefusedIn::NoPackage,
            NOON,
            Managers::here,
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

        std::fs::remove_file(root.path().join("one/ran")).unwrap();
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
            changed_on(System::MacOs),
            RefusedIn::NoPackage,
            NOON,
            no_managers,
            &mut |text| {
                said.push_str(text);
            },
        );
        assert_eq!(
            judged.unwrap_err().to_string(),
            "2 failed:\none/tests/outside.rs: fails_once\na doc test, shown above"
        );
        assert!(!said.contains("in_the_second_package"), "{said}");
        assert!(
            said.ends_with("     Left out 1: runs lanes\n         two/src/lib.rs\n"),
            "{said}"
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

    const TOLD_BEFORE_THE_TESTS: &str = "every test runs, and no pass is kept for the next run: ";
    const TOLD_AT_THE_END: &str = "     No earlier pass counted, and the next run starts every test again, since no pass could be kept: ";
    const FAILS_ONCE_WHAT_IS_LINKED_IS_BROKEN: &str = "! grep -q broken linked/guide.md\n";

    #[test]
    fn a_link_to_a_file_keeps_passes_until_what_it_links_to_changes() {
        let programs = Programs::new().with("one", FAILS_ONCE_WHAT_IS_LINKED_IS_BROKEN);
        let root = programs.root.path();
        let link = root.join("one/linked/guide.md");
        std::fs::create_dir(root.join("one/linked")).unwrap();
        std::fs::create_dir(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/guide.md"), "whole\n").unwrap();
        std::fs::write(root.join("docs/other.md"), "broken\n").unwrap();
        std::os::unix::fs::symlink("../../docs/guide.md", &link).unwrap();
        let check = || programs.judged_while(false, NOON, &TWO_AT_ONCE, &NO_DOCS);
        let passes_and_then_counts = || {
            check().0.unwrap();
            let (_, said) = check();
            assert_eq!(passed_before(&said), ["tests/one.rs"], "{said}");
            assert!(!said.contains(TOLD_AT_THE_END), "{said}");
            programs.judged_as_targets(&TWO_AT_ONCE).unwrap();
        };

        passes_and_then_counts();
        std::fs::write(root.join("docs/guide.md"), "broken\n").unwrap();
        check().0.unwrap_err();
        std::fs::write(root.join("docs/guide.md"), "whole\n").unwrap();
        passes_and_then_counts();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("../../docs/other.md", &link).unwrap();
        programs.judged_as_targets(&TWO_AT_ONCE).unwrap_err();
    }

    #[test]
    fn a_link_to_a_directory_costs_every_pass_and_is_named_with_a_remedy_before_and_after_the_tests()
     {
        let programs = Programs::new()
            .with("one", FAILS_ONCE_WHAT_IS_LINKED_IS_BROKEN)
            .with("other", "true\n");
        let root = programs.root.path();
        let link = root.join("one/linked");
        std::fs::create_dir(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/guide.md"), "whole\n").unwrap();
        std::os::unix::fs::symlink("../docs", &link).unwrap();
        let check = || programs.judged_while(false, NOON, &TWO_AT_ONCE, &NO_DOCS);
        for round in 1..=2 {
            let (judged, said) = check();
            judged.unwrap();
            assert!(passed_before(&said).is_empty(), "round {round}: {said}");
            let why = "one/linked is a link to a directory, ";
            let first_test = said.find(pool::TOOK).unwrap();
            let before = said.find(&format!("{TOLD_BEFORE_THE_TESTS}{why}")).unwrap();
            assert!(before < first_test, "{said}");
            let last = said.lines().last().unwrap();
            assert!(
                last.starts_with(&format!("{TOLD_AT_THE_END}{why}"))
                    && last.ends_with("link to each file you need instead"),
                "{said}"
            );
        }
        std::fs::write(root.join("docs/guide.md"), "broken\n").unwrap();
        let (judged, said) = check();
        judged.unwrap_err();
        assert!(
            said.lines().last().unwrap().starts_with(TOLD_AT_THE_END),
            "a slow check that failed says so too: {said}"
        );

        std::fs::remove_file(&link).unwrap();
        assert!(programs.passed_before_at(NOON).is_empty());
        assert_eq!(
            programs.passed_before_at(NOON),
            ["tests/one.rs", "tests/other.rs"]
        );
    }

    #[test]
    fn what_cannot_be_read_is_told_with_its_error_and_beside_every_link_to_a_directory() {
        let programs = Programs::new().with("one", "true\n");
        let root = programs.root.path();
        for (to, link) in [("one", "first"), ("loops", "loops"), ("one", "second")] {
            std::os::unix::fs::symlink(to, root.join(link)).unwrap();
        }
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("guide.md"), "whole\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("unlistable")).unwrap();
        let allow = |mode| {
            std::fs::set_permissions(outside.path(), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        allow(0o111);
        let (_, said) = programs.judged(&TWO_AT_ONCE);
        allow(0o755);
        let last = said.lines().last().unwrap();
        for named in ["first", "second", "unlistable"] {
            let named = format!("{named} is a link to a directory, ");
            assert!(last.contains(&named), "{said}");
        }
        assert!(last.contains("; cannot read loops: "), "{said}");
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
            .with("one", "[ -e fails ] && kill -KILL $$\nexit 0\n")
            .with("other", "true\n");
        let broken = programs.executables[0].package().join("fails");
        assert!(programs.passed_before_at(NOON).is_empty());
        std::fs::write(&broken, "").unwrap();
        programs.judged_as_targets(&TWO_AT_ONCE).unwrap_err();
        std::fs::remove_file(&broken).unwrap();
        assert_eq!(programs.passed_before_at(NOON), ["tests/other.rs"]);
    }

    #[test]
    fn a_target_that_passed_beside_one_that_failed_does_not_run_again_on_the_same_files() {
        let programs = Programs::new()
            .with("passes", "echo started >> \"$0.starts\"\n")
            .with("fails", &failing(&["a"], FAILS_ALONE));
        std::fs::write(programs.root.path().join(".gitignore"), "starts\n").unwrap();
        for round in 1..=2 {
            let why = programs.judged_as_targets(&TWO_AT_ONCE).unwrap_err();
            assert_eq!(
                why.to_string(),
                "1 failed:\nfailed test: fails/tests/fails.rs: a",
                "{round}"
            );
        }
        let starts = programs.executables[0].path.display().to_string() + ".starts";
        let starts = std::fs::read_to_string(starts).unwrap();
        assert_eq!(starts.lines().count(), 1);
    }

    #[test]
    fn a_pass_of_the_tests_with_a_word_counts_for_that_word_alone_and_a_whole_one_for_every_word() {
        let programs = Programs::new().with("one", "echo \"asked for $*\"\n");
        let targets = || Targets::whole(&programs.executables, Shape::of(24));
        let runs = |targets: Targets| {
            let (judged, said) = programs.judged_as(&TWO_AT_ONCE, targets);
            judged.unwrap();
            said.contains("asked for")
        };
        let (_, said) = programs.judged_as(&TWO_AT_ONCE, targets().only_with("a::"));
        assert!(said.contains("asked for a::\n"), "{said}");
        assert!(!runs(targets().only_with("a::")));
        assert!(runs(targets().only_with("b::")));
        assert!(runs(targets()));
        assert!(!runs(targets().only_with("c::")));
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

    const LESS_THAN_50_MILLISECONDS: &str = "0m0?0[0-4]*";
    const LESS_THAN_100_MILLISECONDS: &str = "0m0?0*";

    fn burning_while_it_has_used(less: &str) -> String {
        format!(
            "while times > \"$0.times\"; read -r used _ < \"$0.times\"; case $used in {less}) ;; *) false ;; esac; do i=0; while [ $i -lt 1000 ]; do i=$((i+1)); done; done"
        )
    }

    fn burns_in_a_child() -> String {
        let burn = burning_while_it_has_used(LESS_THAN_50_MILLISECONDS);
        format!("sh -c '{burn}' \"$0\"")
    }

    const FAR_LESS_THAN_THE_BURN: Duration = Duration::from_millis(10);

    fn that_burns_until_trimmed() -> Programs {
        let mut programs = Programs::new().with(
            "burns",
            &format!(
                "echo started >> \"$0.starts\"\n[ -e \"$0.trimmed\" ] || {}\n",
                burns_in_a_child()
            ),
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
        let mut programs = that_burns_until_trimmed().with(
            "once",
            &format!(
                "[ -e \"$0.ran\" ] || {}\ntouch \"$0.ran\"\n",
                burns_in_a_child()
            ),
        );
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
                why.starts_with("1 failed:\nrefused: burns/tests/burns.rs: took "),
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
    fn a_unit_that_runs_its_targets_is_refused_a_costly_new_file_until_it_is_cheap_or_listed() {
        let file = String::from("burns/tests/burns.rs");
        let new_in_a_unit = || {
            let mut programs = that_burns_until_trimmed();
            programs.changed_by_a_unit = Some([file.clone()].into());
            programs.added_by_a_unit = [file.clone()].into();
            programs
        };
        let mut by_hand = that_burns_until_trimmed();
        by_hand.judged_as_targets(&TWO_AT_ONCE).unwrap();

        let programs = new_in_a_unit();
        for round in 1..=2 {
            let why = programs.judged_as_targets(&TWO_AT_ONCE).unwrap_err();
            let why = why.to_string();
            assert!(
                why.starts_with(&format!("1 failed:\nrefused: {file}: took ")),
                "a refused file keeps no pass, round {round}: {why}"
            );
        }
        let burns = programs.executables[0].path.display().to_string();
        std::fs::write(format!("{burns}.trimmed"), "").unwrap();
        programs.judged_as_targets(&TWO_AT_ONCE).unwrap();

        by_hand = new_in_a_unit();
        by_hand.listed.insert(file.clone(), 60);
        by_hand.judged_as_targets(&TWO_AT_ONCE).unwrap();
    }

    #[test]
    fn a_target_that_costs_too_much_only_on_more_threads_than_the_check_gives_is_within_its_budget()
    {
        let by_itself = Shape::of_targets(24, 1);
        for (cheap_up_to, passes) in [(3, true), (2, false)] {
            let mut programs = Programs::new().with(
                "crowds",
                &format!(
                    "[ $RUST_TEST_THREADS -le {cheap_up_to} ] || {}\n",
                    burns_in_a_child()
                ),
            );
            programs.with_no_line = FAR_LESS_THAN_THE_BURN;
            programs.changed_by_a_unit = Some([String::from("crowds/src/lib.rs")].into());
            let judged = programs.judged_as_targets(&by_itself);
            assert_eq!(judged.is_ok(), passes, "{judged:?}");
        }
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "counts the services started under systemd"
    )]
    fn the_work_of_a_job_and_of_a_process_that_detached_counts_and_a_new_file_is_held_to_it() {
        const BURNS_ELSEWHERE: &str = "burn='BURN; touch \"$0\"'\nHOW sh -c \"$burn\" \"$0.done\" > /dev/null 2>&1\nfor _ in $(seq 600); do [ -e \"$0.done\" ] && break; sleep 0.1; done\nrm \"$0.done\"\n";
        let burns = |how: &str| {
            BURNS_ELSEWHERE.replace("HOW", how).replace(
                "BURN",
                &burning_while_it_has_used(LESS_THAN_100_MILLISECONDS),
            )
        };
        let mut programs = Programs::new()
            .with("job", &burns("systemd-run --user --quiet"))
            .with("detached", &burns("setsid -f"))
            .with("quiet", "true\n");
        programs.with_no_line = Duration::from_millis(50);
        programs.changed_by_a_unit = Some(BTreeSet::from([
            String::from("job/tests/job.rs"),
            String::from("detached/tests/detached.rs"),
        ]));
        programs.added_by_a_unit = programs.changed_by_a_unit.clone().unwrap_or_default();
        assert!(
            programs.judged(&TWO_AT_ONCE).0.is_ok(),
            "the test program alone does next to nothing, so without its jobs it is cheap"
        );
        programs.counts_jobs = true;
        let why = programs.judged(&TWO_AT_ONCE).0.unwrap_err().to_string();
        assert!(why.starts_with("2 failed:\n"), "{why}");
        for test in [
            "job/tests/job.rs: took ",
            "detached/tests/detached.rs: took ",
        ] {
            assert!(why.contains(test), "{why}");
        }
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "counts the services started under systemd"
    )]
    fn a_file_that_starts_three_services_is_refused_at_the_number_two_and_passes_at_three() {
        let starts = |times: usize| "systemd-run --user --quiet true\n".repeat(times);
        let three_one_of_them_by_a_job = format!(
            "{}systemd-run --user --quiet sh -c 'systemd-run --user --quiet true; touch \"$0\"' \"$0.done\"\nfor _ in $(seq 600); do [ -e \"$0.done\" ] && break; sleep 0.1; done\nrm \"$0.done\"\n",
            starts(1)
        );
        let mut programs = Programs::new()
            .with("three", &three_one_of_them_by_a_job)
            .with("two", &starts(2));
        programs.counts_jobs = true;
        let three = String::from("three/tests/three.rs");
        let elsewhere = || {
            let started = std::process::Command::new("systemd-run")
                .args(["--user", "--quiet", "--collect", "true"])
                .status()
                .unwrap();
            Docs {
                passed: started.success(),
                output: String::new(),
            }
        };
        programs.services.insert(three.clone(), 2);
        for _ in 0..2 {
            let (judged, said) = programs.judged_while(false, NOON, &TWO_AT_ONCE, &elsewhere);
            let why = judged.unwrap_err().to_string();
            for part in [
                "1 failed:\nrefused: three/tests/three.rs: starts too many services: 3, and 3 when run again alone,",
                "test_services::StandIn",
                "write \"three/tests/three.rs\" = 3 in xtask/test_services.toml",
            ] {
                assert!(why.contains(part), "{part}: {why}");
            }
            assert!(
                said.contains("     Started 3 service(s), its number is 2: three/tests/three.rs\n"),
                "a refused file keeps no pass and is counted again: {said}"
            );
        }
        programs.services.insert(three, 3);
        let (judged, said) = programs.judged_with_docs(&TWO_AT_ONCE, &elsewhere);
        judged.unwrap();
        assert!(
            said.contains("     Started 5 service(s) in the 2 test file(s)"),
            "only what the two files started counts: {said}"
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "counts the services started under systemd"
    )]
    fn a_file_that_starts_too_many_services_only_beside_others_passes_and_both_counts_are_told() {
        let mut programs = Programs::new().with(
            "varies",
            "[ -e \"$0.ran\" ] && exit 0\ntouch \"$0.ran\"\nsystemd-run --user --quiet true\n",
        );
        programs.counts_jobs = true;
        let varies = String::from("varies/tests/varies.rs");
        programs.services.insert(varies, 0);
        let (judged, said) = programs.judged(&TWO_AT_ONCE);
        judged.unwrap();
        assert!(
            said.contains("varies/tests/varies.rs is not refused: it started 1 service(s), more than its number allows, and 0 when run again alone\n"),
            "{said}"
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "counts the services started under systemd"
    )]
    fn a_file_named_for_its_services_is_judged_by_that_file_alone_and_passes_where_it_starts_few() {
        const TEST: &str = "alone/tests/services.rs";
        let checkout = Checkout::of_packages_that_depend_on_each_other(&["alone"]);
        checkout.write(
            TEST,
            "#[test]\nfn starts() { for _ in 0..std::fs::read_to_string(\"times.txt\").unwrap().parse().unwrap() { assert!(std::process::Command::new(\"systemd-run\").args([\"--user\", \"--quiet\", \"true\"]).status().unwrap().success()) } }\n",
        );
        checkout.write(services::LISTED_IN, &format!("\"{TEST}\" = 0\n"));
        let named = [
            format!("{TEST}: {}", services::TOO_MANY),
            format!("gone/tests/gone.rs: {}", services::TOO_MANY),
        ];
        let judged = |times: &str| {
            checkout.write("alone/times.txt", times);
            let mut said = String::new();
            let judged = named::run_them(
                checkout.0.path(),
                &named,
                &TWO_AT_ONCE,
                &TWO_AT_ONCE,
                NOON,
                Managers::here,
                &mut |text| said.push_str(text),
            );
            (judged.map_err(|error| format!("{error:#}")), said)
        };
        let (many, said) = judged("1");
        let why = many.unwrap_err();
        assert!(
            why.starts_with(&format!(
                "tests: 1 failed:\nrefused: {TEST}: starts too many services: 1, and 1 when run again alone,"
            )),
            "{why}\n{said}"
        );
        let (few, said) = judged("0");
        assert_eq!(few, Ok(()), "{said}");
        assert!(
            said.contains("no test file gone/tests/gone.rs here"),
            "{said}"
        );
    }

    #[test]
    fn a_check_that_can_start_no_user_manager_says_that_jobs_are_not_counted() {
        let told = Managers::none(String::from("XDG_RUNTIME_DIR is not set")).told();
        assert!(
            told.contains("are not counted") && told.contains("XDG_RUNTIME_DIR is not set"),
            "{told}"
        );
    }

    #[test]
    fn a_file_over_its_budget_passes_the_merge_and_a_unit_of_another_package_and_runs_once() {
        for changed in [None, Some([String::from("burns-more/src/lib.rs")].into())] {
            let mut programs = that_burns_until_trimmed();
            programs.changed_by_a_unit = changed;
            let burns = programs.executables[0].path.display().to_string();
            let (judged, said) = programs.judged_while(false, NOON, &TWO_AT_ONCE, &NO_DOCS);
            judged.unwrap();
            assert!(
                said.contains("     Over its budget: burns/tests/burns.rs: took "),
                "{said}"
            );
            assert_eq!(programs.passed_before_at(NOON), ["tests/burns.rs"]);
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
        assert!(
            !said.contains("less than half the 60s"),
            "with its jobs left out, a small cost is no saving to keep: {said}"
        );
        assert_eq!(programs.passed_before_at(NOON), ["tests/cheap.rs"]);
    }

    #[test]
    fn beside_a_file_over_its_budget_a_failed_test_is_still_listed_and_the_file_named_apart() {
        let mut programs = Programs::new()
            .with("burns", &burns_in_a_child())
            .with("fails", &failing(&["a"], FAILS_ALONE));
        programs
            .listed
            .insert(String::from("fails/tests/fails.rs"), 60);
        programs.with_no_line = FAR_LESS_THAN_THE_BURN;
        programs.changed_by_a_unit = Some([String::from("burns/Cargo.toml")].into());
        let why = programs.judged(&TWO_AT_ONCE).0.unwrap_err().to_string();
        assert!(
            why.starts_with("2 failed:\nfailed test: fails/tests/fails.rs: a\nrefused: burns/"),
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

    struct Checkout(tempfile::TempDir);

    impl Checkout {
        fn of_packages_that_depend_on_each_other(members: &[&str]) -> Checkout {
            let root = tempfile::tempdir().unwrap();
            crate::files::tests::git(root.path(), &["init", "-q"]).unwrap();
            let checkout = Checkout(root);
            let manifest = |name: &str, more: &str| {
                format!(
                    "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ndoctest = false\n{more}"
                )
            };
            for (path, contents) in [
                ("Cargo.toml", workspace_of(members).as_str()),
                (".gitignore", "target\n"),
                ("README.md", "one\n"),
                ("alone/Cargo.toml", &manifest("alone", "")),
                ("alone/src/lib.rs", "#[test]\nfn alone() {}\n"),
                ("low/Cargo.toml", &manifest("low", "")),
                ("low/src/lib.rs", LOW),
                ("low/leads.sh", "! grep -q broken ../README.md\n"),
                (
                    "low/tests/by_a_script.rs",
                    "#[test]\nfn leads() { assert!(std::process::Command::new(\"sh\").arg(\"leads.sh\").status().unwrap().success()) }\n",
                ),
                (
                    "high/Cargo.toml",
                    &manifest(
                        "high",
                        "[[bin]]\nname = \"high\"\ntest = false\n[dependencies]\nlow = { path = \"../low\" }\n",
                    ),
                ),
                (
                    "high/src/lib.rs",
                    "#[test]\nfn high() { assert!(low::number() > 0) }\n",
                ),
                (
                    "high/src/main.rs",
                    "fn main() { println!(\"{}\", low::word()) }\n",
                ),
                (
                    "high/tests/starts.rs",
                    "#[test]\nfn starts() { let run = std::process::Command::new(env!(\"CARGO_BIN_EXE_high\")).output().unwrap(); assert!(!run.stdout.starts_with(b\"broken\")) }\n",
                ),
                (
                    "apart/Cargo.toml",
                    &manifest(
                        "apart",
                        "test = false\n[dependencies]\nmade = { path = \"../made\" }\n",
                    ),
                ),
                ("apart/src/lib.rs", ""),
                (
                    "apart/tests/reads.rs",
                    "#[test]\nfn reads() { assert!(!std::fs::read_to_string(\"../README.md\").unwrap().contains(\"broken\")) }\n",
                ),
                (
                    "apart/tests/by_a_build_script.rs",
                    "#[test]\nfn made() { assert!(!made::key().contains(\"broken\")) }\n",
                ),
                ("made/Cargo.toml", &manifest("made", "test = false\n")),
                (
                    "made/build.rs",
                    "fn main() { println!(\"cargo::rerun-if-changed=key.txt\"); let out = std::env::var(\"OUT_DIR\").unwrap(); std::fs::copy(\"key.txt\", out + \"/key.txt\").unwrap(); }\n",
                ),
                ("made/key.txt", "one\n"),
                (
                    "made/src/lib.rs",
                    "pub fn key() -> String { std::fs::read_to_string(concat!(env!(\"OUT_DIR\"), \"/key.txt\")).unwrap() }\n",
                ),
            ] {
                if path
                    .split_once('/')
                    .is_none_or(|(package, _)| members.contains(&package))
                {
                    checkout.write(path, contents);
                }
            }
            let locks = ["generate-lockfile", "--offline"];
            let locked = crate::cargo(checkout.0.path(), &locks).output().unwrap();
            assert!(locked.status.success(), "{locked:?}");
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
                Asked {
                    every_test: false,
                    system: System::Linux,
                },
                RefusedIn::NoPackage,
                NOON,
                no_managers,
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

        fn targets(&self, words: &str) -> (Result<(), String>, Vec<String>, String) {
            self.targets_on_the_base_of(None, words)
        }

        fn targets_on_the_base_of(
            &self,
            change: Option<&str>,
            words: &str,
        ) -> (Result<(), String>, Vec<String>, String) {
            let words: Vec<String> = words.split(' ').map(String::from).collect();
            let mut said = String::new();
            let refused_in = || Ok(RefusedIn::NoPackage);
            let judged = run_targets_in(
                self.0.path(),
                &Named {
                    words: &words,
                    on_the_base_of: change,
                },
                4,
                refused_in,
                NOON,
                no_managers,
                &mut |text| said.push_str(text),
            );
            let mut ran: Vec<String> = said
                .lines()
                .filter_map(|line| {
                    line.strip_prefix(pool::TOOK)?
                        .split_once("processor time: ")
                })
                .map(|(_, test)| test.to_owned())
                .collect();
            ran.sort();
            (judged.map_err(|error| error.to_string()), ran, said)
        }

        fn named_tests(&self, tests: &[&str]) -> (Result<(), String>, String) {
            let tests: Vec<String> = tests.iter().copied().map(String::from).collect();
            let mut said = String::new();
            let judged = named::run_them(
                self.0.path(),
                &tests,
                &TWO_AT_ONCE,
                &TWO_AT_ONCE,
                NOON,
                no_managers,
                &mut |text| {
                    said.push_str(text);
                },
            );
            (judged.map_err(|error| format!("{error:#}")), said)
        }

        fn only_the_named_tests_run(&self) {
            let reads = "apart/tests/reads.rs: reads";
            let starts = "high/tests/starts.rs: starts";
            let not_here = ["gone/tests/gone.rs: a", "apart/tests/reads.rs: gone"];
            let (judged, said) = self.named_tests(&[reads, starts, not_here[0], not_here[1]]);
            assert_eq!(
                judged.unwrap_err(),
                format!("tests: 2 failed:\nfailed test: {reads}\nfailed test: {starts}"),
                "{said}"
            );
            assert!(!said.contains("by_a_build_script"), "{said}");
            let (judged, said) = self.named_tests(&not_here);
            judged.unwrap();
            assert!(said.contains("gone/tests/gone.rs"), "{said}");
            let (unreadable, _) = self.named_tests(&["reads"]);
            assert!(unreadable.unwrap_err().contains("FILE: NAME"));
            self.write("README.md", "whole\n");
            self.named_tests(&[reads]).0.unwrap();
        }

        fn test_programs(&self, sources: &[&str]) -> Vec<Vec<u8>> {
            let built = build::built(self.0.path(), &[String::from("--workspace")]).unwrap();
            let program = |source: &&str| {
                let mut tests = built.tests.iter();
                let test = tests.find(|test| test.source.ends_with(source)).unwrap();
                std::fs::read(&test.path).unwrap()
            };
            sources.iter().map(program).collect()
        }
    }

    const LOW: &str = "pub fn number() -> u8 { 1 }\npub fn word() -> &'static str { \"first\" }\n#[test]\nfn low() {}\n";

    #[test]
    fn named_targets_and_then_whole_checks_run_again_only_what_can_see_a_change() {
        let checkout = Checkout::of_packages_that_depend_on_each_other(&[
            "low", "high", "apart", "made", "alone",
        ]);
        named_targets_run_again_only_after_a_file_changed_and_not_after_a_commit(&checkout);
        only_what_can_see_a_change_runs_again(&checkout);
    }

    fn named_targets_run_again_only_after_a_file_changed_and_not_after_a_commit(
        checkout: &Checkout,
    ) {
        let git = |args: &[&str]| crate::files::tests::git(checkout.0.path(), args).unwrap();
        let commits = || {
            git(&["add", "-A"]);
            git(&["commit", "-q", "-m", "work"]);
        };
        git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        checkout.write(
            "high/src/main.rs",
            "fn main() { println!(\"{}{}\", low::word(), include_str!(\"../../.git/refs/heads/main\")) }\n",
        );
        checkout.write("gone.md", "one\n");
        commits();
        checkout.write("low/a_new_file.md", "one\n");
        std::fs::remove_file(checkout.0.path().join("gone.md")).unwrap();
        let as_cargo_test =
            "--no-fail-fast -p low -p high -p apart --lib --test starts --test reads";
        let asked = "-p low --lib -p apart --test reads -p high --test starts";
        let (judged, ran, said) = checkout.targets(asked);
        judged.unwrap();
        let all = [
            "apart/tests/reads.rs",
            "high/tests/starts.rs",
            "low/src/lib.rs",
        ];
        assert_eq!(ran, all, "the library of high has tests too: {said}");

        commits();
        let (judged, ran, said) = checkout.targets(as_cargo_test);
        judged.unwrap();
        assert_eq!(
            ran,
            ["high/src/lib.rs"],
            "also a test that reads outside its package keeps its pass on the same files: {said}"
        );

        checkout.write("README.md", "broken\n");
        let (judged, ran, said) = checkout.targets(&format!("{as_cargo_test} --test gone"));
        assert_eq!(ran.len(), 4, "{said}");
        let root = Workspace::of(checkout.0.path()).unwrap().root;
        assert_eq!(
            judged.unwrap_err(),
            format!(
                "2 failed:\nfailed test: apart/tests/reads.rs: reads\nfailed test: {}: has no target -p low -p high -p apart --test gone",
                root.display()
            ),
            "the merge base lacks a test file the change adds, and must still list what fails there"
        );
        let (judged, ran, _) = checkout.targets("-p nobody --lib");
        assert!(judged.unwrap_err().contains("-p nobody --lib") && ran.is_empty());

        checkout.write("README.md", "one\n");
        let (judged, ran, said) = checkout.targets(asked);
        judged.unwrap();
        assert_eq!(
            ran,
            ["apart/tests/reads.rs"],
            "a failure takes back the earlier pass: {said}"
        );

        checkout.write("low/leads.sh", "true && ! grep -q broken ../README.md\n");
        let (judged, ran, said) = checkout.checked();
        judged.unwrap();
        assert_eq!(
            ran.len(),
            7,
            "a check runs everything until a check before it did: {said}"
        );
        assert!(passed_before(&said).is_empty(), "{said}");
        let (judged, ran, said) =
            checkout.targets(&format!("{as_cargo_test} --test by_a_script no_such"));
        judged.unwrap();
        assert!(
            ran.is_empty(),
            "the whole check ran them all, also for a word: {said}"
        );
    }

    #[test]
    fn a_base_leaves_out_the_targets_its_change_adds_and_fails_only_for_what_neither_has() {
        let checkout = Checkout::of_packages_that_depend_on_each_other(&["alone"]);
        let git = |args: &[&str]| crate::files::tests::git(checkout.0.path(), args).unwrap();
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        let commits = || {
            git(&["add", "-A"]);
            git(&["commit", "-q", "-m", "work"]);
        };
        commits();
        git(&["branch", "base"]);
        checkout.write("alone/tests/new.rs", "#[test]\nfn new() { panic!() }\n");
        commits();
        let head = crate::files::read_git(checkout.0.path(), &["rev-parse", "HEAD"]).unwrap();
        let change = String::from_utf8(head).unwrap().trim().to_owned();
        const ADDED: &str = "-p alone --test new";
        let (judged, _, said) = checkout.targets(ADDED);
        assert!(
            judged
                .unwrap_err()
                .contains("failed test: alone/tests/new.rs: new"),
            "{said}"
        );

        git(&["checkout", "-q", "base"]);
        let at_the_base = |words: &str| checkout.targets_on_the_base_of(Some(&change), words);
        let told = format!("no target {ADDED} here");
        let (judged, ran, said) = at_the_base(ADDED);
        judged.unwrap();
        assert!(ran.is_empty(), "{said}");
        assert!(said.starts_with(&told), "{said}");
        assert_eq!(said.lines().count(), 1, "nothing is started: {said}");

        let (judged, ran, said) = at_the_base(&format!("{ADDED} -p alone --lib"));
        judged.unwrap();
        assert_eq!(ran, ["alone/src/lib.rs"], "{said}");
        assert!(said.contains(&told), "{said}");

        let mistyped = "-p alone --test nwe";
        let (judged, _, said) = at_the_base(&format!("{ADDED} {mistyped}"));
        let why = judged.unwrap_err();
        assert!(
            why.starts_with("1 failed:\n") && why.ends_with(&format!("has no target {mistyped}")),
            "{why}"
        );
        assert!(said.contains(&told), "{said}");

        let (judged, _, _) = checkout.targets(ADDED);
        assert!(
            judged
                .unwrap_err()
                .ends_with(&format!("has no target {ADDED}")),
            "only a checkout said to be the base of a change leaves out what the change adds"
        );
        let unreadable = run_targets_in(
            checkout.0.path(),
            &Named {
                words: &ADDED.split(' ').map(String::from).collect::<Vec<_>>(),
                on_the_base_of: Some("no-such-commit"),
            },
            4,
            || Ok(RefusedIn::NoPackage),
            NOON,
            no_managers,
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(
            crate::error_exit(&unreadable),
            std::process::ExitCode::from(75),
            "a base that cannot be compared is not called broken: {unreadable:?}"
        );
    }

    #[test]
    fn what_changed_while_it_was_built_keeps_no_pass_for_the_files_as_they_are() {
        const TARGET: &str = "-p apart --test by_a_build_script";
        let checkout = Checkout::of_packages_that_depend_on_each_other(&["apart", "made"]);
        let out_of_reach_of_the_doc_tests_build_beside_it = "pub fn key() -> &'static str { include_str!(concat!(env!(\"OUT_DIR\"), \"/key.txt\")) }\n";
        checkout.write(
            "made/src/lib.rs",
            out_of_reach_of_the_doc_tests_build_beside_it,
        );
        let turns_the_key_while_building_into = |key: &str| {
            checkout.write("made/key.txt", "one\n");
            checkout.write(
                "made/build.rs",
                &format!(
                    "fn main() {{ println!(\"cargo::rerun-if-changed=key.txt\"); let out = std::env::var(\"OUT_DIR\").unwrap(); std::fs::copy(\"key.txt\", out + \"/key.txt\").unwrap(); std::fs::write(\"key.txt\", {key:?}).unwrap(); }}\n"
                ),
            );
        };
        let runs = || {
            let (judged, ran, said) = checkout.targets(TARGET);
            assert_eq!(ran, ["apart/tests/by_a_build_script.rs"], "{said}");
            (judged, said)
        };

        turns_the_key_while_building_into("broken\n");
        let (judged, _, said) = checkout.checked();
        judged.unwrap();
        assert!(said.contains(CHANGED_WHILE_BUILDING), "{said}");
        runs().0.unwrap_err();

        turns_the_key_while_building_into("one\n");
        for _ in 0..2 {
            let (judged, said) = runs();
            judged.unwrap();
            assert!(
                said.contains(CHANGED_WHILE_BUILDING),
                "what was compiled can be an edit that was undone before the build ended: {said}"
            );
        }
    }

    fn only_what_can_see_a_change_runs_again(checkout: &Checkout) {
        let (judged, ran, said) = checkout.checked();
        judged.unwrap();
        assert_eq!(ran, ["tests/by_a_script.rs", "tests/reads.rs"], "{said}");
        assert_eq!(passed_before(&said).len(), 5, "{said}");
        assert!(
            said.contains(": apart/tests/reads.rs:2 names ../README.md"),
            "{said}"
        );

        let see_it_only_when_they_run =
            ["high/tests/starts.rs", "apart/tests/by_a_build_script.rs"];
        let before = checkout.test_programs(&see_it_only_when_they_run);
        let changed = LOW.replace("first", "broken").replace("{ 1 }", "{ 2 }");
        checkout.write("low/src/lib.rs", &changed);
        checkout.write("made/key.txt", "broken\n");
        checkout.write("README.md", "broken\n");
        let (judged, _, said) = checkout.checked();
        assert!(
            before == checkout.test_programs(&see_it_only_when_they_run),
            "the tests themselves are the same"
        );
        let runs_again = |package: &str| {
            said.lines().any(|line| {
                line.starts_with(pool::TOOK) && line.contains("unittests") && line.contains(package)
            })
        };
        assert!(runs_again("/low") && runs_again("/high"), "{said}");
        assert_eq!(passed_before(&said), ["unittests src/lib.rs"], "{said}");
        assert!(!runs_again("/alone"), "{said}");
        let why = judged.unwrap_err().to_string();
        let mut failed: Vec<&str> = why.lines().collect();
        failed.sort_unstable();
        assert_eq!(
            failed,
            [
                "4 failed:",
                "failed test: apart/tests/by_a_build_script.rs: made",
                "failed test: apart/tests/reads.rs: reads",
                "failed test: high/tests/starts.rs: starts",
                "failed test: low/tests/by_a_script.rs: leads",
            ],
            "{said}"
        );
        checkout.only_the_named_tests_run();
    }
}
